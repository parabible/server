//! Lexicon artifacts, mapped.
//!
//! The five queries this replaces were all joins: token -> entry -> anchor, or
//! lexeme -> entry -> anchor. Here the join is done at compile time and each
//! lookup is a binary search plus a contiguous CSR span.
//!
//! Layout is written by `data3/compile/src/lexicon.rs`.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::OnceLock;

use memmap2::Mmap;
use parabible_search_index::dictionary::Dictionary;

use crate::error::AppError;

const ENTRY_KEY_BYTES: usize = 24;
const ANCHOR_KEY_BYTES: usize = 24;
const TRIPLE_BYTES: usize = 12;
const CSR_KEY_BYTES: usize = 16;
const ORDER_BYTES: usize = 16;

/// Which half of `lexlex` a lookup wants: the surface spelling or the
/// normalized one. They share a file, distinguished by the group byte.
const GROUP_LEXEME: u16 = 0;
const GROUP_NORMALIZED: u16 = 1;

#[derive(Debug, Clone)]
pub struct EntryRef {
    pub lexicon_slug: String,
    pub entry_id: u32,
    pub headword: String,
    pub part_of_speech: String,
    pub anchor_id: String,
    pub short_def: String,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub lexicon_slug: String,
    pub entry_id: u32,
    pub original_id: String,
    pub headword: String,
    pub part_of_speech: String,
    pub html_content: String,
}

#[derive(Debug, Clone)]
pub struct Headword {
    pub lexeme: String,
    pub entries: Vec<(String, u32)>,
}

pub struct LexiconIndex {
    entry_keys: Mmap,
    entry_blob: Mmap,
    order: Mmap,
    anchor_keys: Mmap,
    anchor_blob: Mmap,
    tok_keys: Mmap,
    tok_data: Mmap,
    lex_keys: Mmap,
    lex_data: Mmap,
    /// normalized lexeme id -> argMin spelling id, sorted.
    norm: Mmap,

    lexicon_slugs: Vec<String>,
    /// `lexemes.txt`: a lexeme's spelling by its id, and back.
    lexemes: Dictionary,
    /// The lexemes' ids in the order of their spellings, the empty slot left
    /// out: what a lookup by prefix walks (`by_spelling`).
    by_spelling: OnceLock<Vec<u32>>,
    /// `lexanchors.txt`: an anchor's id by its number, never asked for by name.
    anchors: Dictionary,
    corpus_ids: HashMap<String, u16>,
}

fn mmap(dir: &Path, name: &str) -> Result<Mmap, AppError> {
    let path = dir.join(name);
    let file = File::open(&path).map_err(|err| {
        AppError::Internal(format!("artifact {} unreadable: {err}", path.display()))
    })?;
    // Safety: artifacts are immutable once published; deploys swap the directory.
    unsafe { Mmap::map(&file) }
        .map_err(|err| AppError::Internal(format!("mmap {} failed: {err}", path.display())))
}

fn read_lines(dir: &Path, name: &str) -> Result<Vec<String>, AppError> {
    let path = dir.join(name);
    let file = File::open(&path).map_err(|err| {
        AppError::Internal(format!("artifact {} unreadable: {err}", path.display()))
    })?;
    BufReader::new(file)
        .lines()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| AppError::Internal(format!("reading {}: {err}", path.display())))
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    bytes
        .get(offset..offset + 4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
        .unwrap_or(0)
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    bytes
        .get(offset..offset + 2)
        .and_then(|b| b.try_into().ok())
        .map(u16::from_le_bytes)
        .unwrap_or(0)
}

/// Length-prefixed fields, in order.
fn fields(mut rest: &[u8], count: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if rest.len() < 4 {
            break;
        }
        let len = u32_at(rest, 0) as usize;
        let Some(body) = rest.get(4..4 + len) else {
            break;
        };
        out.push(String::from_utf8_lossy(body).into_owned());
        rest = &rest[4 + len..];
    }
    while out.len() < count {
        out.push(String::new());
    }
    out
}

/// An entry beside another in its lexicon's order: its id and headword.
type Neighbour = (u32, String);

