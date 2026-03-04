use serde::Deserialize;
use std::collections::HashMap;
use utoipa::ToSchema;

/// A single search term with feature constraints
#[derive(Debug, Clone)]
pub struct SearchTerm {
    pub id: String,
    pub inverted: bool,
    pub features: HashMap<String, String>,
}

/// The scope/granularity for search grouping
#[derive(Debug, Clone, Copy, Deserialize, Default, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SearchScope {
    Clause,
    Sentence,
    Verse,
    #[default]
    Parallel,
}

impl SearchScope {
    /// Get the ClickHouse column name for this scope
    pub fn to_column(self) -> &'static str {
        match self {
            SearchScope::Clause => "clause_node_id",
            SearchScope::Sentence => "sentence_node_id",
            SearchScope::Verse => "toString(ref_path)",
            SearchScope::Parallel => "master_ref_node_id",
        }
    }

    /// Get the column used for grouping (may differ from display column)
    pub fn to_group_column(self) -> &'static str {
        match self {
            SearchScope::Clause => "clause_node_id",
            SearchScope::Sentence => "sentence_node_id",
            SearchScope::Verse => "ref_path",
            SearchScope::Parallel => "master_ref_node_id",
        }
    }

    /// Get the HAVING clause condition to filter out null/empty groups
    /// For array columns (Verse), we check length > 0
    /// For numeric columns, we check != 0
    pub fn to_group_filter(self) -> &'static str {
        match self {
            SearchScope::Clause => "clause_node_id != 0",
            SearchScope::Sentence => "sentence_node_id != 0",
            SearchScope::Verse => "length(ref_path) > 0",
            SearchScope::Parallel => "master_ref_node_id != 0",
        }
    }
}

/// Parse search terms from query parameters
/// Format: t.0.id=t1&t.0.features.part_of_speech=noun&t.0.inverted=false
pub fn parse_search_terms(params: &HashMap<String, String>) -> Vec<SearchTerm> {
    let mut terms: HashMap<usize, SearchTerm> = HashMap::new();

    for (key, value) in params {
        if !key.starts_with("t.") {
            continue;
        }

        let parts: Vec<&str> = key.splitn(4, '.').collect();
        if parts.len() < 3 {
            continue;
        }

        let index: usize = match parts[1].parse() {
            Ok(i) => i,
            Err(_) => continue,
        };

        let term = terms.entry(index).or_insert_with(|| SearchTerm {
            id: format!("t{}", index),
            inverted: false,
            features: HashMap::new(),
        });

        match parts[2] {
            "id" => term.id = value.clone(),
            "inverted" => term.inverted = value == "true",
            "features" if parts.len() == 4 => {
                term.features.insert(parts[3].to_string(), value.clone());
            }
            _ => {}
        }
    }

    // Sort by index and return
    let mut result: Vec<_> = terms.into_iter().collect();
    result.sort_by_key(|(i, _)| *i);
    result.into_iter().map(|(_, t)| t).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_single_term() {
        let mut params = HashMap::new();
        params.insert("t.0.features.part_of_speech".into(), "noun".into());
        params.insert("t.0.features.case".into(), "nom".into());

        let terms = parse_search_terms(&params);
        assert_eq!(terms.len(), 1);
        assert_eq!(
            terms[0].features.get("part_of_speech"),
            Some(&"noun".into())
        );
        assert_eq!(terms[0].features.get("case"), Some(&"nom".into()));
        assert!(!terms[0].inverted);
    }

    #[test]
    fn test_parse_multiple_terms() {
        let mut params = HashMap::new();
        params.insert("t.0.features.part_of_speech".into(), "noun".into());
        params.insert("t.1.features.part_of_speech".into(), "verb".into());
        params.insert("t.1.features.tense".into(), "aor".into());

        let terms = parse_search_terms(&params);
        assert_eq!(terms.len(), 2);
        assert_eq!(
            terms[0].features.get("part_of_speech"),
            Some(&"noun".into())
        );
        assert_eq!(
            terms[1].features.get("part_of_speech"),
            Some(&"verb".into())
        );
        assert_eq!(terms[1].features.get("tense"), Some(&"aor".into()));
    }

    #[test]
    fn test_parse_inverted_term() {
        let mut params = HashMap::new();
        params.insert("t.0.features.part_of_speech".into(), "verb".into());
        params.insert("t.0.inverted".into(), "true".into());

        let terms = parse_search_terms(&params);
        assert_eq!(terms.len(), 1);
        assert!(terms[0].inverted);
    }
}
