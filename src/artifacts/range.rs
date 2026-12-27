//! Positional spine index.
//!
//! Replaces the `ref_ordering` queries that dominate `/v1/text`. Those filter on
//! `verse_reference[1] = ... AND verse_reference[2] = ...`, which is not the sort
//! key, so each one scans a granule; a three-verse request issued nine of them.
//!
//! Here a reference is a *position* in the resolving edition's spine under its
//! tradition, which is also what makes verse-level divergence correct: the LXX
//! permutes the commandments, so `EXO 20:13-14` is {20.13, 20.14} in BHS but
//! {20.14, 20.15} in the LXX. A chapter-keyed mask cannot express that.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use memmap2::Mmap;
use parabible_search_index::dictionary::Dictionary;

use crate::error::AppError;
use parabible_search_index::RangeClause as SearchRangeClause;

/// Fixed-width per-position record written by the compiler:
/// `ref_id u32 | verse_id u32 | order_in_tradition u32 | corpus_rank u8 | corpus_id u8 | pad u16`
const ROW_BYTES: usize = 16;

#[derive(Debug, Clone)]
pub struct SpineVerse {
    pub verse_id: u32,
    pub verse_reference: Vec<String>,
    pub text_unit_slugs: Vec<String>,
    pub corpus: String,
    pub corpus_rank: u8,
    pub order_in_tradition: u32,
}

struct SpineMeta {
    off_base: usize,
    len: usize,
    csr_base: usize,
    row_base: usize,
}

/// One `(edition_id, tradition_id, ref_id) -> position` record.
const REFPOS_BYTES: usize = 12;

pub struct RangeIndex {
    rows: Mmap,
    csr: Mmap,
    off: Mmap,
    meta: HashMap<(String, String), SpineMeta>,
    /// Sorted fixed-width records, binary searched. Holding these as String-keyed
    /// map entries cost ~368 MB of heap for 1.47M references; interned and mmap'd
    /// they are 17.6 MB of file-backed pages.
    // Nothing reads this table now; it stays mapped so that an artifact
    // directory without `refpos.bin` is still refused at startup.
    #[allow(dead_code)]
    refpos: Mmap,
    slug2pos: Mmap,
    refpos_editions: HashMap<String, u16>,
    refpos_traditions: HashMap<String, u8>,
    /// `prefix.idx` as the compiler wrote it, mapped: one line per key,
    /// `edition \t tradition \t reference \t first \t last`, for every
    /// verse as well as every book and chapter (1.77M lines). Held as a map
    /// keyed by three strings it was 385 MB of heap, more than the rest of
    /// the server's startup heap together.
    prefix: Mmap,
    /// Where each key's line begins in `prefix` (`prefix_slots`).
    prefix_slots: Vec<u32>,
    refs: References,
    corpora: Vec<String>,
    /// `slugs.txt`: a text unit's slug by its id, and back.
    slugs: Dictionary,
    /// `(edition, tradition)` -> one slug bitset per corpus id.
    corpus_slugs: HashMap<(String, String), Vec<SlugSet>>,
}

/// Fixed-width bitset over slug ids. The dictionary is ~39.5k entries, so a set
/// is ~5 KB, a union is ~600 word ORs, and membership needs no sort or dedup.
#[derive(Debug, Clone)]
struct SlugSet {
    words: Vec<u64>,
}

impl SlugSet {
    fn new(capacity: usize) -> Self {
        Self {
            words: vec![0; capacity.div_ceil(64)],
        }
    }

    #[inline]
    fn insert(&mut self, id: u32) {
        let word = (id / 64) as usize;
        if word >= self.words.len() {
            self.words.resize(word + 1, 0);
        }
        self.words[word] |= 1u64 << (id % 64);
    }

    fn union_with(&mut self, other: &SlugSet) {
        if other.words.len() > self.words.len() {
            self.words.resize(other.words.len(), 0);
        }
        for (mine, theirs) in self.words.iter_mut().zip(&other.words) {
            *mine |= *theirs;
        }
    }

    /// Set ids in ascending order.
    fn ids(&self) -> Vec<u32> {
        let mut ids = Vec::with_capacity(self.words.iter().map(|w| w.count_ones() as usize).sum());
        for (index, word) in self.words.iter().enumerate() {
            let mut bits = *word;
            while bits != 0 {
                let bit = bits.trailing_zeros();
                ids.push(index as u32 * 64 + bit);
                bits &= bits - 1;
            }
        }
        ids
    }
}

fn mmap(dir: &Path, name: &str) -> Result<Mmap, AppError> {
    let path = dir.join(name);
    let file = File::open(&path).map_err(|err| {
        AppError::Internal(format!("artifact {} unreadable: {err}", path.display()))
    })?;
    // Safety: artifacts are immutable once published; the compiler writes them to a
    // fresh directory and the deploy swaps the directory atomically.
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

/// No line: a free slot of `prefix_slots`.
const NO_LINE: u32 = u32::MAX;

/// A line of `prefix.idx` as its key (the first three fields, each with its
/// tab) and its span, or `None` unless it has exactly five fields.
fn prefix_line(line: &[u8]) -> Option<(&[u8], (u32, u32))> {
    let mut tabs = line
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'\t')
        .map(|(at, _)| at);
    let (_, _, third, fourth) = (tabs.next()?, tabs.next()?, tabs.next()?, tabs.next()?);
    if tabs.next().is_some() {
        return None;
    }
    let number = |field: &[u8]| {
        std::str::from_utf8(field)
            .ok()
            .and_then(|text| text.parse().ok())
    };
    Some((
        &line[..=third],
        (
            number(&line[third + 1..fourth]).unwrap_or(0),
            number(&line[fourth + 1..]).unwrap_or(0),
        ),
    ))
}

fn prefix_hash(key: &[u8]) -> usize {
    use std::hash::Hasher;
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write(key);
    hasher.finish() as usize
}

/// The line of `table` that begins at `offset`, without its newline.
fn prefix_line_at(table: &[u8], offset: u32) -> &[u8] {
    let rest = table.get(offset as usize..).unwrap_or_default();
    &rest[..rest
        .iter()
        .position(|byte| *byte == b'\n')
        .unwrap_or(rest.len())]
}

/// The offset of every line of `prefix.idx`, hashed by the line's key: open
/// addressing, at most half full so a probe is short, `NO_LINE` where free.
/// A lookup is then one slot and one line of the mapped table, where a
/// binary search of the table read some twenty lines, each on a page of its
/// own. A key that stands twice goes to its later line.
fn prefix_slots(table: &[u8]) -> Result<Vec<u32>, AppError> {
    if table.len() >= NO_LINE as usize {
        return Err(AppError::Internal(
            "prefix.idx is too large for 32-bit offsets".into(),
        ));
    }
    let lines = table.iter().filter(|byte| **byte == b'\n').count() + 1;
    let mask = (lines * 2).next_power_of_two() - 1;
    let mut slots = vec![NO_LINE; mask + 1];
    let mut offset = 0usize;
    for line in table.split(|byte| *byte == b'\n') {
        if let Some((key, _)) = prefix_line(line) {
            let mut slot = prefix_hash(key) & mask;
            while slots[slot] != NO_LINE
                && prefix_line(prefix_line_at(table, slots[slot])).map(|(other, _)| other)
                    != Some(key)
            {
                slot = (slot + 1) & mask;
            }
            slots[slot] = offset as u32;
        }
        offset += line.len() + 1;
    }
    Ok(slots)
}

