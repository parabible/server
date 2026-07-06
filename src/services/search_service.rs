use clickhouse::Row;
use serde::Deserialize;

use crate::db::client::DbClient;
use crate::error::AppError;
use crate::models::search::{SearchScope, SearchTerm};
use crate::query::search::SearchQueryBuilder;

#[derive(Debug, Clone)]
pub struct SearchHit {
    /// Which edition produced the row that ordered/deduplicated the match.
    pub search_edition: String,
    /// Edition-local verse reference, e.g. `["GEN","8","15"]`
    pub display_ref: Vec<String>,
    /// Canonical text_unit_slugs for cross-edition alignment
    pub text_unit_slugs: Vec<String>,
    /// Edition-qualified token IDs that matched positive search terms.
    pub hot_token_keys: Vec<String>,
    /// Edition-qualified token IDs in the same scope as matches.
    pub warm_token_keys: Vec<String>,
}

#[derive(Debug, Clone, Row, Deserialize)]
struct SearchHitRow {
    search_edition: String,
    display_ref: Vec<String>,
    text_unit_slugs: Vec<String>,
    #[serde(rename = "min_sort_pos")]
    _sort_pos: u32,
    hot_token_keys: Vec<String>,
    warm_token_keys: Vec<String>,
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
        editions: &[String],
        primary_edition: &str,
        order_dict_expr: String,
        range_text_unit_subquery: Option<String>,
        page: u32,
        page_size: u32,
    ) -> Result<(Vec<SearchHit>, u64), AppError> {
        if terms.is_empty() {
            return Err(AppError::BadRequest("No search terms provided".into()));
        }

        let builder = SearchQueryBuilder::new(
            scope,
            terms,
            editions.to_vec(),
            primary_edition.to_string(),
            order_dict_expr,
        )
        .with_range_text_unit_subquery(range_text_unit_subquery)
        .with_pagination(page, page_size);

        let page_sql = builder.build_page();
        let count_sql = builder.build_count();

        tracing::debug!("Search page query: {}", page_sql);
        tracing::debug!("Search count query: {}", count_sql);

        let (rows, total) = tokio::try_join!(
            self.db.query_fetch_all::<SearchHitRow>(&page_sql),
            self.db.query_fetch_one::<CountRow>(&count_sql),
        )?;

        let hits = rows
            .into_iter()
            .map(|row| SearchHit {
                search_edition: row.search_edition,
                display_ref: row.display_ref,
                text_unit_slugs: row.text_unit_slugs,
                hot_token_keys: row.hot_token_keys,
                warm_token_keys: row.warm_token_keys,
            })
            .collect();

        Ok((hits, total.total_count))
    }
}
