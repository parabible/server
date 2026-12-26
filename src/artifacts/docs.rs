//! Token detail, footnotes and metadata, mapped.
//!
//! Between them these serve `/v1/editions/{slug}/tokens/{id}`,
//! `/v1/editions/{slug}/notes/{id}`, `/v1/editions` and `/v1/corpora`.
//!
//! Token features reuse the dictionaries the search postings are built from, so
//! a token is a fixed-width row of value ids -- no per-row JSON decoding of
//! thirty columns to find the handful that are set.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use memmap2::Mmap;

use crate::error::AppError;

/// source u16 | pad u16 | note u32 | offset u64 | len u32 | pad u32
const NOTE_KEY_BYTES: usize = 24;
/// edition u16 | pad u16 | token_id u32 | token u32 | pad u32
const TOK_KEY_BYTES: usize = 16;

fn mmap(dir: &Path, name: &str) -> Result<Mmap, AppError> {
    let path = dir.join(name);
    let file = File::open(&path).map_err(|err| {
        AppError::Internal(format!("artifact {} unreadable: {err}", path.display()))
    })?;
    // Safety: artifacts are immutable once published; deploys swap the directory.
    unsafe { Mmap::map(&file) }
        .map_err(|err| AppError::Internal(format!("mmap {} failed: {err}", path.display())))
}

/// A text artifact of one string to a line, mapped, with where each line
/// starts: the strings `BufRead::lines` would give, without a heap allocation
/// apiece. `surfaces.txt` has 629k of them, 11 MB of text that cost 66 MB held
/// as `String`s.
struct Lines {
    text: Mmap,
    /// Start of each line, then the length of the text.
    starts: Vec<u32>,
}

impl Lines {
    fn open(dir: &Path, name: &str) -> Result<Self, AppError> {
        let text = mmap(dir, name)?;
        std::str::from_utf8(&text).map_err(|err| {
            AppError::Internal(format!("reading {}: {err}", dir.join(name).display()))
        })?;
        if text.len() >= u32::MAX as usize {
            return Err(AppError::Internal(format!(
                "{} is too large to index",
                dir.join(name).display()
            )));
        }
        let mut starts = vec![0u32];
        starts.extend(
            text.iter()
                .enumerate()
                .filter(|(_, byte)| **byte == b'\n')
                .map(|(at, _)| at as u32 + 1),
        );
        // A last line without a newline still ends at the end of the text.
        if starts.last().copied() != Some(text.len() as u32) {
            starts.push(text.len() as u32 + 1);
        }
        starts.shrink_to_fit();
        Ok(Self { text, starts })
    }

    fn len(&self) -> usize {
        self.starts.len() - 1
    }

    fn get(&self, index: usize) -> Option<&str> {
        let start = *self.starts.get(index)? as usize;
        // The next line's start is one past this line's newline.
        let end = (*self.starts.get(index + 1)? as usize - 1).min(self.text.len());
        let line = self.text.get(start..end)?;
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        std::str::from_utf8(line).ok()
    }

    fn iter(&self) -> impl Iterator<Item = &str> + '_ {
        (0..self.len()).map(|index| self.get(index).unwrap_or(""))
    }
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

fn index_of(lines: &[String]) -> HashMap<String, u32> {
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.is_empty())
        .map(|(id, line)| (line.clone(), id as u32))
        .collect()
}

#[derive(Debug, Clone)]
pub struct Note {
    pub note_type: String,
    pub content_html: String,
}

#[derive(Debug, Clone)]
pub struct TokenDetail {
    pub token_id: u64,
    pub surface: String,
    /// Feature name -> value, only those actually set, in `features.idx` order.
    pub features: Vec<(String, String)>,
}

pub struct DocsIndex {
    /// `textual_editions` and `reference_resources`, as the mirror had them.
    pub meta: serde_json::Value,

    notes_keys: Mmap,
    notes_blob: Mmap,
    note_ids: HashMap<String, u32>,
    edition_ids: HashMap<String, u32>,

