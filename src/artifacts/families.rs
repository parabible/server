//! Word families: derivation edges between identity keys, from `families.tsv`.
//!
//! One line per edge, `language \t key \t base_key \t relation \t source`,
//! written by `data3/compile/src/families.rs`. Small enough to hold as maps;
//! an absent file means the artifacts predate families and is not an error.

use std::collections::HashMap;
use std::path::Path;

use crate::error::AppError;

#[derive(Debug, Clone)]
pub struct Edge {
    /// The other end: a base for `derives_from`, a derived word for `derived_by`.
    pub key: String,
    pub relation: String,
    pub source: String,
}

#[derive(Default)]
pub struct FamiliesIndex {
    derives_from: HashMap<String, Vec<Edge>>,
    derived_by: HashMap<String, Vec<Edge>>,
    edges: usize,
}

impl FamiliesIndex {
    pub fn open(dir: &Path) -> Result<Self, AppError> {
        let path = dir.join("families.tsv");
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => {
                return Err(AppError::Internal(format!(
                    "artifact {} unreadable: {err}",
                    path.display()
                )))
            }
        };
        let mut index = Self::default();
        for line in text.lines() {
            let mut parts = line.split('\t');
            let (Some(_language), Some(key), Some(base), Some(relation), Some(source)) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            ) else {
                continue;
            };
            index.derives_from.entry(key.to_string()).or_default().push(Edge {
                key: base.to_string(),
                relation: relation.to_string(),
                source: source.to_string(),
            });
            index.derived_by.entry(base.to_string()).or_default().push(Edge {
                key: key.to_string(),
                relation: relation.to_string(),
                source: source.to_string(),
            });
            index.edges += 1;
        }
        Ok(index)
    }

    pub fn edges(&self) -> usize {
        self.edges
    }

    /// What this word is derived from.
    pub fn bases(&self, key: &str) -> &[Edge] {
        self.derives_from.get(key).map(Vec::as_slice).unwrap_or(&[])
    }

    /// What is derived from this word.
    pub fn derivatives(&self, key: &str) -> &[Edge] {
        self.derived_by.get(key).map(Vec::as_slice).unwrap_or(&[])
    }
}
