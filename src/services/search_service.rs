use clickhouse::Row;
use serde::Deserialize;

use crate::db::client::DbClient;
use crate::error::AppError;
use crate::models::search::{SearchScope, SearchTerm};
use crate::query::search::SearchQueryBuilder;

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub scope_id: String,
    pub hit_slugs: Vec<String>,
}

#[derive(Debug, Clone, Row, Deserialize)]
struct SearchHitRow {
    scope_id: String,
    hit_slugs: Vec<String>,
}

#[derive(Debug, Clone, Row, Deserialize)]
struct CountRow {
    total_count: u64,
}

pub struct SearchService {
    db: DbClient,
}

impl SearchService {
    pub fn new(db: DbClient) -> Self {
        Self { db }
    }

    pub async fn search(
        &self,
        scope: SearchScope,
        terms: Vec<SearchTerm>,
        range_text_unit_subquery: Option<String>,
        order_position_expr: String,
        page: u32,
        page_size: u32,
    ) -> Result<(Vec<SearchHit>, u64), AppError> {
        if terms.is_empty() {
            return Err(AppError::BadRequest("No search terms provided".into()));
        }

        let builder = SearchQueryBuilder::new(scope, terms, order_position_expr)
            .with_range_text_unit_subquery(range_text_unit_subquery)
            .with_pagination(page, page_size);

        let page_sql = builder.build_page();
        let count_sql = builder.build_count();

        tracing::debug!("Search page query: {}", page_sql);
        tracing::debug!("Search count query: {}", count_sql);

        let rows: Vec<SearchHitRow> = self.db.query_fetch_all(&page_sql).await?;
        let total: CountRow = self.db.query_fetch_one(&count_sql).await?;

        let hits = rows
            .into_iter()
            .map(|row| SearchHit {
                scope_id: row.scope_id,
                hit_slugs: row.hit_slugs,
            })
            .collect();

        Ok((hits, total.total_count))
    }
}
