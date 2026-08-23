//! Token detail, footnotes and metadata, mapped.
//!
//! Between them these are the last things `/v1/editions/{slug}/tokens/{id}`,
//! `/v1/editions/{slug}/notes/{id}`, `/v1/editions` and `/v1/corpora` needed a
//! database for.
//!
//! Token features reuse the dictionaries the search postings are built from, so
//! a token is a fixed-width row of value ids -- no per-row JSON decoding of
//! thirty columns to find the handful that are set.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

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
    surfaces: Vec<String>,
    /// Feature names in id order, with the per-feature value dictionaries.
    feature_names: Vec<String>,
    feature_values: Vec<Vec<String>>,
}

impl DocsIndex {
    pub fn open(dir: &Path) -> Result<Self, AppError> {
        let meta = serde_json::from_str(&std::fs::read_to_string(dir.join("meta.json")).map_err(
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

        Ok(Self {
            meta,
            notes_keys: mmap(dir, "notes.idx")?,
            notes_blob: mmap(dir, "notes.bin")?,
            note_ids: index_of(&read_lines(dir, "noteids.txt")?),
            edition_ids: index_of(&read_lines(dir, "editions.txt")?),
            tok_keys: mmap(dir, "tokidx.bin")?,
            tok_feat: mmap(dir, "tokfeat.u16")?,
            tok2surf: mmap(dir, "tok2surf.u32")?,
            surfaces: read_lines(dir, "surfaces.txt")?,
            feature_names,
            feature_values,
        })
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

    /// Morphology for one edition-local token id.
    pub fn token(&self, edition: &str, token_id: u64) -> Option<TokenDetail> {
        let edition = *self.edition_ids.get(edition)? as u16;
        let token_id32 = u32::try_from(token_id).ok()?;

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

        let width = self.feature_names.len();
        let base = token as usize * width * 2;
        let row = self.tok_feat.get(base..base + width * 2)?;
        let features = (0..width)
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
            .collect();

        let surf_base = token as usize * 4;
        let surface_id =
            u32::from_le_bytes(self.tok2surf.get(surf_base..surf_base + 4)?.try_into().ok()?);
        Some(TokenDetail {
            token_id,
            surface: self.surfaces.get(surface_id as usize).cloned().unwrap_or_default(),
            features,
        })
    }
}
