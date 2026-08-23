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
    refpos: Mmap,
    slug2pos: Mmap,
    slug_ids: HashMap<String, u32>,
    refpos_editions: HashMap<String, u16>,
    refpos_traditions: HashMap<String, u8>,
    ref_ids: HashMap<String, u32>,
    prefix: HashMap<(String, String, String), (u32, u32)>,
    refs: Vec<Vec<String>>,
    corpora: Vec<String>,
    slugs: Vec<String>,
}

fn mmap(dir: &Path, name: &str) -> Result<Mmap, AppError> {
    let path = dir.join(name);
    let file = File::open(&path)
        .map_err(|err| AppError::Internal(format!("artifact {} unreadable: {err}", path.display())))?;
    // Safety: artifacts are immutable once published; the compiler writes them to a
    // fresh directory and the deploy swaps the directory atomically.
    unsafe { Mmap::map(&file) }
        .map_err(|err| AppError::Internal(format!("mmap {} failed: {err}", path.display())))
}

fn read_lines(dir: &Path, name: &str) -> Result<Vec<String>, AppError> {
    let path = dir.join(name);
    let file = File::open(&path)
        .map_err(|err| AppError::Internal(format!("artifact {} unreadable: {err}", path.display())))?;
    BufReader::new(file)
        .lines()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| AppError::Internal(format!("reading {}: {err}", path.display())))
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

        let mut prefix = HashMap::new();
        for line in read_lines(dir, "prefix.idx")? {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() == 5 {
                prefix.insert(
                    (
                        parts[0].to_string(),
                        parts[1].to_string(),
                        parts[2].to_string(),
                    ),
                    (parts[3].parse().unwrap_or(0), parts[4].parse().unwrap_or(0)),
                );
            }
        }

        // Line N is id N; the compiler reserves id 0 as the empty slot.
        let raw_refs = read_lines(dir, "refs.txt")?;
        // Only ~41k distinct reference paths, so a lookup map here is cheap; it is
        // the per-position table that had to move off the heap.
        let ref_ids: HashMap<String, u32> = raw_refs
            .iter()
            .enumerate()
            .filter(|(_, line)| !line.is_empty())
            .map(|(id, line)| (line.clone(), id as u32))
            .collect();
        let refs = raw_refs
            .into_iter()
            .map(|line| {
                if line.is_empty() {
                    Vec::new()
                } else {
                    line.split('|').map(str::to_string).collect()
                }
            })
            .collect();

        let slug_lines = read_lines(dir, "slugs.txt")?;

        Ok(Self {
            rows: mmap(dir, "spine.rows")?,
            csr: mmap(dir, "spine.csr")?,
            off: mmap(dir, "spine.off")?,
            meta,
            refpos: mmap(dir, "refpos.bin")?,
            slug2pos: mmap(dir, "slug2pos.bin")?,
            refpos_editions,
            refpos_traditions,
            ref_ids,
            prefix,
            refs,
            corpora: read_lines(dir, "corpora.txt")?,
            slug_ids: slug_lines
                .iter()
                .enumerate()
                .filter(|(_, line)| !line.is_empty())
                .map(|(id, line)| (line.clone(), id as u32))
                .collect(),
            slugs: slug_lines,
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
            let Some(&slug_id) = self.slug_ids.get(slug) else {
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

    /// Position of an exact reference, e.g. `["EXO","20","13"]`.
    pub fn position_of(&self, edition: &str, tradition: &str, reference: &[String]) -> Option<u32> {
        let ed = *self.refpos_editions.get(edition)?;
        let tr = *self.refpos_traditions.get(tradition)?;
        let ref_id = *self.ref_ids.get(&reference.join("|"))?;
        let key = (ed, tr, ref_id);

        let n = self.refpos.len() / REFPOS_BYTES;
        let record = |i: usize| -> Option<(u16, u8, u32, u32)> {
            let base = i * REFPOS_BYTES;
            let rec = self.refpos.get(base..base + REFPOS_BYTES)?;
            Some((
                u16::from_le_bytes(rec[0..2].try_into().ok()?),
                rec[2],
                u32::from_le_bytes(rec[4..8].try_into().ok()?),
                u32::from_le_bytes(rec[8..12].try_into().ok()?),
            ))
        };
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (e, t, r, _) = record(mid)?;
            if (e, t, r) < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let (e, t, r, pos) = record(lo)?;
        ((e, t, r) == key).then_some(pos)
    }

    /// First and last position covered by a book- or chapter-level key. These have
    /// no exact row of their own, so without this the lookup would need a scan.
    pub fn prefix_span(
        &self,
        edition: &str,
        tradition: &str,
        reference: &[String],
    ) -> Option<(u32, u32)> {
        self.prefix
            .get(&(
                edition.to_string(),
                tradition.to_string(),
                reference.join("|"),
            ))
            .copied()
    }

    pub fn spine_len(&self, edition: &str, tradition: &str) -> Option<usize> {
        self.meta
            .get(&(edition.to_string(), tradition.to_string()))
            .map(|m| m.len)
    }

    /// Materialise one spine position.
    pub fn verse_at(&self, edition: &str, tradition: &str, pos: u32) -> Option<SpineVerse> {
        let meta = self
            .meta
            .get(&(edition.to_string(), tradition.to_string()))?;
        let pos = pos as usize;
        if pos >= meta.len {
            return None;
        }

        let base = (meta.row_base + pos) * ROW_BYTES;
        let rec = self.rows.get(base..base + ROW_BYTES)?;
        let ref_id = u32::from_le_bytes(rec[0..4].try_into().ok()?);
        let verse_id = u32::from_le_bytes(rec[4..8].try_into().ok()?);
        let order_in_tradition = u32::from_le_bytes(rec[8..12].try_into().ok()?);
        let corpus_rank = rec[12];
        let corpus_id = rec[13] as usize;

        let off = Self::u32s(&self.off);
        let csr = Self::u32s(&self.csr);
        let start = *off.get(meta.off_base + pos)? as usize;
        let end = *off.get(meta.off_base + pos + 1)? as usize;
        let text_unit_slugs = csr
            .get(meta.csr_base + start..meta.csr_base + end)?
            .iter()
            .filter_map(|id| self.slugs.get(*id as usize).cloned())
            .collect();

        Some(SpineVerse {
            verse_id,
            verse_reference: self.refs.get(ref_id as usize).cloned().unwrap_or_default(),
            text_unit_slugs,
            corpus: self.corpora.get(corpus_id).cloned().unwrap_or_default(),
            corpus_rank,
            order_in_tradition,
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

    /// Text unit slugs selected by one search range clause.
    ///
    /// Search scopes by *label*, not by position: `range=MAT 5` means the verses
    /// an edition calls Matthew 5, wherever the tradition happens to read them.
    /// That is the same distinction the chapter fix in `/v1/text` turned on, and
    /// it matters more here -- a positional window would silently widen a search.
    /// Ids index `slugs.txt`, the dictionary every compiled artifact shares, so
    /// the search index can take them directly rather than round-tripping through
    /// strings and a hash lookup per slug.
    pub fn slug_ids_for_clause(
        &self,
        edition: &str,
        tradition: &str,
        clause: &SearchRangeClause,
    ) -> Vec<u32> {
        let Some(len) = self.spine_len(edition, tradition) else {
            return Vec::new();
        };
        // Decide once per distinct label rather than once per spine position.
        // There are ~41k labels against 1.47M positions, and matching positionally
        // would mean materialising a reference and a slug list for every one --
        // which is what made `range=ot` twice the cost of the whole query.
        let matches_reference = |reference: &[String]| -> bool {
            match clause {
                SearchRangeClause::Corpus { .. } => false,
                SearchRangeClause::Book { book_tokens } => reference
                    .first()
                    .is_some_and(|book| book_tokens.contains(book)),
                SearchRangeClause::ChapterRange {
                    book_tokens,
                    start_chapter,
                    end_chapter,
                } => {
                    let chapter = reference
                        .get(1)
                        .and_then(|value| value.parse::<u32>().ok())
                        .unwrap_or(0);
                    reference
                        .first()
                        .is_some_and(|book| book_tokens.contains(book))
                        && (*start_chapter..=*end_chapter).contains(&chapter)
                }
                SearchRangeClause::ChapterLabel {
                    book_tokens,
                    chapter_label,
                } => {
                    reference
                        .first()
                        .is_some_and(|book| book_tokens.contains(book))
                        && reference.get(1) == Some(chapter_label)
                }
                SearchRangeClause::Exact { references } => {
                    references.iter().any(|candidate| candidate == reference)
                }
                SearchRangeClause::VerseRange { .. } => false,
            }
        };

        // A corpus clause is answered by the corpus byte in the row, with no
        // reference comparison at all.
        let wanted_corpora: Vec<u8> = match clause {
            SearchRangeClause::Corpus { corpus_ids } => self
                .corpora
                .iter()
                .enumerate()
                .filter(|(_, name)| corpus_ids.contains(name))
                .map(|(id, _)| id as u8)
                .collect(),
            _ => Vec::new(),
        };
        let by_corpus = matches!(clause, SearchRangeClause::Corpus { .. });

        let matching_refs: Vec<bool> = if by_corpus {
            Vec::new()
        } else {
            self.refs
                .iter()
                .map(|reference| matches_reference(reference))
                .collect()
        };

        // A verse range is bounded by verse_id, matching how /v1/text resolves
        // one: an edition's label order and its reading order can disagree.
        if let SearchRangeClause::VerseRange {
            start_references,
            end_references,
        } = clause
        {
            let start = self.first_position_of_any(edition, tradition, start_references);
            let end = self.first_position_of_any(edition, tradition, end_references);
            let (Some(start), Some(end)) = (start, end) else {
                return Vec::new();
            };
            let (Some(start_id), Some(end_id)) = (
                self.verse_id_at(edition, tradition, start),
                self.verse_id_at(edition, tradition, end),
            ) else {
                return Vec::new();
            };
            if start_id > end_id {
                return Vec::new();
            }
            let mut slugs: Vec<u32> = self
                .positions_with_verse_id_between(edition, tradition, start_id, end_id)
                .into_iter()
                .filter_map(|pos| self.verse_at(edition, tradition, pos))
                .flat_map(|verse| verse.text_unit_slugs)
                .filter_map(|slug| self.slug_ids.get(&slug).copied())
                .collect();
            slugs.sort_unstable();
            slugs.dedup();
            return slugs;
        }

        let Some(meta) = self
            .meta
            .get(&(edition.to_string(), tradition.to_string()))
        else {
            return Vec::new();
        };
        let mut slug_ids: Vec<u32> = Vec::new();
        for pos in 0..len {
            let base = (meta.row_base + pos) * ROW_BYTES;
            let Some(rec) = self.rows.get(base..base + ROW_BYTES) else {
                continue;
            };
            let hit = if by_corpus {
                wanted_corpora.contains(&rec[13])
            } else {
                let ref_id = u32::from_le_bytes(rec[0..4].try_into().unwrap_or_default()) as usize;
                matching_refs.get(ref_id).copied().unwrap_or(false)
            };
            if !hit {
                continue;
            }
            let off = Self::u32s(&self.off);
            let csr = Self::u32s(&self.csr);
            let (Some(start), Some(end)) = (
                off.get(meta.off_base + pos).copied(),
                off.get(meta.off_base + pos + 1).copied(),
            ) else {
                continue;
            };
            if let Some(ids) =
                csr.get(meta.csr_base + start as usize..meta.csr_base + end as usize)
            {
                slug_ids.extend_from_slice(ids);
            }
        }
        slug_ids.sort_unstable();
        slug_ids.dedup();
        slug_ids
    }

    /// Slug for an id from `slug_ids_for_clause`.
    pub fn slug_at(&self, id: u32) -> Option<&str> {
        self.slugs.get(id as usize).map(String::as_str)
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
        let Some(meta) = self
            .meta
            .get(&(edition.to_string(), tradition.to_string()))
        else {
            return Vec::new();
        };
        // Decide per label, not per position: ~41k references against 1.47M rows.
        let label_of: Vec<Option<&str>> = self
            .refs
            .iter()
            .map(|reference| {
                let book = reference.first()?;
                if !book_tokens.contains(book) {
                    return None;
                }
                reference.get(1).map(String::as_str)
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

    /// Every (book token, chapter label) with the lowest verse_id that carries
    /// it, ordered by book then that verse_id. Drives `/v1/corpora`, which the
    /// SQL got by grouping the whole of `ref_lookup`.
    ///
    /// Walks every spine: the same verse appears once per tradition, but `min`
    /// is idempotent so the aggregate is unchanged. Called once and cached.
    pub fn book_chapters(&self) -> Vec<(String, String, u32)> {
        let mut min_verse: HashMap<(&str, &str), u32> = HashMap::new();
        for meta in self.meta.values() {
            for pos in 0..meta.len {
                let base = (meta.row_base + pos) * ROW_BYTES;
                let Some(rec) = self.rows.get(base..base + ROW_BYTES) else {
                    continue;
                };
                let ref_id = u32::from_le_bytes(rec[0..4].try_into().unwrap_or_default()) as usize;
                let Some(reference) = self.refs.get(ref_id) else {
                    continue;
                };
                let (Some(book), Some(chapter)) = (reference.first(), reference.get(1)) else {
                    continue;
                };
                let verse_id = u32::from_le_bytes(rec[4..8].try_into().unwrap_or_default());
                min_verse
                    .entry((book.as_str(), chapter.as_str()))
                    .and_modify(|seen| *seen = (*seen).min(verse_id))
                    .or_insert(verse_id);
            }
        }
        let mut out: Vec<(String, String, u32)> = min_verse
            .into_iter()
            .map(|((book, chapter), verse_id)| {
                (book.to_string(), chapter.to_string(), verse_id)
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.cmp(&b.2)).then(a.1.cmp(&b.1)));
        out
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
                    self.refs.get(ref_id as usize).cloned()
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
        self.raw_row(meta, pos as usize).map(|(verse_id, _, _)| verse_id)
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

    /// Resolve any of a set of candidate references to the earliest matching
    /// position. Callers pass several spellings of the same verse.
    pub fn first_position_of_any(
        &self,
        edition: &str,
        tradition: &str,
        candidates: &[Vec<String>],
    ) -> Option<u32> {
        candidates
            .iter()
            .filter_map(|reference| self.position_of(edition, tradition, reference))
            .min()
    }
}