/// The span `prefix.idx` gives `key`: a line's first three fields, each
/// followed by its tab.
fn prefix_lookup(table: &[u8], slots: &[u32], key: &[u8]) -> Option<(u32, u32)> {
    let mask = slots.len().checked_sub(1)?;
    let mut slot = prefix_hash(key) & mask;
    loop {
        match slots[slot] {
            NO_LINE => return None,
            offset => match prefix_line(prefix_line_at(table, offset)) {
                Some((found, span)) if found == key => return Some(span),
                _ => slot = (slot + 1) & mask,
            },
        }
    }
}

/// `refs.txt`: a reference by its id and back, as the line the compile
/// wrote, its parts joined by `|`: its book, then its chapter and what
/// follows. The empty line, the interner's reserved slot, has no parts.
///
/// The lines are cut into their parts once, here. Requests ask every
/// reference for its book (a chapter list, a range by book) and every verse
/// of a passage for all its parts, so neither may search a line for its
/// bars: a book is a number to compare, and a part is a slice.
struct References {
    lines: Dictionary,
    /// By id, the first of the reference's parts in `part_ends`, and after
    /// the last id where the next would begin.
    first_part: Vec<u32>,
    /// Where each part ends in its line.
    part_ends: Vec<u32>,
    /// By id, which book the reference is in, as `books` numbers them;
    /// `NO_BOOK` for the empty slot.
    book_of: Vec<u32>,
    /// A book's token -> its number: the references' distinct first parts.
    books: HashMap<String, u32>,
}

const NO_BOOK: u32 = u32::MAX;

impl References {
    fn open(dir: &Path) -> Result<Self, AppError> {
        Ok(Self::new(super::dictionary(dir, "refs.txt", super::named)?))
    }

    fn new(lines: Dictionary) -> Self {
        let mut first_part = Vec::with_capacity(lines.len() + 1);
        let mut part_ends = Vec::new();
        let mut book_of = Vec::with_capacity(lines.len());
        let mut books: HashMap<String, u32> = HashMap::new();
        for line in lines.iter() {
            first_part.push(part_ends.len() as u32);
            if line.is_empty() {
                book_of.push(NO_BOOK);
                continue;
            }
            let mut end = 0;
            for (k, part) in line.split('|').enumerate() {
                end += part.len();
                part_ends.push(end as u32);
                // Past this part's bar.
                end += 1;
                if k == 0 {
                    let next = books.len() as u32;
                    book_of.push(*books.entry(part.to_string()).or_insert(next));
                }
            }
        }
        first_part.push(part_ends.len() as u32);
        part_ends.shrink_to_fit();
        Self {
            lines,
            first_part,
            part_ends,
            book_of,
            books,
        }
    }

    /// One more than the highest id.
    fn len(&self) -> usize {
        self.book_of.len()
    }

    /// The id of the reference with these parts.
    fn id(&self, parts: &[String]) -> Option<u32> {
        self.lines.id(&parts.join("|"))
    }

    /// Which references are one of these, by id: the ones whose parts are a
    /// candidate's parts, each found by its line rather than by comparing
    /// every reference with every candidate. A book goes by several tokens
    /// and a candidate is made for each, so there are a dozen of them to
    /// 63,000 references.
    ///
    /// A line is its parts with a bar between them, so the candidate's line
    /// is its parts joined, unless one of them has a bar of its own
    /// (`range=EST 10|3 a` reads `10|3` as one part): such a candidate is
    /// no reference, though its joined text may be one's line. A candidate
    /// of no parts is the empty slot.
    fn among(&self, candidates: &[Vec<String>]) -> Vec<bool> {
        let mut among = vec![false; self.len()];
        for parts in candidates {
            if parts.is_empty() {
                for (found, book) in among.iter_mut().zip(&self.book_of) {
                    *found |= *book == NO_BOOK;
                }
            } else if !parts.iter().any(|part| part.contains('|')) {
                if let Some(found) = self.id(parts).and_then(|id| among.get_mut(id as usize)) {
                    *found = true;
                }
            }
        }
        among
    }

    /// The numbers of the books these tokens name, for `book` to be
    /// compared with. A token that is no reference's book has none.
    fn books(&self, tokens: &[String]) -> Vec<u32> {
        tokens
            .iter()
            .filter_map(|token| self.books.get(token).copied())
            .collect()
    }

    /// Each book's token, by its number.
    fn book_tokens(&self) -> Vec<&str> {
        let mut tokens = vec![""; self.books.len()];
        for (token, &book) in &self.books {
            tokens[book as usize] = token;
        }
        tokens
    }

    /// The number of the book a reference is in; `NO_BOOK` for an id out of
    /// range and for the empty slot, which is in none.
    #[inline]
    fn book(&self, id: u32) -> u32 {
        self.book_of.get(id as usize).copied().unwrap_or(NO_BOOK)
    }

    /// A reference's line and where each of its parts ends in it; `None`
    /// for an id out of range.
    #[inline]
    fn cut(&self, id: u32) -> Option<(&str, &[u32])> {
        let first = *self.first_part.get(id as usize)? as usize;
        let next = *self.first_part.get(id as usize + 1)? as usize;
        Some((self.lines.get(id)?, self.part_ends.get(first..next)?))
    }

    /// The `k`th part of a reference: 0 its book, 1 its chapter.
    fn part(&self, id: u32, k: usize) -> Option<&str> {
        let (line, ends) = self.cut(id)?;
        let start = match k {
            0 => 0,
            _ => *ends.get(k - 1)? as usize + 1,
        };
        line.get(start..*ends.get(k)? as usize)
    }

    /// A reference's parts, each its own string; `None` for an id out of
    /// range.
    fn owned(&self, id: u32) -> Option<Vec<String>> {
        let (line, ends) = self.cut(id)?;
        let mut parts = Vec::with_capacity(ends.len());
        let mut start = 0;
        for end in ends {
            parts.push(line.get(start..*end as usize)?.to_string());
            start = *end as usize + 1;
        }
        Some(parts)
    }
}

/// A spine row's fields (`RangeIndex::row`).
struct SpineRow<'a> {
    ref_id: u32,
    verse_id: u32,
    order_in_tradition: u32,
    corpus_rank: u8,
    corpus_id: usize,
    slug_ids: &'a [u32],
}

