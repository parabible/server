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

        Ok(Self {
            range: RangeIndex::open(dir)?,
            hydrate: HydrateIndex::open(dir)?,
            docs: DocsIndex::open(dir)?,
            lexicon: LexiconIndex::open(dir)?,
            families: FamiliesIndex::open(dir)?,
            schema_version,
        })
    }
}
