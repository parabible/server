//! Rendered content, mapped.
//!
//! Replaces the `text_units` query in `/v1/text`: a `WHERE edition IN (...) AND
//! slug IN (...)` over 509k rows, whose result the server then regrouped by
//! (edition, slug) anyway. Here that grouping is the storage — one binary search
//! per (edition, slug) and one contiguous read.
//!
//! Layout is written by `data3/compile/src/hydrate.rs`; this only has to agree.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use memmap2::Mmap;
use parabible_search_index::dictionary::Dictionary;

use crate::error::AppError;

/// edition u16 | count u16 | slug u32 | offset u64 | len u32 | pad u32
const KEY_BYTES: usize = 24;
/// kind u8 | offset i8 | pad u16 | html_len u32 | json_len u32
const UNIT_HEADER: usize = 12;

#[derive(Debug, Clone)]
pub struct ContentUnit<'a> {
    pub kind: &'static str,
    pub offset: i8,
    pub content_html: Option<&'a str>,
    pub content_json: Option<&'a str>,
}

pub struct HydrateIndex {
    keys: Mmap,
    blob: Mmap,
    /// Same `editions.txt` / `slugs.txt` every stage shares, so these ids agree
    /// with the search and range artifacts.
    edition_ids: HashMap<String, u16>,
    slugs: Dictionary,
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

/// Line N is id N; line 0 is the interner's reserved empty slot.
fn read_index(dir: &Path, name: &str) -> Result<HashMap<String, u32>, AppError> {
    let path = dir.join(name);
    let file = File::open(&path).map_err(|err| {
        AppError::Internal(format!("artifact {} unreadable: {err}", path.display()))
    })?;
    let mut map = HashMap::new();
    for (id, line) in BufReader::new(file).lines().enumerate() {
        let line =
            line.map_err(|err| AppError::Internal(format!("reading {}: {err}", path.display())))?;
        if !line.is_empty() {
            map.insert(line, id as u32);
        }
    }
    Ok(map)
}

fn kind_name(id: u8) -> &'static str {
    match id {
        0 => "verse",
        1 => "heading",
        2 => "superscription",
        _ => "verse",
    }
}

impl HydrateIndex {
    pub fn open(dir: &Path) -> Result<Self, AppError> {
        let index = Self {
            keys: mmap(dir, "units.idx")?,
            blob: mmap(dir, "units.bin")?,
            edition_ids: read_index(dir, "editions.txt")?
                .into_iter()
                .map(|(k, v)| (k, v as u16))
                .collect(),
            slugs: super::dictionary(dir, "slugs.txt", super::named)?,
        };
        if !index.keys.len().is_multiple_of(KEY_BYTES) {
            return Err(AppError::Internal(
                "units.idx is not a whole number of records".into(),
            ));
        }
        Ok(index)
    }

    pub fn key_count(&self) -> usize {
        self.keys.len() / KEY_BYTES
    }

    fn key_at(&self, i: usize) -> Option<(u16, u32, u64, u32, u16)> {
        let base = i * KEY_BYTES;
        let rec = self.keys.get(base..base + KEY_BYTES)?;
        Some((
            u16::from_le_bytes(rec[0..2].try_into().ok()?),
            u32::from_le_bytes(rec[4..8].try_into().ok()?),
            u64::from_le_bytes(rec[8..16].try_into().ok()?),
            u32::from_le_bytes(rec[16..20].try_into().ok()?),
            u16::from_le_bytes(rec[2..4].try_into().ok()?),
        ))
    }

    pub fn has(&self, edition: &str) -> bool {
        self.edition_ids.contains_key(edition)
    }

    /// Units for one (edition, slug) by name, already in `offset` order.
    pub fn units_for(&self, edition: &str, slug: &str) -> Vec<ContentUnit<'_>> {
        let (Some(edition), Some(slug)) =
            (self.edition_ids.get(edition).copied(), self.slugs.id(slug))
        else {
            return Vec::new();
        };
        self.units(edition, slug)
    }

    /// Units for one (edition, slug), already in `offset` order.
    pub fn units(&self, edition: u16, slug: u32) -> Vec<ContentUnit<'_>> {
        let n = self.key_count();
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let Some((e, s, ..)) = self.key_at(mid) else {
                return Vec::new();
            };
            if (e, s) < (edition, slug) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let Some((e, s, offset, len, count)) = self.key_at(lo) else {
            return Vec::new();
        };
        if (e, s) != (edition, slug) {
            return Vec::new();
        }

        let Some(mut rest) = self
            .blob
            .get(offset as usize..offset as usize + len as usize)
        else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(count as usize);
        for _ in 0..count {
            if rest.len() < UNIT_HEADER {
                break;
            }
            let kind = rest[0];
            let unit_offset = rest[1] as i8;
            let html_len = u32::from_le_bytes(rest[4..8].try_into().unwrap_or_default()) as usize;
            let json_len = u32::from_le_bytes(rest[8..12].try_into().unwrap_or_default()) as usize;
            let body = &rest[UNIT_HEADER..];
            if body.len() < html_len + json_len {
                break;
            }
            // Content was written from Rust `String`s, so it is valid UTF-8; a
            // corrupt artifact yields an empty field rather than a panic.
            let html = std::str::from_utf8(&body[..html_len]).ok();
            let json = std::str::from_utf8(&body[html_len..html_len + json_len]).ok();
            out.push(ContentUnit {
                kind: kind_name(kind),
                offset: unit_offset,
                content_html: html.filter(|s| !s.is_empty()),
                content_json: json.filter(|s| !s.is_empty()),
            });
            rest = &body[html_len + json_len..];
        }
        out
    }
}
