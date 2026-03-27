use crate::models::reference::corpus_rank_sql;
use crate::models::search::{SearchScope, SearchTerm};
use crate::validation::escape_sql_string;

pub struct SearchQueryBuilder {
    pub scope: SearchScope,
    pub terms: Vec<SearchTerm>,
    pub range_text_unit_subquery: Option<String>,
    pub page_size: u32,
    pub page: u32,
    pub order_position_expr: String,
}

impl SearchQueryBuilder {
    pub fn new(scope: SearchScope, terms: Vec<SearchTerm>, order_position_expr: String) -> Self {
        Self {
            scope,
            terms,
            range_text_unit_subquery: None,
            page_size: 10,
            page: 0,
            order_position_expr,
        }
    }

    pub fn with_range_text_unit_subquery(mut self, subquery: Option<String>) -> Self {
        self.range_text_unit_subquery = subquery;
        self
    }

    pub fn with_pagination(mut self, page: u32, page_size: u32) -> Self {
        self.page = page;
        self.page_size = page_size;
        self
    }

    pub fn build_page(&self) -> String {
        let group_col = self.scope.group_column();
        let scope_id_expr = self.scope.scope_id_expr();
        let where_clause = self.where_clause();
        let having_clause = self.having_clause();
        let corpus_rank_expr = corpus_rank_sql("toi.corpus");

        format!(
            r#"WITH grouped AS (
    SELECT
        toString({scope_id_expr}) AS scope_id,
        groupUniqArray(text_unit_slug) AS hit_slugs
    FROM tokens
    WHERE {where_clause}
    GROUP BY {group_col}
    HAVING {having_clause}
),
ordered AS (
    SELECT
        g.scope_id,
        g.hit_slugs,
        min({corpus_rank_expr}) AS corpus_rank,
        min(ifNull({order_position_expr}, toUInt32(4294967295))) AS order_in_tradition
    FROM grouped g
    ARRAY JOIN g.hit_slugs AS hit_slug
    LEFT JOIN tradition_ordering_index toi ON toi.text_unit_slug = hit_slug
    GROUP BY g.scope_id, g.hit_slugs
)
SELECT
    scope_id,
    hit_slugs
FROM ordered
ORDER BY corpus_rank ASC, order_in_tradition ASC, scope_id ASC
LIMIT {limit} OFFSET {offset}"#,
            scope_id_expr = scope_id_expr,
            where_clause = where_clause,
            group_col = group_col,
            having_clause = having_clause,
            corpus_rank_expr = corpus_rank_expr,
            order_position_expr = self.order_position_expr,
            limit = self.page_size,
            offset = self.page * self.page_size
        )
    }

    pub fn build_count(&self) -> String {
        let where_clause = self.where_clause();
        let group_col = self.scope.group_column();
        let having_clause = self.having_clause();

        format!(
            r#"SELECT count(*) AS total_count
FROM (
    SELECT 1
    FROM tokens
    WHERE {where_clause}
    GROUP BY {group_col}
    HAVING {having_clause}
)"#,
            where_clause = where_clause,
            group_col = group_col,
            having_clause = having_clause
        )
    }

    fn where_clause(&self) -> String {
        let mut clauses = Vec::new();
        if let Some(subquery) = &self.range_text_unit_subquery {
            clauses.push(format!("text_unit_slug IN ({})", subquery));
        }

        if clauses.is_empty() {
            "1=1".to_string()
        } else {
            clauses.join(" AND ")
        }
    }

    fn having_clause(&self) -> String {
        let mut clauses = vec![self.scope.group_filter().to_string()];

        for term in &self.terms {
            let filter = self.build_term_filter(term);
            if term.inverted {
                clauses.push(format!("countIf({}) = 0", filter));
            } else {
                clauses.push(format!("countIf({}) >= 1", filter));
            }
        }

        clauses.join(" AND ")
    }

    fn build_term_filter(&self, term: &SearchTerm) -> String {
        if term.features.is_empty() {
            return "1=1".into();
        }

        term.features
            .iter()
            .map(|(field, value)| {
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
    fn builds_phrase_scope_query() {
        let mut features = HashMap::new();
        features.insert("part_of_speech".into(), "noun".into());

        let builder = SearchQueryBuilder::new(
            SearchScope::Phrase,
            vec![SearchTerm {
                id: "t0".into(),
                inverted: false,
                features,
            }],
            "coalesce(toi.position_in_default, toUInt32(4294967295))".into(),
        );

        let sql = builder.build_page();
        assert!(sql.contains("GROUP BY phrase_node_id"));
        assert!(sql.contains("groupUniqArray(text_unit_slug)"));
        assert!(sql.contains("position_in_default"));
    }

    #[test]
    fn includes_range_subquery() {
        let builder = SearchQueryBuilder::new(
            SearchScope::Verse,
            vec![],
            "coalesce(toi.position_in_default, toUInt32(4294967295))".into(),
        )
        .with_range_text_unit_subquery(Some(
            "SELECT text_unit_slug FROM tradition_ordering_index".into(),
        ));

        let sql = builder.build_page();
        assert!(
            sql.contains("text_unit_slug IN (SELECT text_unit_slug FROM tradition_ordering_index)")
        );
    }
}