    tok_keys: Mmap,
    tok_feat: Mmap,
    tok2surf: Mmap,
    tok2local: Mmap,
    /// token -> text unit slug id (`tok2unit.u32`, written by the search
    /// stage); 0 where a token has none. Lets a token's neighbours be judged
    /// to be in the same verse without going through the search index.
    tok2unit: Mmap,
    surfaces: Lines,
    /// edition id -> [lo, hi) token numbers, ascending by lo.
    edition_ranges: Vec<(u16, u32, u32)>,
    /// Index into `edition_ranges` of the last token looked up. Callers walk
    /// tokens in order (a posting, an edition's range), so the next token is
    /// almost always in the same edition and the binary search is skipped.
    last_range: AtomicUsize,
    edition_slugs: Vec<String>,
    /// edition id -> row in tokfeat of its first token. Editions without
    /// word-level data (aligned translations) have no rows: their tokens
    /// have a surface and parents, nothing else, so `tokfeat` does not carry
    /// seventy zero bytes for each of their words.
    feat_base: HashMap<u16, u32>,
    /// The compiler scans morphology-bearing editions first, so feature rows
    /// are the token numbers below this bound and absent at or above it. The
    /// hot lookup is then a compare, not a search; the map above is the
    /// general case, kept for an artifact set laid out otherwise.
    feat_identity_limit: Option<u32>,
    /// Feature names in id order, with the per-feature value dictionaries.
    feature_names: Vec<String>,
    feature_values: Vec<Vec<String>>,
    /// value -> id, per feature. The lexeme profile looks values up by string
    /// (the requested lexeme, a collocate's posting key) as often as by id.
    feature_value_ids: Vec<HashMap<String, u16>>,
}

impl DocsIndex {
    pub fn open(dir: &Path) -> Result<Self, AppError> {
        let meta =
            serde_json::from_str(&std::fs::read_to_string(dir.join("meta.json")).map_err(
                |err| AppError::Internal(format!("artifact meta.json unreadable: {err}")),
            )?)
            .map_err(|err| AppError::Internal(format!("meta.json is not JSON: {err}")))?;

        // features.idx is `id \t name`; ids are dense but not necessarily in
        // file order, so place by id rather than pushing.
        let mut feature_names: Vec<String> = Vec::new();
        for line in read_lines(dir, "features.idx")? {
            let Some((id, name)) = line.split_once('\t') else {
                continue;
            };
            let id: usize = id
                .parse()
                .map_err(|_| AppError::Internal(format!("bad feature index: {line}")))?;
            if feature_names.len() <= id {
                feature_names.resize(id + 1, String::new());
            }
            feature_names[id] = name.to_string();
        }
        let feature_values = (0..feature_names.len())
            .map(|fi| read_lines(dir, &format!("featdict.{fi}.txt")))
            .collect::<Result<Vec<_>, _>>()?;
        let feature_value_ids = feature_values
            .iter()
            .map(|values| {
                values
                    .iter()
                    .enumerate()
                    .filter(|(id, value)| *id > 0 && !value.is_empty())
                    .map(|(id, value)| (value.clone(), id as u16))
                    .collect()
            })
            .collect();

        let mut edition_ranges = Vec::new();
        for line in read_lines(dir, "edranges.idx")? {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() != 3 {
                continue;
            }
            let (Ok(id), Ok(lo), Ok(hi)) =
                (parts[0].parse::<u16>(), parts[1].parse(), parts[2].parse())
            else {
                return Err(AppError::Internal(format!("bad edition range: {line}")));
            };
            edition_ranges.push((id, lo, hi));
        }
        edition_ranges.sort_unstable_by_key(|r| r.1);
        let mut feat_base = HashMap::new();
        for line in read_lines(dir, "featbase.idx")? {
            let Some((id, base)) = line.split_once('\t') else {
                continue;
            };
            let (Ok(id), Ok(base)) = (id.parse::<u16>(), base.parse::<u32>()) else {
                return Err(AppError::Internal(format!("bad feature base: {line}")));
            };
            feat_base.insert(id, base);
        }
        let edition_slugs = read_lines(dir, "editions.txt")?;
        // Identity layout: every edition with feature rows starts its rows at
        // its own first token, and those editions are a prefix of the token
        // numbering (no surface-only edition sits below one with features).
        let feat_identity_limit = {
            let identity = feat_base.iter().all(|(edition, base)| {
                edition_ranges
                    .iter()
                    .any(|r| r.0 == *edition && r.1 == *base)
            });
            let limit = edition_ranges
                .iter()
                .filter(|r| feat_base.contains_key(&r.0))
                .map(|r| r.2)
                .max()
                .unwrap_or(0);
            let prefix = edition_ranges
                .iter()
                .all(|r| feat_base.contains_key(&r.0) == (r.1 < limit));
            (identity && prefix).then_some(limit)
        };

        Ok(Self {
            meta,
            notes_keys: mmap(dir, "notes.idx")?,
            notes_blob: mmap(dir, "notes.bin")?,
            note_ids: index_of(&read_lines(dir, "noteids.txt")?),
            edition_ids: index_of(&edition_slugs),
            tok_keys: mmap(dir, "tokidx.bin")?,
            tok_feat: mmap(dir, "tokfeat.u16")?,
            tok2surf: mmap(dir, "tok2surf.u32")?,
            tok2local: mmap(dir, "tok2local.u32")?,
            tok2unit: mmap(dir, "tok2unit.u32")?,
            surfaces: Lines::open(dir, "surfaces.txt")?,
            edition_ranges,
            last_range: AtomicUsize::new(0),
            edition_slugs,
            feat_base,
            feat_identity_limit,
            feature_names,
            feature_values,
            feature_value_ids,
        })
    }

