use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use utoipa::ToSchema;

use crate::error::AppError;
use crate::validation::validate_editions;

/// A word a term's word must, or must not, be aligned to: the features the
/// partner carries (several hold of one partner, as within a term) and the
/// editions it may come from (any edition with alignment data when empty).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartnerSpec {
    pub editions: Vec<String>,
    pub features: BTreeMap<String, String>,
}

impl PartnerSpec {
    fn is_empty(&self) -> bool {
        self.editions.is_empty() && self.features.is_empty()
    }
}

/// A single search term with feature constraints
#[derive(Debug, Clone)]
pub struct SearchTerm {
    pub id: String,
    pub inverted: bool,
    pub features: HashMap<String, String>,
    /// `t.N.aligned.*`: the word must be aligned to a word like this.
    pub aligned: Option<PartnerSpec>,
    /// `t.N.unaligned.*`: the word must not be aligned to any word like this.
    pub unaligned: Option<PartnerSpec>,
}

/// The scope/granularity for search grouping
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SearchScope {
    Phrase,
    Clause,
    Sentence,
    Verse,
    #[default]
    Parallel,
}

/// Parse search terms from query parameters.
///
/// `t.0.features.part_of_speech=noun` and `t.0.inverted=true` describe the
/// word; `t.0.aligned.lexeme_normalized=ακουω` and `t.0.aligned.edition=
/// bible.rahlfs_lxx` describe a word it must be aligned to, `t.0.unaligned.*`
/// one it must not be. `t.0.id` names the term.
pub fn parse_search_terms(params: &HashMap<String, String>) -> Result<Vec<SearchTerm>, AppError> {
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
            aligned: None,
            unaligned: None,
        });

        match parts[2] {
            "id" => term.id = value.clone(),
            "inverted" => term.inverted = value == "true",
            "features" if parts.len() == 4 => {
                term.features.insert(parts[3].to_string(), value.clone());
            }
            side @ ("aligned" | "unaligned") if parts.len() == 4 => {
                let spec = if side == "aligned" {
                    term.aligned.get_or_insert_with(PartnerSpec::default)
                } else {
                    term.unaligned.get_or_insert_with(PartnerSpec::default)
                };
                if parts[3] == "edition" {
                    if value.trim().is_empty() {
                        return Err(AppError::BadRequest(format!(
                            "{key} names no edition"
                        )));
                    }
                    spec.editions = validate_editions(value)?;
                } else {
                    spec.features.insert(parts[3].to_string(), value.clone());
                }
            }
            _ => {}
        }
    }

    for (index, term) in &terms {
        for (side, spec) in [("aligned", &term.aligned), ("unaligned", &term.unaligned)] {
            if spec.as_ref().is_some_and(PartnerSpec::is_empty) {
                return Err(AppError::BadRequest(format!(
                    "t.{index}.{side} needs a partner edition or feature"
                )));
            }
        }
    }

    // Sort by index and return
    let mut result: Vec<_> = terms.into_iter().collect();
    result.sort_by_key(|(i, _)| *i);
    Ok(result.into_iter().map(|(_, t)| t).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_single_term() {
        let mut params = HashMap::new();
        params.insert("t.0.features.part_of_speech".into(), "noun".into());
        params.insert("t.0.features.case".into(), "nom".into());

        let terms = parse_search_terms(&params).unwrap();
        assert_eq!(terms.len(), 1);
        assert_eq!(
            terms[0].features.get("part_of_speech"),
            Some(&"noun".into())
        );
        assert_eq!(terms[0].features.get("case"), Some(&"nom".into()));
        assert!(!terms[0].inverted);
        assert!(terms[0].aligned.is_none() && terms[0].unaligned.is_none());
    }

    #[test]
    fn test_parse_multiple_terms() {
        let mut params = HashMap::new();
        params.insert("t.0.features.part_of_speech".into(), "noun".into());
        params.insert("t.1.features.part_of_speech".into(), "verb".into());
        params.insert("t.1.features.tense".into(), "aor".into());

        let terms = parse_search_terms(&params).unwrap();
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

        let terms = parse_search_terms(&params).unwrap();
        assert_eq!(terms.len(), 1);
        assert!(terms[0].inverted);
    }

    #[test]
    fn test_parse_alignment_predicates() {
        let mut params = HashMap::new();
        params.insert("t.0.features.lexeme_normalized".into(), "שׁמע".into());
        params.insert("t.0.aligned.lexeme_normalized".into(), "ακουω".into());
        params.insert("t.0.aligned.edition".into(), "bible.rahlfs_lxx, bible.sblgnt".into());
        params.insert("t.0.unaligned.edition".into(), "bible.bsb".into());

        let terms = parse_search_terms(&params).unwrap();
        assert_eq!(terms.len(), 1);
        let aligned = terms[0].aligned.as_ref().unwrap();
        assert_eq!(aligned.editions, vec!["bible.rahlfs_lxx", "bible.sblgnt"]);
        assert_eq!(aligned.features.get("lexeme_normalized"), Some(&"ακουω".into()));
        let unaligned = terms[0].unaligned.as_ref().unwrap();
        assert_eq!(unaligned.editions, vec!["bible.bsb"]);
        assert!(unaligned.features.is_empty());
    }

    #[test]
    fn an_empty_partner_is_refused() {
        let mut params = HashMap::new();
        params.insert("t.0.features.lexeme".into(), "λόγος".into());
        params.insert("t.0.aligned.edition".into(), " ".into());
        assert!(parse_search_terms(&params).is_err());
    }
}