impl RangeIndex {
    pub fn open(dir: &Path) -> Result<Self, AppError> {
        let mut meta = HashMap::new();
        for line in read_lines(dir, "spine.meta")? {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 6 {
                continue;
            }
            meta.insert(
                (parts[0].to_string(), parts[1].to_string()),
                SpineMeta {
                    off_base: parts[2].parse().unwrap_or(0),
                    len: parts[3].parse().unwrap_or(0),
                    csr_base: parts[4].parse().unwrap_or(0),
                    row_base: parts[5].parse().unwrap_or(0),
                },
            );
        }

        let index_of = |name: &str| -> Result<HashMap<String, u32>, AppError> {
            Ok(read_lines(dir, name)?
                .into_iter()
                .enumerate()
                .filter(|(_, value)| !value.is_empty())
                .map(|(id, value)| (value, id as u32))
                .collect())
        };
        let refpos_editions = index_of("refpos.editions.txt")?
            .into_iter()
            .map(|(k, v)| (k, v as u16))
            .collect();
        let refpos_traditions = index_of("refpos.traditions.txt")?
            .into_iter()
            .map(|(k, v)| (k, v as u8))
            .collect();

        let prefix = mmap(dir, "prefix.idx")?;

        // Line N is id N; the compiler reserves id 0 as the empty slot.
        let refs = References::open(dir)?;
        let slugs = super::dictionary(dir, "slugs.txt", super::named)?;
        let corpora = read_lines(dir, "corpora.txt")?;

        let rows = mmap(dir, "spine.rows")?;
        let csr = mmap(dir, "spine.csr")?;
        let off = mmap(dir, "spine.off")?;
        let corpus_slugs =
            Self::build_corpus_slugs(&rows, &off, &csr, &meta, corpora.len(), slugs.len());

        Ok(Self {
            rows,
            csr,
            off,
            meta,
            refpos: mmap(dir, "refpos.bin")?,
            slug2pos: mmap(dir, "slug2pos.bin")?,
            refpos_editions,
            refpos_traditions,
            prefix_slots: prefix_slots(&prefix)?,
            prefix,
            refs,
            corpora,
            corpus_slugs,
            slugs,
        })
    }

    fn u32s(map: &Mmap) -> &[u32] {
        // Safety: the compiler writes native-endian u32 arrays with no padding.
        unsafe { std::slice::from_raw_parts(map.as_ptr() as *const u32, map.len() / 4) }
    }

    pub fn has_spine(&self, edition: &str, tradition: &str) -> bool {
        self.meta
            .contains_key(&(edition.to_string(), tradition.to_string()))
    }