    /// The edition a token number belongs to, with its range.
    fn edition_of(&self, token: u32) -> Option<(u16, u32, u32)> {
        let last = self.last_range.load(Ordering::Relaxed);
        if let Some(range) = self.edition_ranges.get(last) {
            if token >= range.1 && token < range.2 {
                return Some(*range);
            }
        }
        let i = self
            .edition_ranges
            .partition_point(|r| r.1 <= token)
            .checked_sub(1)?;
        let range = *self.edition_ranges.get(i)?;
        if token >= range.2 {
            return None;
        }
        self.last_range.store(i, Ordering::Relaxed);
        Some(range)
    }

    /// The row of `tokfeat` holding a token's feature ids, or None for a
    /// token of a surface-only edition.
    #[inline]
    fn feature_row(&self, token: u32) -> Option<usize> {
        if let Some(limit) = self.feat_identity_limit {
            return (token < limit).then_some(token as usize);
        }
        let (edition, lo, _) = self.edition_of(token)?;
        let base = *self.feat_base.get(&edition)?;
        Some(base as usize + (token - lo) as usize)
    }

    /// Edition slug of a token number.
    pub fn token_edition(&self, token: u32) -> Option<&str> {
        let (edition, ..) = self.edition_of(token)?;
        self.edition_slugs.get(edition as usize).map(String::as_str)
    }

    /// Edition-local token id of a token number.
    pub fn token_local_id(&self, token: u32) -> Option<u32> {
        let base = token as usize * 4;
        Some(u32::from_le_bytes(
            self.tok2local.get(base..base + 4)?.try_into().ok()?,
        ))
    }

    /// Whether the edition's tokens carry morphology.
    pub fn edition_has_features(&self, edition: &str) -> bool {
        self.edition_ids
            .get(edition)
            .is_some_and(|id| self.feat_base.contains_key(&(*id as u16)))
    }

    // --- Token-level access by artifact token number -------------------------
    //
    // The search bitmaps number tokens the same way `tokfeat.u16` and
    // `tok2surf.u32` do, so a posting can be described without going back
    // through (edition, local id).

    pub fn feature_count(&self) -> usize {
        self.feature_names.len()
    }

    pub fn feature_index(&self, name: &str) -> Option<usize> {
        self.feature_names.iter().position(|n| n == name)
    }

    pub fn feature_name(&self, fi: usize) -> Option<&str> {
        self.feature_names.get(fi).map(String::as_str)
    }

    /// Value id of a feature value, or `None` when no token carries it.
    pub fn feature_value_id(&self, fi: usize, value: &str) -> Option<u16> {
        self.feature_value_ids.get(fi)?.get(value).copied()
    }

    pub fn feature_value(&self, fi: usize, vid: u16) -> Option<&str> {
        if vid == 0 {
            return None;
        }
        self.feature_values
            .get(fi)?
            .get(vid as usize)
            .map(String::as_str)
    }