impl LexiconIndex {
    pub fn open(dir: &Path) -> Result<Self, AppError> {
        let corpus_ids = read_lines(dir, "lexcorpora.txt")?
            .into_iter()
            .enumerate()
            .filter(|(_, s)| !s.is_empty())
            .map(|(i, s)| (s, i as u16))
            .collect();
        Ok(Self {
            entry_keys: mmap(dir, "lexentry.idx")?,
            entry_blob: mmap(dir, "lexentry.bin")?,
            order: mmap(dir, "lexorder.bin")?,
            anchor_keys: mmap(dir, "lexanchor.idx")?,
            anchor_blob: mmap(dir, "lexanchor.bin")?,
            tok_keys: mmap(dir, "lextok.idx")?,
            tok_data: mmap(dir, "lextok.bin")?,
            lex_keys: mmap(dir, "lexlex.idx")?,
            lex_data: mmap(dir, "lexlex.bin")?,
            norm: mmap(dir, "lexnorm.bin")?,
            lexicon_slugs: read_lines(dir, "lexslugs.txt")?,
            lexemes: super::dictionary(dir, "lexemes.txt", super::named)?,
            by_spelling: OnceLock::new(),
            anchors: super::dictionary(dir, "lexanchors.txt", |_, _| false)?,
            corpus_ids,
        })
    }

    pub fn lexicon_slugs(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .lexicon_slugs
            .iter()
            .filter(|s| !s.is_empty())
            .cloned()
            .collect();
        out.sort();
        out
    }

    fn lexicon_id(&self, slug: &str) -> Option<u16> {
        self.lexicon_slugs
            .iter()
            .position(|candidate| candidate == slug)
            .map(|i| i as u16)
    }

    /// Entry record without the nav, used both directly and by the ref lookups.
    fn entry_fields(&self, lexicon: u16, entry: u32) -> Option<Vec<String>> {
        let n = self.entry_keys.len() / ENTRY_KEY_BYTES;
        let key_at = |i: usize| -> Option<(u16, u32, u64, u32)> {
            let rec = self
                .entry_keys
                .get(i * ENTRY_KEY_BYTES..i * ENTRY_KEY_BYTES + ENTRY_KEY_BYTES)?;
            Some((
                u16_at(rec, 0),
                u32_at(rec, 4),
                u64::from_le_bytes(rec[8..16].try_into().ok()?),
                u32_at(rec, 16),
            ))
        };
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (l, e, ..) = key_at(mid)?;
            if (l, e) < (lexicon, entry) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let (l, e, offset, len) = key_at(lo)?;
        if (l, e) != (lexicon, entry) {
            return None;
        }
        let body = self
            .entry_blob
            .get(offset as usize..offset as usize + len as usize)?;
        Some(fields(body, 6))
    }

    fn anchor_short_def(&self, lexicon: u16, entry: u32, anchor: u32) -> String {
        let n = self.anchor_keys.len() / ANCHOR_KEY_BYTES;
        let key_at = |i: usize| -> Option<(u16, u32, u32, u64, u32)> {
            let rec = self
                .anchor_keys
                .get(i * ANCHOR_KEY_BYTES..i * ANCHOR_KEY_BYTES + ANCHOR_KEY_BYTES)?;
            let offset = u32_at(rec, 12) as u64 | ((u32_at(rec, 20) as u64) << 32);
            Some((
                u16_at(rec, 0),
                u32_at(rec, 4),
                u32_at(rec, 8),
                offset,
                u32_at(rec, 16),
            ))
        };
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let Some((l, e, a, ..)) = key_at(mid) else {
                return String::new();
            };
            if (l, e, a) < (lexicon, entry, anchor) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let Some((l, e, a, offset, len)) = key_at(lo) else {
            return String::new();
        };
        if (l, e, a) != (lexicon, entry, anchor) {
            return String::new();
        }
        let Some(body) = self
            .anchor_blob
            .get(offset as usize..offset as usize + len as usize)
        else {
            return String::new();
        };
        // headword_display, short_def
        fields(body, 2).pop().unwrap_or_default()
    }

    /// CSR span for a (group, key) pair.
    fn csr_span(keys: &Mmap, group: u16, key: u32) -> Option<(u32, u32)> {
        let n = keys.len() / CSR_KEY_BYTES;
        let key_at = |i: usize| -> Option<(u16, u32, u32, u32)> {
            let rec = keys.get(i * CSR_KEY_BYTES..i * CSR_KEY_BYTES + CSR_KEY_BYTES)?;
            Some((
                u16_at(rec, 0),
                u32_at(rec, 4),
                u32_at(rec, 8),
                u32_at(rec, 12),
            ))
        };
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (g, k, ..) = key_at(mid)?;
            if (g, k) < (group, key) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let (g, k, start, count) = key_at(lo)?;
        ((g, k) == (group, key)).then_some((start, count))
    }