    /// Lowest index whose (a, b, c) key is >= the given key, over a sorted table
    /// of `u16 | u8 | pad | u32 | u32` records.
    fn seek(table: &Mmap, key: (u16, u8, u32)) -> (usize, usize) {
        let n = table.len() / REFPOS_BYTES;
        let at = |i: usize| -> (u16, u8, u32) {
            let base = i * REFPOS_BYTES;
            let rec = &table[base..base + REFPOS_BYTES];
            (
                u16::from_le_bytes([rec[0], rec[1]]),
                rec[2],
                u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]),
            )
        };
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if at(mid) < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        (lo, n)
    }

    fn record_value(table: &Mmap, i: usize) -> (u16, u8, u32, u32) {
        let base = i * REFPOS_BYTES;
        let rec = &table[base..base + REFPOS_BYTES];
        (
            u16::from_le_bytes([rec[0], rec[1]]),
            rec[2],
            u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]),
            u32::from_le_bytes([rec[8], rec[9], rec[10], rec[11]]),
        )
    }

    /// Positions in this (edition, tradition) whose row mentions any of `slugs`.
    pub fn positions_for_slugs(
        &self,
        edition: &str,
        tradition: &str,
        slugs: &[String],
    ) -> Vec<u32> {
        let (Some(&ed), Some(&tr)) = (
            self.refpos_editions.get(edition),
            self.refpos_traditions.get(tradition),
        ) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for slug in slugs {
            let Some(slug_id) = self.slugs.id(slug) else {
                continue;
            };
            let (start, n) = Self::seek(&self.slug2pos, (ed, tr, slug_id));
            for i in start..n {
                let (e, t, s, pos) = Self::record_value(&self.slug2pos, i);
                if (e, t, s) != (ed, tr, slug_id) {
                    break;
                }
                out.push(pos);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// First and last position covered by a book- or chapter-level key. These have
    /// no exact row of their own, so without this the lookup would need a scan.
    pub fn prefix_span(
        &self,
        edition: &str,
        tradition: &str,
        reference: &[String],
    ) -> Option<(u32, u32)> {
        let mut key = Vec::with_capacity(edition.len() + tradition.len() + 32);
        key.extend_from_slice(edition.as_bytes());
        key.push(b'\t');
        key.extend_from_slice(tradition.as_bytes());
        key.push(b'\t');
        for (i, part) in reference.iter().enumerate() {
            if i > 0 {
                key.push(b'|');
            }
            key.extend_from_slice(part.as_bytes());
        }
        key.push(b'\t');
        prefix_lookup(&self.prefix, &self.prefix_slots, &key)
    }

    pub fn spine_len(&self, edition: &str, tradition: &str) -> Option<usize> {
        self.meta
            .get(&(edition.to_string(), tradition.to_string()))
            .map(|m| m.len)
    }

    /// One spine position as its row holds it: the ids of its reference and
    /// of its text units, not yet the strings they stand for.
    fn row(&self, meta: &SpineMeta, pos: usize) -> Option<SpineRow<'_>> {
        if pos >= meta.len {
            return None;
        }
        let base = (meta.row_base + pos) * ROW_BYTES;
        let rec = self.rows.get(base..base + ROW_BYTES)?;
        let off = Self::u32s(&self.off);
        let csr = Self::u32s(&self.csr);
        let start = *off.get(meta.off_base + pos)? as usize;
        let end = *off.get(meta.off_base + pos + 1)? as usize;
        Some(SpineRow {
            ref_id: u32::from_le_bytes(rec[0..4].try_into().ok()?),
            verse_id: u32::from_le_bytes(rec[4..8].try_into().ok()?),
            order_in_tradition: u32::from_le_bytes(rec[8..12].try_into().ok()?),
            corpus_rank: rec[12],
            corpus_id: rec[13] as usize,
            slug_ids: csr.get(meta.csr_base + start..meta.csr_base + end)?,
        })
    }

    /// Materialise one spine position.
    pub fn verse_at(&self, edition: &str, tradition: &str, pos: u32) -> Option<SpineVerse> {
        let meta = self
            .meta
            .get(&(edition.to_string(), tradition.to_string()))?;
        let row = self.row(meta, pos as usize)?;
        Some(SpineVerse {
            verse_id: row.verse_id,
            verse_reference: self.refs.owned(row.ref_id).unwrap_or_default(),
            text_unit_slugs: row
                .slug_ids
                .iter()
                .filter_map(|id| self.slugs.get(*id).map(str::to_string))
                .collect(),
            corpus: self.corpora.get(row.corpus_id).cloned().unwrap_or_default(),
            corpus_rank: row.corpus_rank,
            order_in_tradition: row.order_in_tradition,
        })
    }

    /// The references of the positions `lo..=hi` of a spine, in order: what
    /// `verse_at` gives each as its `verse_reference`, for a caller that
    /// wants nothing else of the verses. `/v1/structure` reads whole books
    /// this way, and materialising every verse's slugs and corpus to drop
    /// them was most of its work.
    pub fn references_between(
        &self,
        edition: &str,
        tradition: &str,
        lo: u32,
        hi: u32,
    ) -> impl Iterator<Item = Vec<String>> + '_ {
        let meta = self.meta.get(&(edition.to_string(), tradition.to_string()));
        (lo..=hi).filter_map(move |pos| {
            let row = self.row(meta?, pos as usize)?;
            Some(self.refs.owned(row.ref_id).unwrap_or_default())
        })
    }

    /// Inclusive slice of the spine. This is what makes a range a positional
    /// operation rather than a label comparison.
    pub fn slice(&self, edition: &str, tradition: &str, lo: u32, hi: u32) -> Vec<SpineVerse> {
        let Some(len) = self.spine_len(edition, tradition) else {
            return Vec::new();
        };
        let (lo, hi) = (lo.min(hi), lo.max(hi));
        let hi = (hi as usize).min(len.saturating_sub(1));
        (lo as usize..=hi)
            .filter_map(|pos| self.verse_at(edition, tradition, pos as u32))
            .collect()
    }

    /// Text unit slugs selected by search range clauses, unioned over several
    /// `(edition, tradition)` spines.
    ///
    /// A search runs over every requested edition, so its range has to as well:
    /// resolving `range=ot` against bible.sblgnt alone yields nothing, and the
    /// search then answers zero for a query that has 395 hits once the editions
    /// are reordered. The primary edition keeps its role for ordering and
    /// versification only.
    ///
    /// Search scopes by *label*, not by position: `range=MAT 5` means the verses
    /// an edition calls Matthew 5, wherever the tradition happens to read them.
    /// That is the same distinction the chapter fix in `/v1/text` turned on, and
    /// it matters more here -- a positional window would silently widen a search.
    /// Ids index `slugs.txt`, the dictionary every compiled artifact shares, so
    /// the search index can take them directly rather than round-tripping through
    /// strings and a hash lookup per slug. They come back sorted and distinct.
    ///
    /// Cost model, since a wide edition list multiplies whatever is per spine:
    /// a corpus clause is an OR of the per-spine bitsets built at open, a label
    /// clause decides each of the ~41k labels once and then walks each spine's
    /// rows, and every clause accumulates into one bitset over the slug ids so
    /// nothing is sorted or deduplicated afterwards.
    pub fn slug_ids_for_clauses_in(
        &self,
        spines: &[(&str, &str)],
        clauses: &[SearchRangeClause],
    ) -> Vec<u32> {
        let mut selected = SlugSet::new(self.slugs.len());
        for clause in clauses {
            self.select_clause_into(spines, clause, &mut selected);
        }
        selected.ids()
    }

    fn select_clause_into(
        &self,
        spines: &[(&str, &str)],
        clause: &SearchRangeClause,
        selected: &mut SlugSet,
    ) {
        // A corpus clause never looks at a row: each spine's corpus membership
        // was folded into a bitset when the artifacts were opened.
        if let SearchRangeClause::Corpus { corpus_ids } = clause {
            let wanted: Vec<usize> = self
                .corpora
                .iter()
                .enumerate()
                .filter(|(_, name)| corpus_ids.contains(name))
                .map(|(id, _)| id)
                .collect();
            for (edition, tradition) in spines {
                let Some(sets) = self
                    .corpus_slugs
                    .get(&(edition.to_string(), tradition.to_string()))
                else {
                    continue;
                };
                for corpus in &wanted {
                    if let Some(set) = sets.get(*corpus) {
                        selected.union_with(set);
                    }
                }
            }
            return;
        }

        // A verse range is bounded by verse_id, matching how /v1/text resolves
        // one: an edition's label order and its reading order can disagree.
        if let SearchRangeClause::VerseRange {
            start_references,
            end_references,
        } = clause
        {
            for (edition, tradition) in spines {
                // Either endpoint may be a split verse with several rows; run from
                // the start verse's first row to the end verse's last.
                let start = self.verse_id_span_of_any(edition, tradition, start_references);
                let end = self.verse_id_span_of_any(edition, tradition, end_references);
                let (Some((start_id, _)), Some((_, end_id))) = (start, end) else {
                    continue;
                };
                if start_id > end_id {
                    continue;
                }
                for pos in
                    self.positions_with_verse_id_between(edition, tradition, start_id, end_id)
                {
                    let Some(verse) = self.verse_at(edition, tradition, pos) else {
                        continue;
                    };
                    for slug in &verse.text_unit_slugs {
                        if let Some(id) = self.slugs.id(slug) {
                            selected.insert(id);
                        }
                    }
                }
            }
            return;
        }

        // Decide once per distinct label rather than once per spine position.
        // There are ~41k labels against ~2M positions, and matching positionally
        // would mean materialising a reference and a slug list for every one --
        // which is what made `range=ot` twice the cost of the whole query.
        let books = match clause {
            SearchRangeClause::Book { book_tokens }
            | SearchRangeClause::ChapterRange { book_tokens, .. }
            | SearchRangeClause::ChapterLabel { book_tokens, .. } => self.refs.books(book_tokens),
            _ => Vec::new(),
        };
        let matches_reference = |id: u32| -> bool {
            let in_books = || books.contains(&self.refs.book(id));
            match clause {
                SearchRangeClause::Book { .. } => in_books(),
                SearchRangeClause::ChapterRange {
                    start_chapter,
                    end_chapter,
                    ..
                } => {
                    in_books() && {
                        let chapter = self
                            .refs
                            .part(id, 1)
                            .and_then(|value| value.parse::<u32>().ok())
                            .unwrap_or(0);
                        (*start_chapter..=*end_chapter).contains(&chapter)
                    }
                }
                SearchRangeClause::ChapterLabel { chapter_label, .. } => {
                    in_books() && self.refs.part(id, 1) == Some(chapter_label.as_str())
                }
                SearchRangeClause::Exact { .. }
                | SearchRangeClause::Corpus { .. }
                | SearchRangeClause::VerseRange { .. } => false,
            }
        };
        let matching_refs: Vec<bool> = match clause {
            // References named whole are looked up, not looked for.
            SearchRangeClause::Exact { references } => self.refs.among(references),
            _ => (0..self.refs.len() as u32).map(matches_reference).collect(),
        };

        // Every label clause names its books, and the prefix table knows the
        // first and last position each book occupies in a spine. Walking only
        // those spans turns a 31k-row pass per edition into one over a book.
        let book_tokens: Vec<&String> = match clause {
            SearchRangeClause::Book { book_tokens }
            | SearchRangeClause::ChapterRange { book_tokens, .. }
            | SearchRangeClause::ChapterLabel { book_tokens, .. } => book_tokens.iter().collect(),
            SearchRangeClause::Exact { references } => references
                .iter()
                .filter_map(|reference| reference.first())
                .collect(),
            SearchRangeClause::Corpus { .. } | SearchRangeClause::VerseRange { .. } => Vec::new(),
        };

        let off = Self::u32s(&self.off);
        let csr = Self::u32s(&self.csr);
        for (edition, tradition) in spines {
            let Some(meta) = self.meta.get(&(edition.to_string(), tradition.to_string())) else {
                continue;
            };
            let mut spans: Vec<(usize, usize)> = book_tokens
                .iter()
                .filter_map(|book| {
                    self.prefix_span(edition, tradition, std::slice::from_ref(*book))
                })
                .map(|(first, last)| (first as usize, (last as usize + 1).min(meta.len)))
                .collect();
            spans.sort_unstable();
            spans.dedup();
            for pos in spans.into_iter().flat_map(|(first, end)| first..end) {
                let base = (meta.row_base + pos) * ROW_BYTES;
                let Some(rec) = self.rows.get(base..base + ROW_BYTES) else {
                    continue;
                };
                let ref_id = u32::from_le_bytes(rec[0..4].try_into().unwrap_or_default()) as usize;
                if !matching_refs.get(ref_id).copied().unwrap_or(false) {
                    continue;
                }
                let (Some(start), Some(end)) = (
                    off.get(meta.off_base + pos).copied(),
                    off.get(meta.off_base + pos + 1).copied(),
                ) else {
                    continue;
                };
                if let Some(ids) =
                    csr.get(meta.csr_base + start as usize..meta.csr_base + end as usize)
                {
                    for id in ids {
                        selected.insert(*id);
                    }
                }
            }
        }
    }

    /// One bitset of slug ids per corpus for every spine, so a corpus range is
    /// answered without touching the rows. 69 spines by four corpora over 39.5k
    /// slugs is about 1.4 MB.
    fn build_corpus_slugs(
        rows: &Mmap,
        off: &Mmap,
        csr: &Mmap,
        meta: &HashMap<(String, String), SpineMeta>,
        corpus_count: usize,
        slug_count: usize,
    ) -> HashMap<(String, String), Vec<SlugSet>> {
        let off = Self::u32s(off);
        let csr = Self::u32s(csr);
        meta.iter()
            .map(|(key, meta)| {
                let mut sets: Vec<SlugSet> = (0..corpus_count)
                    .map(|_| SlugSet::new(slug_count))
                    .collect();
                for pos in 0..meta.len {
                    let base = (meta.row_base + pos) * ROW_BYTES;
                    let Some(rec) = rows.get(base..base + ROW_BYTES) else {
                        continue;
                    };
                    let Some(set) = sets.get_mut(rec[13] as usize) else {
                        continue;
                    };
                    let (Some(start), Some(end)) = (
                        off.get(meta.off_base + pos).copied(),
                        off.get(meta.off_base + pos + 1).copied(),
                    ) else {
                        continue;
                    };
                    if let Some(ids) =
                        csr.get(meta.csr_base + start as usize..meta.csr_base + end as usize)
                    {
                        for id in ids {
                            set.insert(*id);
                        }
                    }
                }
                (key.clone(), sets)
            })
            .collect()
    }

    /// Distinct second components -- chapter labels, mostly -- for a book in one
    /// edition, in reading order. Drives the chapter list in `/v1/text`
    /// navigation, which the SQL got with a GROUP BY over `ref_lookup`.
    pub fn chapter_labels_for_book(
        &self,
        edition: &str,
        tradition: &str,
        book_tokens: &[String],
    ) -> Vec<String> {
        let Some(meta) = self.meta.get(&(edition.to_string(), tradition.to_string())) else {
            return Vec::new();
        };
        // Decide per label, not per position: ~41k references against 1.47M rows.
        let books = self.refs.books(book_tokens);
        let label_of: Vec<Option<&str>> = (0..self.refs.len() as u32)
            .map(|id| {
                books
                    .contains(&self.refs.book(id))
                    .then(|| self.refs.part(id, 1))
                    .flatten()
            })
            .collect();

        let mut first_seen: HashMap<&str, u32> = HashMap::new();
        for pos in 0..meta.len {
            let base = (meta.row_base + pos) * ROW_BYTES;
            let Some(rec) = self.rows.get(base..base + ROW_BYTES) else {
                continue;
            };
            let ref_id = u32::from_le_bytes(rec[0..4].try_into().unwrap_or_default()) as usize;
            let Some(Some(label)) = label_of.get(ref_id) else {
                continue;
            };
            let verse_id = u32::from_le_bytes(rec[4..8].try_into().unwrap_or_default());
            first_seen
                .entry(label)
                .and_modify(|seen| *seen = (*seen).min(verse_id))
                .or_insert(verse_id);
        }

        let mut labels: Vec<(&str, u32)> = first_seen.into_iter().collect();
        labels.sort_by_key(|(label, verse_id)| (*verse_id, *label));
        labels
            .into_iter()
            .map(|(label, _)| label.to_string())
            .collect()
    }

    /// Every (edition, book token, chapter label) with the lowest verse_id in
    /// that edition which carries it, ordered by edition, book, then that
    /// verse_id. Drives `/v1/corpora`, which the SQL got by grouping the whole
    /// of `ref_lookup`.
    ///
    /// verse_id is only meaningful within one edition -- bible.brenton reaches
    /// SIR 1:1 at 24131 while bible.rahlfs_lxx, which carries more deuterocanon,
    /// reaches its Sirach prologue at 24264 -- so the rows are keyed per edition
    /// and the caller merges the per-edition label orders. Taking the minimum
    /// across editions put the prologue between Sirach 6 and 7.
    ///
    /// Walks every spine: the same verse appears once per tradition, but `min`
    /// is idempotent so the aggregate is unchanged. Called once and cached.
    pub fn book_chapters(&self) -> Vec<(String, String, String, u32)> {
        let mut min_verse: HashMap<(&str, &str, &str), u32> = HashMap::new();
        for ((edition, _tradition), meta) in &self.meta {
            for pos in 0..meta.len {
                let base = (meta.row_base + pos) * ROW_BYTES;
                let Some(rec) = self.rows.get(base..base + ROW_BYTES) else {
                    continue;
                };
                let ref_id = u32::from_le_bytes(rec[0..4].try_into().unwrap_or_default());
                let (Some(book), Some(chapter)) =
                    (self.refs.part(ref_id, 0), self.refs.part(ref_id, 1))
                else {
                    continue;
                };
                let verse_id = u32::from_le_bytes(rec[4..8].try_into().unwrap_or_default());
                min_verse
                    .entry((edition.as_str(), book, chapter))
                    .and_modify(|seen| *seen = (*seen).min(verse_id))
                    .or_insert(verse_id);
            }
        }
        let mut out: Vec<(String, String, String, u32)> = min_verse
            .into_iter()
            .map(|((edition, book, chapter), verse_id)| {
                (
                    edition.to_string(),
                    book.to_string(),
                    chapter.to_string(),
                    verse_id,
                )
            })
            .collect();
        out.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then(a.1.cmp(&b.1))
                .then(a.3.cmp(&b.3))
                .then(a.2.cmp(&b.2))
        });
        out
    }

    /// The book tokens each edition has text under, as its references name
    /// them, in the edition's own reading order (its verse_id, as above, so
    /// walking every tradition's spine of an edition changes nothing). This
    /// is what an edition covers at the level a reader navigates by: a scroll
    /// of Isaiah is in the Old Testament and has nothing for Genesis.
    pub fn edition_books(&self) -> HashMap<String, Vec<String>> {
        // Every spine's every row is read, so a row's book is its number
        // and the tokens are looked up once at the end.
        let tokens = self.refs.book_tokens();
        let mut first_seen: HashMap<&str, Vec<Option<u32>>> = HashMap::new();
        for ((edition, _tradition), meta) in &self.meta {
            let books = first_seen
                .entry(edition.as_str())
                .or_insert_with(|| vec![None; tokens.len()]);
            for pos in 0..meta.len {
                let base = (meta.row_base + pos) * ROW_BYTES;
                let Some(rec) = self.rows.get(base..base + ROW_BYTES) else {
                    continue;
                };
                let ref_id = u32::from_le_bytes(rec[0..4].try_into().unwrap_or_default());
                // `NO_BOOK` is past every book's number.
                let Some(seen) = books.get_mut(self.refs.book(ref_id) as usize) else {
                    continue;
                };
                let verse_id = u32::from_le_bytes(rec[4..8].try_into().unwrap_or_default());
                *seen = Some(seen.map_or(verse_id, |first| first.min(verse_id)));
            }
        }
        first_seen
            .into_iter()
            .map(|(edition, books)| {
                let mut books: Vec<(&str, u32)> = tokens
                    .iter()
                    .zip(books)
                    .filter_map(|(token, first)| Some((*token, first?)))
                    .collect();
                books.sort_by_key(|(book, verse_id)| (*verse_id, *book));
                (
                    edition.to_string(),
                    books
                        .into_iter()
                        .map(|(book, _)| book.to_string())
                        .collect(),
                )
            })
            .collect()
    }

    /// Raw record at a position, without materialising strings.
    fn raw_row(&self, meta: &SpineMeta, pos: usize) -> Option<(u32, u32, u8)> {
        let base = (meta.row_base + pos) * ROW_BYTES;
        let rec = self.rows.get(base..base + ROW_BYTES)?;
        let verse_id = u32::from_le_bytes(rec[4..8].try_into().ok()?);
        let order_in_tradition = u32::from_le_bytes(rec[8..12].try_into().ok()?);
        Some((verse_id, order_in_tradition, rec[12]))
    }

    /// The spine is stored in (corpus_rank, order_in_tradition, verse_id) order --
    /// the same ordering the SQL these replace used -- so position lookups are a
    /// binary search rather than a scan.
    fn partition_point(&self, meta: &SpineMeta, pred: impl Fn((u8, u32, u32)) -> bool) -> usize {
        let (mut lo, mut hi) = (0usize, meta.len);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let key = match self.raw_row(meta, mid) {
                Some((verse_id, order, rank)) => (rank, order, verse_id),
                None => break,
            };
            if pred(key) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// First slot strictly after the anchor, used to bound a display window.
    pub fn next_slot_after(
        &self,
        edition: &str,
        tradition: &str,
        corpus_rank: u8,
        order_in_tradition: u32,
    ) -> Option<(u8, u32)> {
        let meta = self
            .meta
            .get(&(edition.to_string(), tradition.to_string()))?;
        let anchor = (corpus_rank, order_in_tradition);
        let pos = self.partition_point(meta, |(rank, order, _)| (rank, order) <= anchor);
        if pos >= meta.len {
            return None;
        }
        let (_, order, rank) = self.raw_row(meta, pos)?;
        Some((rank, order))
    }

    /// Positions whose slot falls in [from, until), where `until` is exclusive and
    /// `None` means "to the end of the spine".
    pub fn positions_in_slot_range(
        &self,
        edition: &str,
        tradition: &str,
        from: (u8, u32),
        until: Option<(u8, u32)>,
    ) -> Option<(u32, u32)> {
        let meta = self
            .meta
            .get(&(edition.to_string(), tradition.to_string()))?;
        let start = self.partition_point(meta, |(rank, order, _)| (rank, order) < from);
        let end = match until {
            Some(until) => self.partition_point(meta, |(rank, order, _)| (rank, order) < until),
            None => meta.len,
        };
        if start >= end {
            return None;
        }
        Some((start as u32, (end - 1) as u32))
    }

    /// The `window_size` references immediately before or after an anchor, in
    /// reading order. Returns None when the anchor is at the corresponding edge.
    #[allow(clippy::too_many_arguments)]
    pub fn adjacent_window(
        &self,
        edition: &str,
        tradition: &str,
        corpus_rank: u8,
        order_in_tradition: u32,
        verse_id: u32,
        window_size: usize,
        backwards: bool,
    ) -> Option<Vec<Vec<String>>> {
        let meta = self
            .meta
            .get(&(edition.to_string(), tradition.to_string()))?;
        let anchor = (corpus_rank, order_in_tradition, verse_id);
        let refs_at = |lo: usize, hi: usize| -> Vec<Vec<String>> {
            (lo..hi)
                .filter_map(|pos| {
                    let base = (meta.row_base + pos) * ROW_BYTES;
                    let rec = self.rows.get(base..base + ROW_BYTES)?;
                    let ref_id = u32::from_le_bytes(rec[0..4].try_into().ok()?);
                    self.refs.owned(ref_id)
                })
                .collect()
        };
        let window = if backwards {
            let before = self.partition_point(meta, |key| key < anchor);
            if before == 0 {
                return None;
            }
            refs_at(before.saturating_sub(window_size), before)
        } else {
            let after = self.partition_point(meta, |key| key <= anchor);
            if after >= meta.len {
                return None;
            }
            refs_at(after, (after + window_size).min(meta.len))
        };
        (!window.is_empty()).then_some(window)
    }

    /// verse_id at a position, used to bound a range the way the SQL does.
    pub fn verse_id_at(&self, edition: &str, tradition: &str, pos: u32) -> Option<u32> {
        let meta = self
            .meta
            .get(&(edition.to_string(), tradition.to_string()))?;
        self.raw_row(meta, pos as usize)
            .map(|(verse_id, _, _)| verse_id)
    }

    /// Positions whose verse_id falls in [lo, hi], in spine order.
    ///
    /// A range is bounded by verse_id rather than by position because an edition's
    /// label order and its reading order can disagree: bible.brenton carries LXX
    /// labels but is read under the `default` tradition, so `EXO 20:13` sits at a
    /// later position than `EXO 20:15`. Selecting by position would reject that
    /// range; selecting by verse_id returns the three verses the caller asked for.
    ///
    /// verse_id is therefore not monotonic in position for every spine, so this
    /// scans. Spines average ~21k fixed-width rows, which is microseconds.
    pub fn positions_with_verse_id_between(
        &self,
        edition: &str,
        tradition: &str,
        lo: u32,
        hi: u32,
    ) -> Vec<u32> {
        let Some(meta) = self.meta.get(&(edition.to_string(), tradition.to_string())) else {
            return Vec::new();
        };
        (0..meta.len)
            .filter(|pos| {
                self.raw_row(meta, *pos)
                    .is_some_and(|(verse_id, _, _)| verse_id >= lo && verse_id <= hi)
            })
            .map(|pos| pos as u32)
            .collect()
    }

    /// Every position labelled exactly `reference`, in spine order.
    ///
    /// `position_of` knows one position per label, which is all the refpos table
    /// stores. A displayed verse occupies several rows when its builder split it
    /// into more than one alignable unit -- bible.brenton's 1 Kings 2:35 is
    /// org.1kgs.2.35 followed by lxx.1kgs.2.35.a, and its Job 2:9 is six units --
    /// and a request for that verse means all of them. The scan is bounded by the
    /// chapter's prefix span (a whole-spine scan if the label has no chapter key)
    /// and compares the row's interned ref id, so it costs a few hundred u32 reads.
    pub fn positions_of_reference(
        &self,
        edition: &str,
        tradition: &str,
        reference: &[String],
    ) -> Vec<u32> {
        let Some(meta) = self.meta.get(&(edition.to_string(), tradition.to_string())) else {
            return Vec::new();
        };
        let Some(ref_id) = self.refs.id(reference) else {
            return Vec::new();
        };
        if meta.len == 0 {
            return Vec::new();
        }
        let last = meta.len - 1;
        let (lo, hi) = reference
            .get(..2)
            .and_then(|prefix| self.prefix_span(edition, tradition, prefix))
            .map(|(lo, hi)| (lo as usize, (hi as usize).min(last)))
            .unwrap_or((0, last));
        (lo..=hi)
            .filter(|pos| self.row_ref_id(meta, *pos) == Some(ref_id))
            .map(|pos| pos as u32)
            .collect()
    }

    /// Lowest and highest verse_id carried by any position labelled with one of
    /// `candidates`. This is what a range endpoint needs: a range that ends on a
    /// split verse must run to that verse's last unit, not stop at its first.
    pub fn verse_id_span_of_any(
        &self,
        edition: &str,
        tradition: &str,
        candidates: &[Vec<String>],
    ) -> Option<(u32, u32)> {
        candidates
            .iter()
            .flat_map(|reference| self.positions_of_reference(edition, tradition, reference))
            .filter_map(|pos| self.verse_id_at(edition, tradition, pos))
            .fold(None, |span, id| match span {
                None => Some((id, id)),
                Some((lo, hi)) => Some((lo.min(id), hi.max(id))),
            })
    }

    fn row_ref_id(&self, meta: &SpineMeta, pos: usize) -> Option<u32> {
        let base = (meta.row_base + pos) * ROW_BYTES;
        let rec = self.rows.get(base..base + 4)?;
        Some(u32::from_le_bytes(rec.try_into().ok()?))
    }
}

