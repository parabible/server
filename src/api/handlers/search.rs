use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;
use utoipa::IntoParams;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::SearchResponse;
use crate::models::reference::parse_range_filter;
use crate::models::search::{parse_search_terms, SearchScope};
use crate::validation::{validate_editions, validate_pagination};

#[derive(Deserialize, IntoParams)]
pub struct SearchParams {
    #[param(example = "bible.sblgnt")]
    pub editions: String,
    #[param(example = "nt")]
    #[serde(default)]
    pub range: Option<String>,
    #[serde(default)]
    pub scope: SearchScope,
    #[serde(default)]
    pub page: u32,
    #[serde(default = "default_page_size")]
    #[serde(rename = "pageSize")]
    #[param(rename = "pageSize")]
    pub page_size: u32,
    #[serde(flatten)]
    #[param(inline)]
    pub other: HashMap<String, String>,
}

fn default_page_size() -> u32 {
    10
}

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
    let editions = validate_editions(&params.editions)?;
    state
        .edition_service
        .validate_existing_editions(&editions)
        .await?;
    let primary_edition = editions
        .first()
        .ok_or_else(|| AppError::BadRequest("No editions specified".into()))?;

    let range_filter = match &params.range {
        Some(range) => Some(parse_range_filter(range)?),
        None => None,
    };

    let terms = parse_search_terms(&params.other);
    if terms.is_empty() {
        return Err(AppError::BadRequest("No search terms provided".into()));
    }

    let terms_json = serde_json::to_string(&terms.iter().map(|t| &t.features).collect::<Vec<_>>())
        .unwrap_or_default();
    let term_count = terms.len();
    let (page, page_size) = validate_pagination(params.page, params.page_size)?;

    let range = match &range_filter {
        Some(filter) => {
            let started = Instant::now();
            let mask = state
                .search_service
                .range_text_unit_mask(&editions, filter)
                .await?;
            tracing::debug!(
                event = "search_range_mask",
                edition_count = editions.len(),
                elapsed_us = started.elapsed().as_micros(),
                "Resolved search range"
            );
            Some(mask)
        }
        None => None,
    };

    let (hits, total) = state
        .search_service
        .search(
            params.scope,
            terms,
            &editions,
            primary_edition,
            range,
            page,
            page_size,
        )
        .await?;

    let results = state
        .text_service
        .build_search_result_rows(&editions, primary_edition, &hits)
        .await?;

    tracing::info!(
        event = "search",
        editions = ?editions,
        primary_edition = %primary_edition,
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
