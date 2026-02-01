use clickhouse::{Client, Row};
use serde::Deserialize;

use crate::error::AppError;
use crate::models::reference::RangeFilter;
use crate::models::search::{SearchScope, SearchTerm};
use crate::query::search::SearchQueryBuilder;

/// Result from a search query
#[derive(Debug)]
pub struct SearchResult {
    pub scope_id: String,
    pub ref_path: Vec<u32>,
    pub source_edition: String,
    pub all_tokens: Vec<u64>,
    pub term_tokens: Vec<Vec<u64>>,
    pub total_count: u64,
}

/// Row structure for search results with up to 4 term arrays
/// This is a limitation of the current approach - for more terms,
/// we'd need a different query strategy
#[derive(Debug, Row, Deserialize)]
struct SearchRowBasic {
    scope_id: String,
    ref_path: Vec<u32>,
    source_edition: String,
    all_tokens: Vec<u64>,
    total_count: u64,
}

/// Row structure for count-only queries
#[derive(Debug, Row, Deserialize)]
struct CountRow {
    total_count: u64,
}

pub struct SearchService {
    db: Client,
}

impl SearchService {
    pub fn new(db: Client) -> Self {
        Self { db }
    }

    /// Execute a multi-term search query across all tokens
    /// The search runs against all editions; the editions parameter in the handler
    /// is used only for fetching text content to display.
    pub async fn search(
        &self,
        scope: SearchScope,
        terms: Vec<SearchTerm>,
        range_filter: Option<RangeFilter>,
        page: u32,
        page_size: u32,
    ) -> Result<(Vec<SearchResult>, u64), AppError> {
        if terms.is_empty() {
            return Err(AppError::BadRequest("No search terms provided".into()));
        }

        // For simplicity, we'll use a basic query that returns scope_id, sort_key, all_tokens
        // The term-specific token arrays can be computed client-side if needed,
        // or we can use a different approach for highlighting
        let builder = SearchQueryBuilder::new(scope, terms)
            .with_range_filter(range_filter)
            .with_pagination(page, page_size);

        let sql = builder.build_basic();
        tracing::debug!("Search query: {}", sql);

        let rows: Vec<SearchRowBasic> = self.db.query(&sql).fetch_all().await?;

        // Get total count from first row, or run a separate count query if no rows
        let total_count = if let Some(first_row) = rows.first() {
            first_row.total_count
        } else {
            // No rows on this page - run a separate count query to get the actual total
            let count_sql = builder.build_count();
            tracing::debug!("Count query: {}", count_sql);
            let count_rows: Vec<CountRow> = self.db.query(&count_sql).fetch_all().await?;
            count_rows.first().map(|r| r.total_count).unwrap_or(0)
        };

        let results: Vec<SearchResult> = rows
            .into_iter()
            .map(|row| SearchResult {
                scope_id: row.scope_id,
                ref_path: row.ref_path,
                source_edition: row.source_edition,
                all_tokens: row.all_tokens,
                term_tokens: vec![], // Not populated in basic query
                total_count: row.total_count,
            })
            .collect();

        Ok((results, total_count))
    }
}
