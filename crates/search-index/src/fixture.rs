//! Small artifact directories for tests.
//!
//! Writes the subset of the search artifacts `MappedIndex::open` reads, in the
//! layout `data3/compile/src/search.rs` produces, so the engine's tests run
//! against the same mapped index the server does. Token numbers are the
//! records' `token_uuid`s; a number no record claims is a token with no edition,
//! text unit or scope, so fixtures may start at 1.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use croaring::{Bitmap, Frozen};

use crate::mapped::{MappedIndex, N_SCOPES};
use crate::{EditionId, SearchIndex};

#[derive(Debug, Clone)]
pub struct TokenRecord<'a> {
    pub token_uuid: u32,
    pub edition_slug: &'a str,
    pub token_id: u32,
    pub text_unit_slug: &'a str,
    pub verse_id: u64,
    pub sentence_id: u64,
    pub clause_id: u64,
    pub phrase_id: u64,
    pub features: Vec<(&'a str, &'a str)>,
}

struct Token {
    edition: u32,
    token_id: u32,
    slug: u32,
    verse_id: u64,
    sentence_id: u64,
    clause_id: u64,
    phrase_id: u64,
    features: Vec<(usize, String)>,
}

/// Insertion-ordered dictionary with id 0 reserved, as the compiler's `Interner`.
#[derive(Default)]
struct Dict {
    ids: HashMap<String, u32>,
    values: Vec<String>,
}

impl Dict {
    fn intern(&mut self, value: &str) -> u32 {
        if self.values.is_empty() {
            self.values.push(String::new());
        }
        if let Some(&id) = self.ids.get(value) {
            return id;
        }
        let id = self.values.len() as u32;
        self.values.push(value.to_string());
        self.ids.insert(value.to_string(), id);
        id
    }

    fn write(&self, path: &Path) {
        let mut out = String::from("\n");
        for value in self.values.iter().skip(1) {
            out.push_str(value);
            out.push('\n');
        }
        fs::write(path, out).unwrap();
    }
}

#[derive(Default)]
pub struct Fixture {
    editions: Dict,
    slugs: Dict,
    /// slug id -> (corpus, default, bhs, lxx position)
    slug_meta: HashMap<u32, (String, u32, u32, u32)>,
    features: Vec<String>,
    tokens: Vec<(u32, Token)>,
}

impl Fixture {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_edition(&mut self, slug: &str) -> EditionId {
        EditionId(self.editions.intern(slug) as u16)
    }

    pub fn add_text_unit(
        &mut self,
        slug: &str,
        corpus: &str,
        position_default: u32,
        position_bhs: u32,
        position_lxx: u32,
    ) {
        let id = self.slugs.intern(slug);
        self.slug_meta.insert(
            id,
            (
                corpus.to_string(),
                position_default,
                position_bhs,
                position_lxx,
            ),
        );
    }

    pub fn add_token(&mut self, record: TokenRecord<'_>) {
        let features = record
            .features
            .iter()
            .map(|(name, value)| {
                let fi = match self.features.iter().position(|f| f == name) {
                    Some(fi) => fi,
                    None => {
                        self.features.push(name.to_string());
                        self.features.len() - 1
                    }
                };
                (fi, value.to_string())
            })
            .collect();
        let token = Token {
            edition: self.editions.intern(record.edition_slug),
            token_id: record.token_id,
            slug: self.slugs.intern(record.text_unit_slug),
            verse_id: record.verse_id,
            sentence_id: record.sentence_id,
            clause_id: record.clause_id,
            phrase_id: record.phrase_id,
            features,
        };
        self.tokens.push((record.token_uuid, token));
    }

    /// Write the artifacts, open them, and drop the directory: the maps keep
    /// the files alive for as long as the index lives.
    pub fn finish(mut self) -> SearchIndex {
        let dir = scratch_dir();
        self.write(&dir);
        let index = MappedIndex::open(&dir).expect("fixture artifacts open");
        let _ = fs::remove_dir_all(&dir);
        SearchIndex::from_artifacts(index)
    }