    /// Every value of a feature with its id, for scans that match on substrings
    /// (Louw-Nida cells are space-separated lists of codes).
    pub fn feature_values(&self, fi: usize) -> impl Iterator<Item = (u16, &str)> + '_ {
        self.feature_values
            .get(fi)
            .into_iter()
            .flat_map(|values| values.iter().enumerate())
            .filter(|(id, value)| *id > 0 && !value.is_empty())
            .map(|(id, value)| (id as u16, value.as_str()))
    }

    /// Feature value id of one token; 0 means the column was NULL, or the
    /// token belongs to a surface-only edition.
    pub fn token_feature_id(&self, token: u32, fi: usize) -> u16 {
        let Some(row) = self.feature_row(token) else {
            return 0;
        };
        let width = self.feature_names.len();
        let base = row * width * 2 + fi * 2;
        self.tok_feat
            .get(base..base + 2)
            .and_then(|b| b.try_into().ok())
            .map(u16::from_le_bytes)
            .unwrap_or(0)
    }

    pub fn token_surface(&self, token: u32) -> Option<&str> {
        self.surfaces.get(self.token_surface_id(token)? as usize)
    }

    /// The text unit a token belongs to, or `None` where it has none.
    pub fn token_unit(&self, token: u32) -> Option<u32> {
        let base = token as usize * 4;
        let unit = u32::from_le_bytes(self.tok2unit.get(base..base + 4)?.try_into().ok()?);
        (unit != 0).then_some(unit)
    }

    /// Index of a token's surface in `surfaces.txt`.
    pub fn token_surface_id(&self, token: u32) -> Option<u32> {
        let base = token as usize * 4;
        Some(u32::from_le_bytes(
            self.tok2surf.get(base..base + 4)?.try_into().ok()?,
        ))
    }

    /// Every distinct surface, by id.
    pub fn surfaces(&self) -> impl Iterator<Item = &str> + '_ {
        self.surfaces.iter()
    }

    /// Every edition with tokens: its slug and its `[lo, hi)` token numbers.
    pub fn editions(&self) -> impl Iterator<Item = (&str, u32, u32)> + '_ {
        self.edition_ranges.iter().filter_map(|(id, lo, hi)| {
            Some((self.edition_slugs.get(*id as usize)?.as_str(), *lo, *hi))
        })
    }

    /// Tokens in the artifacts, every edition counted.
    pub fn token_count(&self) -> u32 {
        (self.tok2surf.len() / 4) as u32
    }

    pub fn note(&self, source: &str, note_id: &str) -> Option<Note> {
        let source = *self.edition_ids.get(source)? as u16;
        let note = *self.note_ids.get(note_id)?;

        let n = self.notes_keys.len() / NOTE_KEY_BYTES;
        let key_at = |i: usize| -> Option<(u16, u32, u64, u32)> {
            let base = i * NOTE_KEY_BYTES;
            let rec = self.notes_keys.get(base..base + NOTE_KEY_BYTES)?;
            Some((
                u16::from_le_bytes(rec[0..2].try_into().ok()?),
                u32::from_le_bytes(rec[4..8].try_into().ok()?),
                u64::from_le_bytes(rec[8..16].try_into().ok()?),
                u32::from_le_bytes(rec[16..20].try_into().ok()?),
            ))
        };
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (s, i, ..) = key_at(mid)?;
            if (s, i) < (source, note) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let (s, i, offset, len) = key_at(lo)?;
        if (s, i) != (source, note) {
            return None;
        }

        let rec = self
            .notes_blob
            .get(offset as usize..offset as usize + len as usize)?;
        let type_len = u32::from_le_bytes(rec[0..4].try_into().ok()?) as usize;
        let html_len = u32::from_le_bytes(rec[4..8].try_into().ok()?) as usize;
        let body = rec.get(12..)?;
        Some(Note {
            note_type: String::from_utf8_lossy(body.get(..type_len)?).into_owned(),
            content_html: String::from_utf8_lossy(body.get(type_len..type_len + html_len)?)
                .into_owned(),
        })
    }

    /// Artifact token number of an edition-local token id.
    pub fn token_number(&self, edition: &str, token_id: u64) -> Option<u32> {
        let edition = *self.edition_ids.get(edition)? as u16;
        let token_id32 = u32::try_from(token_id).ok()?;
        self.find_token(edition, token_id32)
    }

    fn find_token(&self, edition: u16, token_id32: u32) -> Option<u32> {
        let n = self.tok_keys.len() / TOK_KEY_BYTES;
        let key_at = |i: usize| -> Option<(u16, u32, u32)> {
            let base = i * TOK_KEY_BYTES;
            let rec = self.tok_keys.get(base..base + TOK_KEY_BYTES)?;
            Some((
                u16::from_le_bytes(rec[0..2].try_into().ok()?),
                u32::from_le_bytes(rec[4..8].try_into().ok()?),
                u32::from_le_bytes(rec[8..12].try_into().ok()?),
            ))
        };
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (e, t, _) = key_at(mid)?;
            if (e, t) < (edition, token_id32) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let (e, t, token) = key_at(lo)?;
        if (e, t) != (edition, token_id32) {
            return None;
        }
        Some(token)
    }

    /// Morphology for one edition-local token id.
    pub fn token(&self, edition: &str, token_id: u64) -> Option<TokenDetail> {
        let token = self.token_number(edition, token_id)?;
        self.token_detail(token, token_id)
    }

    /// Morphology for one token number; surface-only tokens have no features.
    pub fn token_detail(&self, token: u32, token_id: u64) -> Option<TokenDetail> {
        let width = self.feature_names.len();
        let features = match self.feature_row(token) {
            None => Vec::new(),
            Some(row_index) => {
                let base = row_index * width * 2;
                let row = self.tok_feat.get(base..base + width * 2)?;
                (0..width)
                    .filter_map(|fi| {
                        let vid =
                            u16::from_le_bytes(row[fi * 2..fi * 2 + 2].try_into().ok()?) as usize;
                        // 0 is the interner's empty slot, i.e. the column was NULL.
                        if vid == 0 {
                            return None;
                        }
                        let value = self.feature_values.get(fi)?.get(vid)?;
                        Some((self.feature_names.get(fi)?.clone(), value.clone()))
                    })
                    .collect()
            }
        };

        Some(TokenDetail {
            token_id,
            surface: self.token_surface(token).unwrap_or_default().to_string(),
            features,
        })
    }
}
