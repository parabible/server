use crate::models::reference::RangeFilter;
use crate::models::search::{SearchScope, SearchTerm};
use crate::validation::escape_sql_string;

/// Build a search query for multi-term morphological search
/// Searches across all tokens in the database; use range filter to limit scope
pub struct SearchQueryBuilder {
    pub scope: SearchScope,
    pub terms: Vec<SearchTerm>,
    pub range_filter: Option<RangeFilter>,
    pub page_size: u32,
    pub page: u32,
}

impl SearchQueryBuilder {
    pub fn new(scope: SearchScope, terms: Vec<SearchTerm>) -> Self {
        Self {
            scope,
            terms,
            range_filter: None,
            page_size: 10,
            page: 0,
        }
    }

    pub fn with_range_filter(mut self, range_filter: Option<RangeFilter>) -> Self {
        self.range_filter = range_filter;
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
            // Filter out null/empty groups - uses appropriate check for column type
            self.scope.to_group_filter().to_string(),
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

        // WHERE clause - search across all tokens, filter by range if specified
        // Use qualified column name to avoid ambiguity with aggregated alias
        let mut where_clauses = vec![];

        if let Some(ref range_filter) = self.range_filter {
            where_clauses.push(range_filter.to_sql_condition("tokens.ref_path"));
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

    /// Build a simplified query that returns fixed columns compatible with JSON parsing.
    /// This version doesn't include per-term token arrays (t0, t1, etc.)
    /// Uses FORMAT JSON to get rows_before_limit_at_least for efficient pagination.
    pub fn build_basic(&self) -> String {
        let scope_col = self.scope.to_column();
        let group_col = self.scope.to_group_column();

        let mut having_clauses = vec![
            // Filter out null/empty groups - uses appropriate check for column type
            self.scope.to_group_filter().to_string(),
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
        // Use qualified column name to avoid ambiguity with aggregated alias
        let mut where_clauses = vec![];

        if let Some(ref range_filter) = self.range_filter {
            where_clauses.push(range_filter.to_sql_condition("tokens.ref_path"));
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

        // Simple query without CTE - use FORMAT JSON to get rows_before_limit_at_least
        // This avoids materializing the entire result set just to count rows.
        //
        // VERSIFICATION NOTE: Different editions can have different verse numbering for the same
        // content (e.g., LXX EZK 21:17 = English EZK 21:22). When grouping by master_ref_node_id,
        // tokens from multiple editions with different ref_paths can be in the same group. We use
        // argMin to consistently select the (ref_path, edition) pair from the lexicographically
        // first edition. The source_edition is then used by get_text_by_master_refs to correctly
        // map ref_path → master_ref_start for parallel text alignment. Without this, the same
        // ref_path could resolve to different master_ref_start values in different editions,
        // causing extra/wrong verses to be returned.
        //
        // For Verse scope, we group by ref_path directly, so we select it without aggregation.
        // We use a different alias to avoid "aggregate in GROUP BY" errors.
        let (ref_path_expr, edition_expr) = match self.scope {
            SearchScope::Verse => ("ref_path", "any(edition_slug)"),
            _ => ("argMin(ref_path, edition_slug)", "argMin(edition_slug, edition_slug)"),
        };

        format!(
            r#"SELECT
    toString({scope_col}) AS scope_id,
    {ref_path_expr} AS ref_path,
    {edition_expr} AS source_edition,
    groupArray(token_id) AS all_tokens
FROM tokens
WHERE {where_clause}
GROUP BY {group_col}
HAVING {having}
ORDER BY ref_path ASC
LIMIT {limit} OFFSET {offset}"#,
            scope_col = scope_col,
            ref_path_expr = ref_path_expr,
            edition_expr = edition_expr,
            where_clause = where_clause,
            group_col = group_col,
            having = having_clauses.join(" AND "),
            limit = self.page_size,
            offset = self.page * self.page_size,
        )
    }

    /// Build a count-only query (no pagination, just returns total count)
    /// Used when the paginated query returns no rows to still get the correct total
    pub fn build_count(&self) -> String {
        let group_col = self.scope.to_group_column();

        let mut having_clauses = vec![self.scope.to_group_filter().to_string()];

        for (_i, term) in self.terms.iter().enumerate() {
            let filter = self.build_term_filter(term);

            if term.inverted {
                having_clauses.push(format!("countIf({}) = 0", filter));
            } else {
                having_clauses.push(format!("countIf({}) >= 1", filter));
            }
        }

        let mut where_clauses = vec![];
        if let Some(ref range_filter) = self.range_filter {
            where_clauses.push(range_filter.to_sql_condition("tokens.ref_path"));
        }

        let where_clause = if where_clauses.is_empty() {
            "1=1".to_string()
        } else {
            where_clauses.join(" AND ")
        };

        format!(
            r#"SELECT count(*) AS total_count
FROM (
    SELECT 1
    FROM tokens
    WHERE {where_clause}
    GROUP BY {group_col}
    HAVING {having}
)"#,
            where_clause = where_clause,
            group_col = group_col,
            having = having_clauses.join(" AND "),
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
    fn test_with_range_filter() {
        use crate::models::reference::{RefPathBound, RangeFilter};

        let terms = vec![SearchTerm {
            id: "t0".into(),
            inverted: false,
            features: {
                let mut m = HashMap::new();
                m.insert("part_of_speech".into(), "noun".into());
                m
            },
        }];

        // Test with a simple chapter range filter
        let range_filter = RangeFilter {
            bounds: vec![RefPathBound {
                start: vec![40, 5],
                end: vec![40, 6],
                label: "Matthew 5".into(),
            }],
        };

        let builder = SearchQueryBuilder::new(SearchScope::Clause, terms)
            .with_range_filter(Some(range_filter));
        let sql = builder.build();

        assert!(sql.contains("tokens.ref_path >= [40, 5]"));
        assert!(sql.contains("tokens.ref_path < [40, 6]"));
    }

    #[test]
    fn test_with_composite_range_filter() {
        use crate::models::reference::{RefPathBound, RangeFilter};

        let terms = vec![SearchTerm {
            id: "t0".into(),
            inverted: false,
            features: {
                let mut m = HashMap::new();
                m.insert("part_of_speech".into(), "noun".into());
                m
            },
        }];

        // Test with composite filter (OT + Matt 5-7)
        let range_filter = RangeFilter {
            bounds: vec![
                RefPathBound {
                    start: vec![1],
                    end: vec![40],
                    label: "Old Testament".into(),
                },
                RefPathBound {
                    start: vec![40, 5],
                    end: vec![40, 8],
                    label: "Matthew 5-7".into(),
                },
            ],
        };

        let builder = SearchQueryBuilder::new(SearchScope::Clause, terms)
            .with_range_filter(Some(range_filter));
        let sql = builder.build();

        // Should have OR-combined conditions
        assert!(sql.contains("tokens.ref_path >= [1]"));
        assert!(sql.contains("tokens.ref_path < [40]"));
        assert!(sql.contains("tokens.ref_path >= [40, 5]"));
        assert!(sql.contains("tokens.ref_path < [40, 8]"));
        assert!(sql.contains(" OR "));
    }
}