    fn write(&mut self, dir: &Path) {
        self.tokens.sort_by_key(|(uuid, _)| *uuid);
        let count = self.tokens.last().map_or(0, |(uuid, _)| uuid + 1) as usize;
        let mut slots: Vec<Option<&Token>> = vec![None; count];
        for (uuid, token) in &self.tokens {
            assert!(slots[*uuid as usize].is_none(), "token {uuid} added twice");
            slots[*uuid as usize] = Some(token);
        }

        // An edition owns one contiguous run of token numbers.
        let mut ranges: Vec<(u32, u32, u32)> = Vec::new();
        for (uuid, token) in &self.tokens {
            match ranges.last_mut() {
                Some(last) if last.0 == token.edition && last.2 == *uuid => last.2 = uuid + 1,
                _ => {
                    assert!(
                        ranges.iter().all(|r| r.0 != token.edition),
                        "edition {} owns more than one run of token numbers",
                        token.edition
                    );
                    ranges.push((token.edition, *uuid, uuid + 1));
                }
            }
        }

        let mut tok2unit = Vec::with_capacity(count);
        let mut tok2local = Vec::with_capacity(count);
        let mut tok2scope: Vec<Vec<u32>> =
            (0..N_SCOPES).map(|_| Vec::with_capacity(count)).collect();
        let mut scope_raw: Vec<Vec<u32>> = vec![Vec::new(); N_SCOPES];
        let mut scope_ids: Vec<HashMap<(u32, u64), u32>> = vec![HashMap::new(); N_SCOPES];
        let mut postings: HashMap<(usize, String), Vec<u32>> = HashMap::new();
        let mut edition_postings: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut scope_postings: HashMap<(usize, usize, String), Vec<u32>> = HashMap::new();

        for (uuid, slot) in slots.iter().enumerate() {
            let Some(token) = slot else {
                tok2unit.push(0);
                tok2local.push(0);
                for kind in tok2scope.iter_mut() {
                    kind.push(u32::MAX);
                }
                continue;
            };
            let uuid = uuid as u32;
            tok2unit.push(token.slug);
            tok2local.push(token.token_id);
            edition_postings
                .entry(token.edition)
                .or_default()
                .push(uuid);
            for (fi, value) in &token.features {
                postings.entry((*fi, value.clone())).or_default().push(uuid);
            }
            for kind in 0..N_SCOPES {
                // Syntactic node ids are edition-local and 0 means "none at
                // this level"; a verse is (edition, verse_id); parallel is the slug.
                let (key, raw) = match kind {
                    0 => ((token.edition, token.phrase_id), token.phrase_id),
                    1 => ((token.edition, token.clause_id), token.clause_id),
                    2 => ((token.edition, token.sentence_id), token.sentence_id),
                    3 => ((token.edition, token.verse_id), token.verse_id),
                    _ => ((0, token.slug as u64), token.slug as u64),
                };
                if kind < 3 && raw == 0 {
                    tok2scope[kind].push(u32::MAX);
                    continue;
                }
                let next = scope_ids[kind].len() as u32;
                let dense = *scope_ids[kind].entry(key).or_insert(next);
                if dense == next {
                    scope_raw[kind].push(raw as u32);
                }
                tok2scope[kind].push(dense);
                for (fi, value) in &token.features {
                    let posted = scope_postings
                        .entry((kind, *fi, value.clone()))
                        .or_default();
                    if posted.last() != Some(&dense) {
                        posted.push(dense);
                    }
                }
            }
        }

        self.editions.write(&dir.join("editions.txt"));
        self.slugs.write(&dir.join("slugs.txt"));
        let mut features = String::new();
        for (fi, name) in self.features.iter().enumerate() {
            features.push_str(&format!("{fi}\t{name}\n"));
        }
        fs::write(dir.join("features.idx"), features).unwrap();
        let mut edranges = String::new();
        for (edition, lo, hi) in &ranges {
            edranges.push_str(&format!("{edition}\t{lo}\t{hi}\n"));
        }
        fs::write(dir.join("edranges.idx"), edranges).unwrap();
        write_u32s(&dir.join("tok2unit.u32"), &tok2unit);
        write_u32s(&dir.join("tok2local.u32"), &tok2local);

        // corpus_rank u8 | pad u8 x3 | default u32 | bhs u32 | lxx u32, per slug
        // id, with corpora ranked as the registry does (ot, nt, dc, af, philo, josephus).
        let mut slugmeta = vec![0u8; self.slugs.values.len() * 16];
        for (id, (corpus, default, bhs, lxx)) in &self.slug_meta {
            let rec = &mut slugmeta[*id as usize * 16..*id as usize * 16 + 16];
            rec[0] = match corpus.as_str() {
                "ot" => 0,
                "nt" => 1,
                "dc" => 2,
                "af" => 3,
                "philo" => 4,
                "josephus" => 5,
                _ => 255,
            };
            rec[4..8].copy_from_slice(&default.to_le_bytes());
            rec[8..12].copy_from_slice(&bhs.to_le_bytes());
            rec[12..16].copy_from_slice(&lxx.to_le_bytes());
        }
        fs::write(dir.join("slugmeta.bin"), slugmeta).unwrap();

        for kind in 0..N_SCOPES {
            write_u32s(&dir.join(format!("tok2scope.{kind}.u32")), &tok2scope[kind]);
            write_u32s(&dir.join(format!("scoperaw.{kind}.u32")), &scope_raw[kind]);
            // Maximal runs of consecutive tokens sharing a scope, in CSR form.
            let mut runs: Vec<(u32, u32, u32)> = Vec::new();
            let mut i = 0usize;
            while i < count {
                let scope = tok2scope[kind][i];
                if scope == u32::MAX {
                    i += 1;
                    continue;
                }
                let start = i;
                while i + 1 < count && tok2scope[kind][i + 1] == scope {
                    i += 1;
                }
                runs.push((scope, start as u32, i as u32));
                i += 1;
            }
            runs.sort_unstable();
            let mut offsets = vec![0u32; scope_ids[kind].len() + 1];
            for (scope, _, _) in &runs {
                offsets[*scope as usize + 1] += 1;
            }
            for j in 0..scope_ids[kind].len() {
                offsets[j + 1] += offsets[j];
            }
            let data: Vec<u32> = runs.iter().flat_map(|(_, lo, hi)| [*lo, *hi]).collect();
            write_u32s(&dir.join(format!("segoff.{kind}.u32")), &offsets);
            write_u32s(&dir.join(format!("segdata.{kind}.u32")), &data);
        }

        let mut bitmaps = BitmapStore::create(dir, "bitmaps");
        for ((fi, value), tokens) in sorted(postings) {
            bitmaps.push(&format!("f{fi}:{value}"), &tokens);
        }
        for (edition, tokens) in sorted(edition_postings) {
            bitmaps.push(
                &format!("e:{}", self.editions.values[edition as usize]),
                &tokens,
            );
        }
        bitmaps.finish();
        let mut scopepost = BitmapStore::create(dir, "scopepost");
        for ((kind, fi, value), mut scopes) in sorted(scope_postings) {
            scopes.sort_unstable();
            scopes.dedup();
            scopepost.push(&format!("s{kind}:{fi}:{value}"), &scopes);
        }
        scopepost.finish();
    }
}