    fn refs_from(&self, data: &Mmap, start: u32, count: u32, lexicons: &[String]) -> Vec<EntryRef> {
        let mut out = Vec::new();
        for i in 0..count as usize {
            let base = (start as usize + i) * TRIPLE_BYTES;
            let Some(rec) = data.get(base..base + TRIPLE_BYTES) else {
                break;
            };
            let lexicon = u16_at(rec, 0);
            let entry = u32_at(rec, 4);
            let anchor = u32_at(rec, 8);
            let Some(slug) = self.lexicon_slugs.get(lexicon as usize) else {
                continue;
            };
            if !lexicons.is_empty() && !lexicons.iter().any(|l| l == slug) {
                continue;
            }
            let Some(entry_fields) = self.entry_fields(lexicon, entry) else {
                continue;
            };
            out.push(EntryRef {
                lexicon_slug: slug.clone(),
                entry_id: entry,
                headword: entry_fields[1].clone(),
                part_of_speech: entry_fields[3].clone(),
                anchor_id: self
                    .anchors
                    .get(anchor)
                    .map(str::to_string)
                    .unwrap_or_default(),
                short_def: self.anchor_short_def(lexicon, entry, anchor),
            });
        }
        // The SQL ordered by lexicon_slug.
        out.sort_by(|a, b| a.lexicon_slug.cmp(&b.lexicon_slug));
        out
    }

    pub fn entries_for_token(
        &self,
        corpus_slug: &str,
        token_id: u64,
        lexicons: &[String],
    ) -> Vec<EntryRef> {
        let Some(&corpus) = self.corpus_ids.get(corpus_slug) else {
            return Vec::new();
        };
        let Ok(token) = u32::try_from(token_id) else {
            return Vec::new();
        };
        let Some((start, count)) = Self::csr_span(&self.tok_keys, corpus, token) else {
            return Vec::new();
        };
        self.refs_from(&self.tok_data, start, count, lexicons)
    }

    pub fn entries_for_lexeme(&self, lexeme: &str, lexicons: &[String]) -> Vec<EntryRef> {
        let Some(key) = self.lexemes.id(lexeme) else {
            return Vec::new();
        };
        let Some((start, count)) = Self::csr_span(&self.lex_keys, GROUP_LEXEME, key) else {
            return Vec::new();
        };
        self.refs_from(&self.lex_data, start, count, lexicons)
    }

    /// The lexemes' ids in the order of their spellings, and of their ids
    /// where a spelling stands twice; the empty slot is left out. Sorted
    /// once, as the server starts (`warm`): every lookup by prefix used to
    /// read all 51,000 spellings and sort the ones it kept, which for a
    /// short prefix is most of this.
    fn by_spelling(&self) -> &[u32] {
        self.by_spelling.get_or_init(|| {
            let mut spelled: Vec<(&str, u32)> = self
                .lexemes
                .iter()
                .enumerate()
                .filter(|(_, spelling)| !spelling.is_empty())
                .map(|(id, spelling)| (spelling, id as u32))
                .collect();
            spelled.sort_unstable();
            spelled.into_iter().map(|(_, id)| id).collect()
        })
    }

    /// Sort the lexemes by spelling now, so that no lookup by prefix does.
    pub fn warm(&self) {
        self.by_spelling();
    }