#[cfg(test)]
mod references_tests {
    use super::{References, NO_BOOK};
    use parabible_search_index::dictionary::Dictionary;

    const LINES: [&str; 10] = [
        "",
        "GEN",
        "GEN|1",
        "GEN|1|2",
        "EXO|1|2|a",
        "Ant|1|pr|1",
        "|x",
        "a||b",
        "a|",
        "GEN|10",
    ];

    fn references() -> References {
        let text: String = LINES.iter().map(|line| format!("{line}\n")).collect();
        References::new(Dictionary::new(text, |_, line| !line.is_empty()).unwrap())
    }

    /// The parts as every reference was held before: its line split at the
    /// bars, and nothing for the empty line.
    fn split(line: &str) -> Vec<String> {
        match line {
            "" => Vec::new(),
            _ => line.split('|').map(str::to_string).collect(),
        }
    }

    #[test]
    fn a_reference_has_the_parts_its_line_splits_into() {
        let refs = references();
        assert_eq!(refs.len(), LINES.len());
        for (id, line) in LINES.iter().enumerate() {
            let (id, expected) = (id as u32, split(line));
            assert_eq!(refs.owned(id), Some(expected.clone()), "{line:?}");
            for k in 0..expected.len() + 2 {
                assert_eq!(
                    refs.part(id, k),
                    expected.get(k).map(String::as_str),
                    "{line:?} {k}"
                );
            }
            if !line.is_empty() {
                assert_eq!(refs.id(&expected), Some(id), "{line:?}");
            }
        }
        let past = LINES.len() as u32;
        assert_eq!(refs.owned(past), None);
        assert_eq!(refs.part(past, 0), None);
        assert_eq!(refs.book(past), NO_BOOK);
        assert_eq!(refs.id(&["GEN".to_string(), "3".to_string()]), None);
        assert_eq!(refs.id(&[]), None);
    }

