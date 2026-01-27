use crate::models::reference::ParsedReference;
use crate::models::search::{SearchScope, SearchTerm};
use crate::validation::escape_sql_string;

/// Build a search query for multi-term morphological search
/// Searches across all tokens in the database; use reference filter to limit scope
pub struct SearchQueryBuilder {
    pub scope: SearchScope,
    pub terms: Vec<SearchTerm>,
    pub reference: Option<ParsedReference>,
    pub page_size: u32,
    pub page: u32,
}

impl SearchQueryBuilder {
    pub fn new(scope: SearchScope, terms: Vec<SearchTerm>) -> Self {
        Self {
            scope,
            terms,
            reference: None,
            page_size: 10,
            page: 0,
        }
    }

    pub fn with_reference(mut self, reference: Option<ParsedReference>) -> Self {
        self.reference = reference;
        self
    }

    pub fn with_pagination(mut self, page: u32, page_size: u32) -> Self {
        self.page = page;
        self.page_size = page_size;
        self
    }

    pub fn build(&self) -> String {
        let scope_col = self.scope.to_column();
        let group_col = self.scope.to_group_column();

        // Build SELECT clause with groupArray for each term
        let mut selects = vec![
            format!("{} AS scope_id", scope_col),
            "min(master_ref_node_id) AS sort_key".into(),
            "groupArray(token_id) AS all_tokens".into(),
        ];

        let mut having_clauses = vec![
            // Ensure the scope column is valid (not null/zero) - use != 0 to include negative hashes
            format!("{} != 0", group_col),
        ];
        let mut positive_term_aliases = vec![];

        for (i, term) in self.terms.iter().enumerate() {
            let alias = format!("t{}", i);
            let filter = self.build_term_filter(term);

            selects.push(format!(
                "groupArray(token_id) FILTER (WHERE {}) AS {}",
                filter, alias
            ));

            if term.inverted {
                // Inverted: we want NO matches for this term
                having_clauses.push(format!("length({}) = 0", alias));
            } else {
                // Positive: we want at least one match
                having_clauses.push(format!("length({}) >= 1", alias));
                positive_term_aliases.push(alias);
            }
        }

        // WHERE clause - search across all tokens, filter by reference if specified
        let mut where_clauses = vec![];

        if let Some(ref parsed_ref) = self.reference {
            where_clauses.push(parsed_ref.to_ref_path_condition("ref_path"));
        }

        let where_clause_str = if where_clauses.is_empty() {
            "1=1".to_string()
        } else {
            where_clauses.join(" AND ")
        };

        // Add set_cover_possible check if we have multiple positive terms
        // This ensures distinct tokens satisfy each term
        if positive_term_aliases.len() > 1 {
            having_clauses.push(format!(
                "set_cover_possible([{}]) = 1",
                positive_term_aliases.join(", ")
            ));
        }

        // Build complete query using CTE pattern to avoid window function issues
        // Use ifNull to ensure total_count is non-nullable (scalar subqueries return Nullable)
        format!(
            r#"WITH base AS (
    SELECT {selects}
    FROM tokens
    WHERE {where_clause}
    GROUP BY {group_col}
    HAVING {having}
)
SELECT *, ifNull((SELECT count(*) FROM base), 0) AS total_count
FROM base
ORDER BY sort_key ASC
LIMIT {limit} OFFSET {offset}"#,
            selects = selects.join(", "),
            where_clause = where_clause_str,
            group_col = group_col,
            having = having_clauses.join(" AND "),
            limit = self.page_size,
            offset = self.page * self.page_size,
        )
    }

    /// Build a simplified query that returns fixed columns compatible with Row derive
    /// This version doesn't include per-term token arrays (t0, t1, etc.)
    /// Uses a CTE pattern to avoid window function serialization issues with clickhouse-rs
    pub fn build_basic(&self) -> String {
        let scope_col = self.scope.to_column();
        let group_col = self.scope.to_group_column();

        let mut having_clauses = vec![
            // Use != 0 to include negative hash values (e.g., master_ref_node_id can be negative Int64)
            format!("{} != 0", group_col),
        ];
        let mut positive_term_aliases = vec![];

        // Build term filters for HAVING clause
        for (i, term) in self.terms.iter().enumerate() {
            let alias = format!("t{}", i);
            let filter = self.build_term_filter(term);

            // We still need to check term conditions in HAVING
            if term.inverted {
                having_clauses.push(format!(
                    "countIf({}) = 0",
                    filter
                ));
            } else {
                having_clauses.push(format!(
                    "countIf({}) >= 1",
                    filter
                ));
                positive_term_aliases.push((alias, filter));
            }
        }

        // WHERE clause - search across all tokens, not just a single edition
        let mut where_clauses = vec![];

        if let Some(ref parsed_ref) = self.reference {
            where_clauses.push(parsed_ref.to_ref_path_condition("ref_path"));
        }

        let where_clause = if where_clauses.is_empty() {
            "1=1".to_string()
        } else {
            where_clauses.join(" AND ")
        };

        // For multiple positive terms, we need to ensure distinct tokens
        // The individual countIf checks above ensure each term has at least one match
        // For full set_cover_possible logic, you'd need the UDF installed in ClickHouse
        // This is a simplification that may return false positives when the same token
        // matches multiple terms
        let _ = &positive_term_aliases; // Acknowledge we're not using the full set_cover check

        // Use CTE pattern instead of window function to avoid clickhouse crate deserialization issues
        // Use ifNull to ensure total_count is non-nullable (scalar subqueries return Nullable)
        format!(
            r#"WITH base AS (
    SELECT
        toString({scope_col}) AS scope_id,
        any(ref_path) AS ref_path,
        groupArray(token_id) AS all_tokens
    FROM tokens
    WHERE {where_clause}
    GROUP BY {group_col}
    HAVING {having}
)
SELECT scope_id, ref_path, all_tokens, ifNull((SELECT count(*) FROM base), 0) AS total_count
FROM base
ORDER BY ref_path ASC
LIMIT {limit} OFFSET {offset}"#,
            scope_col = scope_col,
            where_clause = where_clause,
            group_col = group_col,
            having = having_clauses.join(" AND "),
            limit = self.page_size,
            offset = self.page * self.page_size,
        )
    }

    fn build_term_filter(&self, term: &SearchTerm) -> String {
        if term.features.is_empty() {
            return "1=1".into();
        }

        term.features
            .iter()
            .map(|(field, value)| {
                // Handle special column names (e.g., "case" -> "case_" in ClickHouse)
                let col = match field.as_str() {
                    "case" => "case_",
                    other => other,
                };
                format!("`{}` = '{}'", col, escape_sql_string(value))
            })
            .collect::<Vec<_>>()
            .join(" AND ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn test_single_term_query() {
        let mut features = HashMap::new();
        features.insert("part_of_speech".into(), "noun".into());

        let terms = vec![SearchTerm {
            id: "t0".into(),
            inverted: false,
            features,
        }];

        let builder = SearchQueryBuilder::new(SearchScope::Clause, terms);
        let sql = builder.build();

        // No longer filters by edition - searches all tokens
        assert!(sql.contains("GROUP BY clause_node_id"));
        assert!(sql.contains("`part_of_speech` = 'noun'"));
        assert!(sql.contains("length(t0) >= 1"));
    }

    #[test]
    fn test_multi_term_query_with_set_cover() {
        let terms = vec![
            SearchTerm {
                id: "t0".into(),
                inverted: false,
                features: {
                    let mut m = HashMap::new();
                    m.insert("part_of_speech".into(), "noun".into());
                    m
                },
            },
            SearchTerm {
                id: "t1".into(),
                inverted: false,
                features: {
                    let mut m = HashMap::new();
                    m.insert("part_of_speech".into(), "verb".into());
                    m
                },
            },
        ];

        let builder = SearchQueryBuilder::new(SearchScope::Clause, terms);
        let sql = builder.build();

        assert!(sql.contains("set_cover_possible([t0, t1]) = 1"));
    }

    #[test]
    fn test_inverted_term() {
        let terms = vec![SearchTerm {
            id: "t0".into(),
            inverted: true,
            features: {
                let mut m = HashMap::new();
                m.insert("part_of_speech".into(), "verb".into());
                m
            },
        }];

        let builder = SearchQueryBuilder::new(SearchScope::Sentence, terms);
        let sql = builder.build();

        assert!(sql.contains("length(t0) = 0"));
        assert!(!sql.contains("set_cover_possible"));
    }

    #[test]
    fn test_with_reference_filter() {
        let terms = vec![SearchTerm {
            id: "t0".into(),
            inverted: false,
            features: {
                let mut m = HashMap::new();
                m.insert("part_of_speech".into(), "noun".into());
                m
            },
        }];

        let reference = ParsedReference {
            book_id: 40,
            book_name: "Matthew".into(),
            start_chapter: 5,
            start_verse: None,
            end_chapter: 5,
            end_verse: None,
        };

        let builder = SearchQueryBuilder::new(SearchScope::Clause, terms)
            .with_reference(Some(reference));
        let sql = builder.build();

        assert!(sql.contains("ref_path >= [40, 5]"));
        assert!(sql.contains("ref_path < [40, 6]"));
    }
}
