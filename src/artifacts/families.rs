//! Word families: derivation edges between identity keys, from `families.tsv`,
//! dictionary relations (synonyms, antonyms) from `relations.tsv`, and the
//! keys the pipeline merged spellings into, from `aliases.tsv`.
//!
//! One line per edge: `language \t key \t base_key \t relation \t source` for
//! families, `language \t key \t other_key \t relation \t domain \t source`
//! for relations, `language \t alias \t key` for aliases, all written by
//! `data3/compile/src/families.rs`. Small
//! enough to hold as maps; an absent file means the artifacts predate it and
//! is not an error.

use crate::collections::HashMap;
use std::path::Path;

use crate::error::AppError;

#[derive(Debug, Clone)]
pub struct Edge {
    /// The other end: a base for `derives_from`, a derived word for `derived_by`.
    pub key: String,
    pub relation: String,
    pub source: String,
}

/// A word a dictionary lists against one sense of another: SDBH's synonyms
/// and antonyms, each tied to the semantic domain of the sense that lists it.
#[derive(Debug, Clone)]
pub struct Relation {
    /// The listed word's identity key.
    pub key: String,
    /// `synonym` or `antonym`.
    pub relation: String,
    /// Semantic domain of the listing sense, as stamped on tokens (`sdbh_domain`).
    pub domain: String,
}

#[derive(Default)]
pub struct FamiliesIndex {
    derives_from: HashMap<String, Vec<Edge>>,
    derived_by: HashMap<String, Vec<Edge>>,
    related: HashMap<String, Vec<Relation>>,
    /// A spelling's own key -> the key it was merged into (ευαγγελιζομαι ->
    /// ευαγγελιζω), so a citation form no token carries still names its word.
    aliases: HashMap<String, String>,
    edges: usize,
}

/// The file's text, or None when it does not exist.
fn read_optional(path: &Path) -> Result<Option<String>, AppError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(AppError::Internal(format!(
            "artifact {} unreadable: {err}",
            path.display()
        ))),
    }
}

impl FamiliesIndex {
    pub fn open(dir: &Path) -> Result<Self, AppError> {
        let mut index = Self::default();
        if let Some(text) = read_optional(&dir.join("aliases.tsv"))? {
            for line in text.lines() {
                let mut parts = line.split('\t');
                // language, alias, key
                if let (Some(_language), Some(alias), Some(key)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    index.aliases.insert(alias.to_string(), key.to_string());
                }
            }
        }
        if let Some(text) = read_optional(&dir.join("relations.tsv"))? {
            for line in text.lines() {
                let mut parts = line.split('\t');
                // language, key, other_key, relation, domain, source
                let (Some(_language), Some(key), Some(other), Some(relation), Some(domain)) = (
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                ) else {
                    continue;
                };
                index
                    .related
                    .entry(key.to_string())
                    .or_default()
                    .push(Relation {
                        key: other.to_string(),
                        relation: relation.to_string(),
                        domain: domain.to_string(),
                    });
            }
        }
        let Some(text) = read_optional(&dir.join("families.tsv"))? else {
            return Ok(index);
        };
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
            index
                .derives_from
                .entry(key.to_string())
                .or_default()
                .push(Edge {
                    key: base.to_string(),
                    relation: relation.to_string(),
                    source: source.to_string(),
                });
            index
                .derived_by
                .entry(base.to_string())
                .or_default()
                .push(Edge {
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

    /// The key a spelling's own key was merged into, if it was.
    pub fn alias(&self, key: &str) -> Option<&str> {
        self.aliases.get(key).map(String::as_str)
    }

    /// Words a dictionary lists as synonyms or antonyms of this word's senses.
    pub fn relations(&self, key: &str) -> &[Relation] {
        self.related.get(key).map(Vec::as_slice).unwrap_or(&[])
    }
}