    /// The references a comparison of each one's parts with every candidate
    /// finds, which is how a range naming a reference whole was read.
    fn compared(lines: &[&str], candidates: &[Vec<String>]) -> Vec<bool> {
        lines
            .iter()
            .map(|line| candidates.contains(&split(line)))
            .collect()
    }

    #[test]
    fn a_candidate_is_found_where_comparing_parts_finds_it() {
        let refs = references();
        let parts = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        let mut each: Vec<Vec<String>> = LINES.iter().map(|line| split(line)).collect();
        each.extend([
            // Joined, these are lines; in parts they are no reference.
            parts(&["GEN|1"]),
            parts(&["GEN", "1|2"]),
            parts(&["GEN|1", "2"]),
            parts(&["EXO", "1|2", "a"]),
            parts(&["a|", "b"]),
            parts(&["a", "|b"]),
            parts(&["|x"]),
            parts(&["a|"]),
            parts(&["|"]),
            // Lines' beginnings and no line at all.
            parts(&[""]),
            parts(&["", ""]),
            parts(&["GEN", ""]),
            parts(&["GEN", "1", "2", "a"]),
            parts(&["GEN", "3"]),
            parts(&["LEV"]),
        ]);
        for candidate in &each {
            let one = std::slice::from_ref(candidate);
            assert_eq!(refs.among(one), compared(&LINES, one), "{candidate:?}");
        }
        for some in [&each[..], &each[1..4], &each[10..], &[]] {
            assert_eq!(refs.among(some), compared(&LINES, some));
        }
    }