    /// The lexemes whose spelling starts with `prefix`, in the order of
    /// their spellings. They stand together in that order, from the first
    /// spelling that is not less than the prefix.
    fn spelled_from<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, u32)> + 'a {
        let ordered = self.by_spelling();
        let spelling = |id: u32| self.lexemes.get(id).unwrap_or("");
        let first = ordered.partition_point(|id| spelling(*id) < prefix);
        ordered[first..]
            .iter()
            .map(move |id| (spelling(*id), *id))
            .take_while(move |(spelling, _)| spelling.starts_with(prefix))
    }

    /// Normalized headwords starting with `prefix`, in normalized order.
    pub fn headwords_by_prefix(
        &self,
        lexicons: &[String],
        prefix: &str,
        limit: u32,
    ) -> Vec<Headword> {
        let mut out = Vec::new();
        for (normalized, key) in self.spelled_from(prefix) {
            let Some((start, count)) = Self::csr_span(&self.lex_keys, GROUP_NORMALIZED, key) else {
                continue;
            };
            let mut entries: Vec<(String, u32)> = Vec::new();
            for i in 0..count as usize {
                let base = (start as usize + i) * TRIPLE_BYTES;
                let Some(rec) = self.lex_data.get(base..base + TRIPLE_BYTES) else {
                    break;
                };
                let lexicon = u16_at(rec, 0);
                let entry = u32_at(rec, 4);
                let Some(slug) = self.lexicon_slugs.get(lexicon as usize) else {
                    continue;
                };
                if !lexicons.is_empty() && !lexicons.iter().any(|l| l == slug) {
                    continue;
                }
                entries.push((slug.clone(), entry));
            }
            if entries.is_empty() {
                continue;
            }
            // The SQL grouped and returned in lexicon_slug order; the CSR is in
            // lexicon *id* order, which is intern order.
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            out.push(Headword {
                lexeme: self
                    .spelling_for(key)
                    .unwrap_or_else(|| normalized.to_string()),
                entries,
            });
            if out.len() >= limit as usize {
                break;
            }
        }
        out
    }

    /// The `argMin(lexeme, length(lexeme))` spelling for a normalized form.
    fn spelling_for(&self, normalized: u32) -> Option<String> {
        let n = self.norm.len() / 8;
        let at = |i: usize| -> Option<(u32, u32)> {
            let rec = self.norm.get(i * 8..i * 8 + 8)?;
            Some((u32_at(rec, 0), u32_at(rec, 4)))
        };
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (k, _) = at(mid)?;
            if k < normalized {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let (k, spelling) = at(lo)?;
        (k == normalized)
            .then(|| self.lexemes.get(spelling).map(str::to_string))
            .flatten()
    }

    pub fn entry(&self, lexicon_slug: &str, entry_id: u32) -> Option<Entry> {
        let lexicon = self.lexicon_id(lexicon_slug)?;
        let f = self.entry_fields(lexicon, entry_id)?;
        Some(Entry {
            lexicon_slug: lexicon_slug.to_string(),
            entry_id,
            original_id: f[0].clone(),
            headword: f[1].clone(),
            part_of_speech: f[3].clone(),
            html_content: f[5].clone(),
        })
    }

    /// (previous, next) in `(sort_key, entry_id)` order, matching the SQL nav.
    pub fn neighbours(
        &self,
        lexicon_slug: &str,
        entry_id: u32,
    ) -> (Option<Neighbour>, Option<Neighbour>) {
        let Some(lexicon) = self.lexicon_id(lexicon_slug) else {
            return (None, None);
        };
        let n = self.order.len() / ORDER_BYTES;
        let row = |i: usize| -> Option<(u16, u32, u32)> {
            let rec = self
                .order
                .get(i * ORDER_BYTES..i * ORDER_BYTES + ORDER_BYTES)?;
            Some((u16_at(rec, 0), u32_at(rec, 4), u32_at(rec, 8)))
        };
        // Ranks are dense per lexicon and the file is grouped by lexicon, so
        // find the block then scan it for this entry.
        let mut found: Option<usize> = None;
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let Some((l, ..)) = row(mid) else { break };
            if l < lexicon {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let block_start = lo;
        let mut i = block_start;
        while let Some((l, _, entry)) = row(i) {
            if l != lexicon {
                break;
            }
            if entry == entry_id {
                found = Some(i);
                break;
            }
            i += 1;
        }
        let Some(at) = found else {
            return (None, None);
        };

        let nav = |i: usize| -> Option<(u32, String)> {
            let (l, _, entry) = row(i)?;
            if l != lexicon {
                return None;
            }
            let f = self.entry_fields(lexicon, entry)?;
            Some((entry, f[1].clone()))
        };
        let prev = if at > block_start { nav(at - 1) } else { None };
        let next = nav(at + 1);
        (prev, next)
    }
}

#[cfg(test)]
mod prefix_tests {
    use super::LexiconIndex;

    /// A prefix finds the spellings a reading of every one of them finds,
    /// in the order sorting those gave. Needs the compiled artifacts and
    /// passes vacuously without.
    #[test]
    fn a_prefix_finds_what_reading_every_spelling_finds() {
        let dir = std::env::var("PB3_ARTIFACT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../data3/build/artifacts")
            });
        let Ok(lexicon) = LexiconIndex::open(&dir) else {
            return;
        };
        let read = |prefix: &str| -> Vec<(&str, u32)> {
            let mut matches: Vec<(&str, u32)> = lexicon
                .lexemes
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.is_empty() && s.starts_with(prefix))
                .map(|(i, s)| (s, i as u32))
                .collect();
            matches.sort_by(|a, b| a.0.cmp(b.0));
            matches
        };
        assert!(!read("").is_empty());

        // Every spelling's first character, first two, and whole; then
        // prefixes before the first spelling, after the last, and between.
        let mut prefixes: Vec<String> = vec![String::new()];
        for spelling in lexicon.lexemes.iter().step_by(97) {
            let mut ends = spelling.char_indices().map(|(at, c)| at + c.len_utf8());
            prefixes.extend(ends.by_ref().take(2).map(|end| spelling[..end].to_string()));
            prefixes.push(spelling.to_string());
            prefixes.push(format!("{spelling}\u{0}"));
        }
        for odd in [
            "\u{0}",
            " ",
            "..",
            "a",
            "zzz",
            "α",
            "λογ",
            "א",
            "שמע",
            "\u{10ffff}",
        ] {
            prefixes.push(odd.to_string());
        }
        for prefix in &prefixes {
            assert_eq!(
                lexicon.spelled_from(prefix).collect::<Vec<_>>(),
                read(prefix),
                "{prefix:?}"
            );
        }
    }
}
