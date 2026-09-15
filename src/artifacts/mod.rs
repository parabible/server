//! Read-only, mmap-backed serving artifacts produced by `data3/compile`.
//!
//! Loaded once at startup when `ARTIFACT_DIR` is set. Nothing here allocates per
//! request: lookups are hash probes into small tables plus slices of mmap'd
//! arrays, so reference resolution costs microseconds rather than round trips.

pub mod docs;
pub mod families;
pub mod hydrate;
pub mod lexicon;
pub mod range;

pub use docs::DocsIndex;
pub use families::FamiliesIndex;
pub use hydrate::HydrateIndex;
pub use lexicon::LexiconIndex;
pub use range::RangeIndex;

use std::path::Path;

use std::collections::HashMap;

use crate::error::AppError;

/// Everything the server mmaps. Search artifacts are opened separately by
/// SearchService; lexicon, token and note artifacts land in a later phase.
pub struct Artifacts {
    pub range: RangeIndex,
    pub hydrate: HydrateIndex,
    pub docs: DocsIndex,
    pub lexicon: LexiconIndex,
    pub families: FamiliesIndex,
    pub schema_version: u32,
    /// edition slug -> the reading order its builder declared
    /// (`textual_editions.order_tradition`, carried in meta.json).
    order_traditions: HashMap<String, String>,
    /// tradition -> its reference edition (fixtures/traditions.json): the complete
    /// edition whose labels define what a passage is in that reading order.
    reference_editions: HashMap<String, String>,
}

/// `tradition -> reference_edition` from meta.json's `traditions`. Absent rows are
/// tolerated (an older artifact set), the server then falls back to the base
/// edition's own extent.
pub fn reference_editions_from_meta(meta: &serde_json::Value) -> HashMap<String, String> {
    meta.get("traditions")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some((
                        row.get("slug")?.as_str()?.to_string(),
                        row.get("reference_edition")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `edition_slug -> order_tradition` from meta.json's `textual_editions`. Every
/// edition must declare one; the ingest enforces it, so a row without one means
/// the artifacts predate the column and the server should not guess.
pub fn order_traditions_from_meta(meta: &serde_json::Value) -> Result<HashMap<String, String>, AppError> {
    let rows = meta
        .get("textual_editions")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::Internal("meta.json has no textual_editions".into()))?;
    let mut traditions = HashMap::new();
    for row in rows {
        let slug = row
            .get("edition_slug")
            .and_then(|v| v.as_str())
            .ok_or_else(|| AppError::Internal("meta.json edition without edition_slug".into()))?;
        let tradition = row
            .get("order_tradition")
            .and_then(|v| v.as_str())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                AppError::Internal(format!(
                    "edition {slug} declares no order_tradition in meta.json; rebuild the artifacts"
                ))
            })?;
        traditions.insert(slug.to_string(), tradition.to_string());
    }
    Ok(traditions)
}

/// Layout version the server understands. `pb3-compile` stamps the artifacts with
/// its own; a mismatch means the reader would misinterpret the bytes, so refuse to
/// start rather than serve nonsense.
pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;

impl Artifacts {
    pub fn open(dir: &Path) -> Result<Self, AppError> {
        let manifest_path = dir.join("MANIFEST.json");
        let manifest = std::fs::read_to_string(&manifest_path).map_err(|err| {
            AppError::Internal(format!(
                "artifact manifest unreadable at {}: {err}",
                manifest_path.display()
            ))
        })?;
        let manifest: serde_json::Value = serde_json::from_str(&manifest)
            .map_err(|err| AppError::Internal(format!("artifact manifest is not JSON: {err}")))?;
        let schema_version = manifest
            .get("schema_version")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        if schema_version != SUPPORTED_SCHEMA_VERSION {
            return Err(AppError::Internal(format!(
                "artifact schema_version {schema_version} is not supported by this server \
                 (expected {SUPPORTED_SCHEMA_VERSION}); rebuild the artifacts or the server"
            )));
        }

        let docs = DocsIndex::open(dir)?;
        let order_traditions = order_traditions_from_meta(&docs.meta)?;
        let reference_editions = reference_editions_from_meta(&docs.meta);
        Ok(Self {
            range: RangeIndex::open(dir)?,
            hydrate: HydrateIndex::open(dir)?,
            docs,
            lexicon: LexiconIndex::open(dir)?,
            families: FamiliesIndex::open(dir)?,
            schema_version,
            order_traditions,
            reference_editions,
        })
    }

    /// The edition whose labels define a passage in `tradition`, if declared.
    pub fn reference_edition(&self, tradition: &str) -> Option<&str> {
        self.reference_editions.get(tradition).map(String::as_str)
    }

    /// The reading order an edition follows, as its builder declared it.
    pub fn order_tradition(&self, edition: &str) -> Option<&str> {
        self.order_traditions.get(edition).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traditions_come_from_the_declared_column() {
        let meta = serde_json::json!({"textual_editions": [
            {"edition_slug": "bible.jps", "order_tradition": "bhs"},
            {"edition_slug": "bible.brenton", "order_tradition": "lxx"},
            {"edition_slug": "bible.net", "order_tradition": "default"},
        ]});
        let traditions = order_traditions_from_meta(&meta).unwrap();
        assert_eq!(traditions["bible.jps"], "bhs");
        assert_eq!(traditions["bible.brenton"], "lxx");
        assert_eq!(traditions["bible.net"], "default");
    }

    #[test]
    fn reference_editions_come_from_the_traditions_table() {
        let meta = serde_json::json!({"traditions": [
            {"slug": "bhs", "label": "Hebrew canon order", "reference_edition": "bible.bhsa"},
        ]});
        let refs = reference_editions_from_meta(&meta);
        assert_eq!(refs["bhs"], "bible.bhsa");
        assert!(reference_editions_from_meta(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn an_undeclared_edition_is_refused() {
        let meta = serde_json::json!({"textual_editions": [{"edition_slug": "bible.old"}]});
        assert!(order_traditions_from_meta(&meta).is_err());
    }
}