    /// Every reference the artifacts name is looked up as itself; asked for
    /// an eighth of them at a time, those are found and no other; and none
    /// is found when two of its parts are given as one. Needs the compiled
    /// artifacts and passes vacuously without.
    #[test]
    fn every_reference_of_the_artifacts_is_found_as_itself_and_no_other() {
        let dir = std::env::var("PB3_ARTIFACT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../data3/build/artifacts")
            });
        let Ok(text) = std::fs::read_to_string(dir.join("refs.txt")) else {
            return;
        };
        let lines: Vec<&str> = text.lines().collect();
        let refs = References::open(&dir).unwrap();
        assert_eq!(refs.len(), lines.len());

        // No two references are one line, so comparing parts finds a
        // candidate in one place at most, and that place is its own.
        let mut seen = std::collections::HashSet::new();
        for (id, line) in lines.iter().enumerate() {
            assert!(seen.insert(*line), "{line:?} stands twice");
            if !line.is_empty() {
                assert_eq!(refs.id(&split(line)), Some(id as u32), "{line:?}");
            }
        }

        const SHARE: usize = 8;
        for first in 0..SHARE.min(lines.len()) {
            let asked = |id: usize| id % SHARE == first;
            let candidates: Vec<Vec<String>> = (first..lines.len())
                .step_by(SHARE)
                .map(|id| split(lines[id]))
                .collect();
            let found = refs.among(&candidates);
            let wrong = (0..lines.len()).find(|id| found[*id] != asked(*id));
            assert_eq!(
                wrong.map(|id| lines[id]),
                None,
                "every {SHARE}th from {first}"
            );
        }

        let merged: Vec<Vec<String>> = lines
            .iter()
            .filter_map(|line| line.split_once('|'))
            .filter(|(_, rest)| rest.contains('|'))
            .map(|(book, rest)| vec![book.to_string(), rest.to_string()])
            .collect();
        let found = refs.among(&merged).iter().position(|found| *found);
        assert_eq!(found.map(|id| lines[id]), None, "found for merged parts");
    }

    #[test]
    fn references_of_one_book_share_its_number() {
        let refs = references();
        let tokens = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        for (id, line) in LINES.iter().enumerate() {
            let book = split(line).first().cloned();
            for token in ["GEN", "EXO", "Ant", "", "a", "LEV", "GE"] {
                let wanted = refs.books(&tokens(&[token]));
                assert_eq!(
                    wanted.contains(&refs.book(id as u32)),
                    book.as_deref() == Some(token),
                    "{line:?} {token:?}"
                );
            }
        }
        // A token no reference begins with names no book.
        assert!(refs.books(&tokens(&["LEV", "GE"])).is_empty());
        assert_eq!(refs.books(&tokens(&["GEN", "LEV", "EXO"])).len(), 2);
    }
}

