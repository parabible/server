/// Fluent SQL query builder for constructing ClickHouse queries
#[derive(Default)]
pub struct QueryBuilder {
    select: Vec<String>,
    from: String,
    joins: Vec<String>,
    where_clauses: Vec<String>,
    group_by: Vec<String>,
    having: Vec<String>,
    order_by: Vec<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

impl QueryBuilder {
    pub fn new(table: &str) -> Self {
        Self {
            from: table.to_string(),
            ..Default::default()
        }
    }

    pub fn select(mut self, col: impl Into<String>) -> Self {
        self.select.push(col.into());
        self
    }

    pub fn select_many(mut self, cols: impl IntoIterator<Item = impl Into<String>>) -> Self {
        for col in cols {
            self.select.push(col.into());
        }
        self
    }

    pub fn join(mut self, join_clause: impl Into<String>) -> Self {
        self.joins.push(join_clause.into());
        self
    }

    pub fn where_clause(mut self, clause: impl Into<String>) -> Self {
        self.where_clauses.push(clause.into());
        self
    }

    pub fn where_in(mut self, column: &str, values: &[String]) -> Self {
        if !values.is_empty() {
            let list = values
                .iter()
                .map(|v| format!("'{}'", v))
                .collect::<Vec<_>>()
                .join(", ");
            self.where_clauses.push(format!("{} IN ({})", column, list));
        }
        self
    }

    pub fn group_by(mut self, col: impl Into<String>) -> Self {
        self.group_by.push(col.into());
        self
    }

    pub fn having(mut self, clause: impl Into<String>) -> Self {
        self.having.push(clause.into());
        self
    }

    pub fn order_by(mut self, col: impl Into<String>) -> Self {
        self.order_by.push(col.into());
        self
    }

    pub fn limit(mut self, n: u32) -> Self {
        self.limit = Some(n);
        self
    }

    pub fn offset(mut self, n: u32) -> Self {
        self.offset = Some(n);
        self
    }

    pub fn build(self) -> String {
        let mut sql = format!(
            "SELECT {} FROM {}",
            if self.select.is_empty() {
                "*".into()
            } else {
                self.select.join(", ")
            },
            self.from
        );

        for join in self.joins {
            sql.push(' ');
            sql.push_str(&join);
        }

        if !self.where_clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&self.where_clauses.join(" AND "));
        }

        if !self.group_by.is_empty() {
            sql.push_str(" GROUP BY ");
            sql.push_str(&self.group_by.join(", "));
        }

        if !self.having.is_empty() {
            sql.push_str(" HAVING ");
            sql.push_str(&self.having.join(" AND "));
        }

        if !self.order_by.is_empty() {
            sql.push_str(" ORDER BY ");
            sql.push_str(&self.order_by.join(", "));
        }

        if let Some(limit) = self.limit {
            sql.push_str(&format!(" LIMIT {}", limit));
        }

        if let Some(offset) = self.offset {
            sql.push_str(&format!(" OFFSET {}", offset));
        }

        sql
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_select() {
        let sql = QueryBuilder::new("tokens")
            .select("token_id")
            .select("surface_text")
            .build();
        assert_eq!(sql, "SELECT token_id, surface_text FROM tokens");
    }

    #[test]
    fn test_with_where() {
        let sql = QueryBuilder::new("tokens")
            .select("*")
            .where_clause("edition_slug = 'bible.sblgnt'")
            .where_clause("token_id = 123")
            .build();
        assert_eq!(
            sql,
            "SELECT * FROM tokens WHERE edition_slug = 'bible.sblgnt' AND token_id = 123"
        );
    }

    #[test]
    fn test_with_where_in() {
        let editions = vec!["bible.sblgnt".to_string(), "bible.net".to_string()];
        let sql = QueryBuilder::new("text_units")
            .select("*")
            .where_in("edition_slug", &editions)
            .build();
        assert_eq!(
            sql,
            "SELECT * FROM text_units WHERE edition_slug IN ('bible.sblgnt', 'bible.net')"
        );
    }

    #[test]
    fn test_with_join_and_order() {
        let sql = QueryBuilder::new("text_units t")
            .select("t.edition_slug")
            .select("t.content_html")
            .join("JOIN skeleton s ON t.master_ref_start = s.master_ref_start")
            .where_clause("t.edition_slug = 'bible.sblgnt'")
            .order_by("s.sort_order")
            .limit(100)
            .build();
        assert!(sql.contains("JOIN skeleton"));
        assert!(sql.contains("ORDER BY s.sort_order"));
        assert!(sql.contains("LIMIT 100"));
    }

    #[test]
    fn test_with_group_having() {
        let sql = QueryBuilder::new("tokens")
            .select("clause_node_id")
            .select("count(*) AS cnt")
            .group_by("clause_node_id")
            .having("cnt > 5")
            .build();
        assert!(sql.contains("GROUP BY clause_node_id"));
        assert!(sql.contains("HAVING cnt > 5"));
    }
}