fn sorted<K: Ord, V>(map: HashMap<K, V>) -> Vec<(K, V)> {
    let mut entries: Vec<_> = map.into_iter().collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

fn scratch_dir() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "search-index-fixture-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_u32s(path: &Path, values: &[u32]) {
    let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    fs::write(path, bytes).unwrap();
}

/// Frozen bitmaps padded to the 32-byte alignment a zero-copy view requires,
/// with a `key \t offset \t len` index.
struct BitmapStore {
    data: BufWriter<File>,
    index: BufWriter<File>,
    offset: usize,
}

impl BitmapStore {
    fn create(dir: &Path, stem: &str) -> Self {
        Self {
            data: BufWriter::new(File::create(dir.join(format!("{stem}.bin"))).unwrap()),
            index: BufWriter::new(File::create(dir.join(format!("{stem}.idx"))).unwrap()),
            offset: 0,
        }
    }

    fn push(&mut self, key: &str, values: &[u32]) {
        let pad = (32 - self.offset % 32) % 32;
        self.data.write_all(&vec![0u8; pad]).unwrap();
        self.offset += pad;
        let mut buf = Vec::new();
        let bytes = Bitmap::of(values).serialize_into_vec::<Frozen>(&mut buf);
        self.data.write_all(bytes).unwrap();
        writeln!(self.index, "{key}\t{}\t{}", self.offset, bytes.len()).unwrap();
        self.offset += bytes.len();
    }

    fn finish(mut self) {
        self.data.flush().unwrap();
        self.index.flush().unwrap();
    }
}