#[cfg(test)]
mod prefix_tests {
    use super::{prefix_lookup, prefix_slots};

    fn key(edition: &str, tradition: &str, reference: &str) -> Vec<u8> {
        format!("{edition}\t{tradition}\t{reference}\t").into_bytes()
    }

    fn lookup(table: &[u8], edition: &str, tradition: &str, reference: &str) -> Option<(u32, u32)> {
        prefix_lookup(
            table,
            &prefix_slots(table).unwrap(),
            &key(edition, tradition, reference),
        )
    }

    #[test]
    fn a_key_is_found_wherever_its_line_stands() {
        let table = b"a.x\tbhs\tGEN\t0\t9\na.x\tbhs\tGEN|1\t0\t4\na.x\tbhs\tGEN|10\t7\t7\na.x\tbhs\tGEN|2\t5\t6\na.x\tlxx\tGEN\t0\t9\na.xy\tbhs\tGEN\t3\t3\n";
        assert_eq!(lookup(table, "a.x", "bhs", "GEN"), Some((0, 9)));
        assert_eq!(lookup(table, "a.x", "bhs", "GEN|1"), Some((0, 4)));
        assert_eq!(lookup(table, "a.x", "bhs", "GEN|10"), Some((7, 7)));
        assert_eq!(lookup(table, "a.x", "bhs", "GEN|2"), Some((5, 6)));
        assert_eq!(lookup(table, "a.x", "lxx", "GEN"), Some((0, 9)));
        assert_eq!(lookup(table, "a.xy", "bhs", "GEN"), Some((3, 3)));
        // The same table without its last newline.
        let unterminated = &table[..table.len() - 1];
        assert_eq!(lookup(unterminated, "a.xy", "bhs", "GEN"), Some((3, 3)));
        assert_eq!(lookup(unterminated, "a.x", "bhs", "GEN"), Some((0, 9)));
    }

    #[test]
    fn a_key_the_table_lacks_is_not_found() {
        let table = b"a.x\tbhs\tGEN\t0\t9\na.x\tbhs\tGEN|1\t0\t4\n";
        for (edition, tradition, reference) in [
            ("a.x", "bhs", "GE"),
            ("a.x", "bhs", "GEN|"),
            ("a.x", "bhs", "GEN|11"),
            ("a.x", "bh", "GEN"),
            ("a", "bhs", "GEN"),
            ("a.w", "bhs", "GEN"),
            ("a.y", "bhs", "GEN"),
            ("", "", ""),
            // A key reaching into the line's numbers is not a key.
            ("a.x", "bhs", "GEN\t0"),
            ("a.x", "bhs\tGEN", "0"),
        ] {
            assert_eq!(
                lookup(table, edition, tradition, reference),
                None,
                "{reference:?}"
            );
        }
        assert_eq!(lookup(b"", "a.x", "bhs", "GEN"), None);
    }

    /// The table is read as the map it replaced was: only lines of five
    /// fields count, in any order, and a key's later line stands.
    #[test]
    fn lines_are_read_as_the_map_read_them() {
        let table = b"b\tbhs\tGEN\t5\t6\nshort\tline\t1\t2\na\tbhs\tGEN\t0\t9\none\ttoo\tmany\t1\t2\t3\n\nb\tbhs\tGEN\t7\t8\nc\tbhs\tGEN\tx\t4\n";
        assert_eq!(lookup(table, "a", "bhs", "GEN"), Some((0, 9)));
        assert_eq!(lookup(table, "b", "bhs", "GEN"), Some((7, 8)));
        assert_eq!(lookup(table, "c", "bhs", "GEN"), Some((0, 4)));
        assert_eq!(lookup(table, "short", "line", "1"), None);
        assert_eq!(lookup(table, "one", "too", "many"), None);
    }

    /// Every line of the artifacts' table is found under its own key with its
    /// own span. Needs the compiled artifacts and passes vacuously without.
    #[test]
    fn every_line_of_the_artifacts_table_is_found() {
        let dir = std::env::var("PB3_ARTIFACT_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../data3/build/artifacts")
            });
        let Ok(table) = std::fs::read(dir.join("prefix.idx")) else {
            return;
        };
        let slots = prefix_slots(&table).unwrap();
        let mut lines = 0usize;
        for line in table
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            let text = std::str::from_utf8(line).unwrap();
            let parts: Vec<&str> = text.split('\t').collect();
            assert_eq!(parts.len(), 5, "{text}");
            let expected = (parts[3].parse().unwrap(), parts[4].parse().unwrap());
            assert_eq!(
                prefix_lookup(&table, &slots, &key(parts[0], parts[1], parts[2])),
                Some(expected),
                "{text}"
            );
            lines += 1;
        }
        assert!(lines > 0);
    }
}
