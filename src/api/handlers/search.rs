use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use utoipa::IntoParams;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{EditionContent, SearchResponse, SearchResultRow};
use crate::models::reference::{parse_range_filter, ref_path_to_display};
use crate::models::search::{parse_search_terms, SearchScope};
use crate::validation::{validate_editions, validate_pagination};

#[derive(Deserialize, IntoParams)]
pub struct SearchParams {
    /// Comma-separated list of edition slugs
    #[param(example = "bible.sblgnt")]
    pub editions: String,
    /// Optional range filter to limit search scope. Supports multiple formats that can be combined with commas:
    ///
    /// **Corpus abbreviations:**
    /// - `ot` - Old Testament (Gen-Mal)
    /// - `nt` - New Testament (Matt-Rev)
    /// - `apoc` - Apocrypha/Deuterocanonical books
    /// - `af` - Apostolic Fathers
    /// - `bible` - OT + NT combined
    ///
    /// **Book references:**
    /// - Single book: `Matt`, `Genesis`, `1Cor`
    /// - Book range: `Matt-Rev`, `Gen-Mal`, `1Cor-Gal`
    ///
    /// **Chapter/verse references:**
    /// - Chapter range: `Matt 5-7`
    /// - Single chapter: `Matt 5`
    /// - Verse range: `Matt 5:1-10`
    /// - Cross-chapter: `Matt 5:1-6:13`
    ///
    /// **Composite filters (comma-separated):**
    /// - `ot,nt` - OT and NT
    /// - `Matt 5-7,Luke 1-2` - Multiple ranges
    /// - `af,Matt` - Apostolic Fathers plus Matthew
    #[param(example = "nt")]
    #[serde(default)]
    pub range: Option<String>,
    /// Search scope/granularity
    #[serde(default)]
    pub scope: SearchScope,
    /// Page number (0-indexed)
    #[serde(default)]
    pub page: u32,
    /// Results per page (max 100)
    #[serde(default = "default_page_size")]
    #[serde(rename = "pageSize")]
    #[param(rename = "pageSize")]
    pub page_size: u32,
    /// Search terms in format t.0.features.field=value
    #[serde(flatten)]
    #[param(inline)]
    pub other: HashMap<String, String>,
}

fn default_page_size() -> u32 {
    10
}

/// Search for tokens matching morphological criteria
#[utoipa::path(
    get,
    path = "/v1/search",
    params(SearchParams),
    responses(
        (status = 200, description = "Search results", body = SearchResponse),
        (status = 400, description = "Invalid search parameters", body = crate::error::ErrorResponse),
        (status = 500, description = "Database error", body = crate::error::ErrorResponse)
    ),
    tag = "Search"
)]
#[tracing::instrument(skip_all, fields(editions = %params.editions, scope = ?params.scope))]
pub async fn search(
    State(state): State<Arc<AppState>>,
    Query(params): Query<SearchParams>,
) -> Result<Json<SearchResponse>, AppError> {
    // Validate inputs
    let editions = validate_editions(&params.editions)?;

    let range_filter = match &params.range {
        Some(r) => Some(parse_range_filter(r)?),
        None => None,
    };

    let terms = parse_search_terms(&params.other);
    if terms.is_empty() {
        return Err(AppError::BadRequest("No search terms provided".into()));
    }

    // Serialize search terms for analytics logging before they're moved into the service call
    let terms_json = serde_json::to_string(
        &terms.iter().map(|t| &t.features).collect::<Vec<_>>(),
    )
    .unwrap_or_default();
    let term_count = terms.len();

    let (page, page_size) = validate_pagination(params.page, params.page_size)?;

    // Execute search across all tokens (not filtered by edition)
    // The editions list is used only for fetching text content to display
    let (search_results, total) = state
        .search_service
        .search(params.scope, terms, range_filter, page, page_size)
        .await?;

    // Collect (ref_path, source_edition) pairs for text fetching.
    // The source_edition is critical for correct versification mapping: the same ref_path
    // can have different master_ref_start values in different editions (e.g., LXX EZK 21:17
    // vs English EZK 21:17 represent different content due to versification differences).
    let ref_paths_with_source: Vec<(Vec<u32>, String)> = search_results
        .iter()
        .map(|r| (r.ref_path.clone(), r.source_edition.clone()))
        .collect();

    // Fetch text content for the results using master_ref_start for parallel alignment
    let text_rows = state
        .text_service
        .get_text_by_master_refs(&editions, &ref_paths_with_source)
        .await?;

    // Group text rows by ref_path for lookup
    let mut text_by_ref: HashMap<Vec<u32>, Vec<_>> = HashMap::new();
    for row in text_rows {
        text_by_ref
            .entry(row.ref_path.clone())
            .or_default()
            .push(row);
    }

    // Build response rows
    // Return empty editions vec for search results without text content so client knows
    // there are results but no enabled editions have data for that row
    let results: Vec<SearchResultRow> = search_results
        .iter()
        .map(|sr| {
            let editions = text_by_ref
                .get(&sr.ref_path)
                .map(|units| {
                    units
                        .iter()
                        .map(|u| EditionContent {
                            edition: u.edition_slug.clone(),
                            display_ref: u
                                .ref_display_label
                                .split_whitespace()
                                .map(String::from)
                                .collect(),
                            content_type: u.segment_type.clone(),
                            content_html: u.content_html.clone(),
                            content_json: u
                                .content_json
                                .as_ref()
                                .and_then(|s| serde_json::from_str(s).ok()),
                        })
                        .collect()
                })
                .unwrap_or_default();

            SearchResultRow {
                display_ref: ref_path_to_display(&sr.ref_path),
                editions,
            }
        })
        .collect();

    tracing::info!(
        event = "search",
        editions = ?editions,
        scope = ?params.scope,
        term_count = term_count,
        search_terms = %terms_json,
        range = ?params.range,
        result_count = total,
        page = page,
        "Search executed"
    );

    Ok(Json(SearchResponse {
        total_results: total,
        page,
        page_size,
        results,
    }))
}
