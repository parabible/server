use clickhouse::Client;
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

/// ClickHouse JSON format response structure
/// This allows us to get rows_before_limit_at_least for efficient pagination
#[derive(Debug, Deserialize)]
struct ClickHouseJsonResponse {
    data: Vec<SearchRowJson>,
    rows_before_limit_at_least: u64,
}

/// Row structure for JSON format results
/// ClickHouse JSON format returns arrays as actual JSON arrays, not strings
#[derive(Debug, Deserialize)]
struct SearchRowJson {
    scope_id: String,
    ref_path: Vec<u32>,
    source_edition: String,
    all_tokens: Vec<u64>,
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
    ///
    /// Uses FORMAT JSON to get rows_before_limit_at_least for efficient pagination
    /// without needing to materialize the entire result set for counting.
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

        let builder = SearchQueryBuilder::new(scope, terms)
            .with_range_filter(range_filter)
            .with_pagination(page, page_size);

        let sql = builder.build_basic();
        tracing::debug!("Search query: {}", sql);

        // Use fetch_bytes() with JSON format to get rows_before_limit_at_least
        let mut cursor = self.db.query(&sql).fetch_bytes("JSON")?;
        let bytes = cursor.collect().await?;

        // Parse the JSON response
        let response: ClickHouseJsonResponse = serde_json::from_slice(&bytes)
            .map_err(|e| AppError::Internal(format!("Failed to parse ClickHouse JSON response: {}", e)))?;

        let total_count = response.rows_before_limit_at_least;

        let results: Vec<SearchResult> = response.data
            .into_iter()
            .map(|row| SearchResult {
                scope_id: row.scope_id,
                ref_path: row.ref_path,
                source_edition: row.source_edition,
                all_tokens: row.all_tokens,
                term_tokens: vec![], // Not populated in basic query
                total_count,
            })
            .collect();

        Ok((results, total_count))
    }
}
