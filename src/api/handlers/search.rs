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
use crate::validation::{validate_edition_filter, validate_editions, validate_pagination};

#[derive(Deserialize, IntoParams)]
pub struct SearchParams {
    #[param(example = "bible.sblgnt")]
    pub editions: String,
    /// Editions to search in. Defaults to `editions`. `all` searches every
    /// edition with word-level data; a comma-separated list searches exactly
    /// those. `editions` still decides what is displayed and how results are
    /// ordered. Undisplayed contributors are named in `hidden_match_editions`;
    /// a row with only undisplayed matches has no displayed highlights.
    #[param(example = "all")]
    #[serde(default)]
    #[serde(rename = "searchEditions")]
    #[param(rename = "searchEditions")]
    pub search_editions: Option<String>,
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

/// Search for words across editions.
///
/// Terms are numbered: `t.0.features.<feature>=<value>` (several features
/// hold of one word) and `t.0.inverted=true` (the unit must not contain such
/// a word). A term may also require its word to be aligned to a word like
/// another: `t.0.aligned.<feature>=<value>` describes the partner and
/// `t.0.aligned.edition=<slug,...>` limits where it may come from (any
/// aligned edition when omitted); `t.0.unaligned.*` is the same description
/// negated. Two words are aligned when they share a coordinate, directly or
/// through the original both render, so `t.0.features.lexeme_normalized=שׁמע`
/// with `t.0.aligned.lexeme_normalized=ακουω` finds the occurrences the
/// Septuagint renders with ἀκούω, and `unaligned` the ones it does not.
/// Partner words are highlighted alongside the term's own, and an edition
/// they come from is named in `hidden_match_editions` when it is not displayed.
/// Results group qualifying scopes by their canonical text-unit set, highlighting
/// every qualifying scope in each row. `total_results` and pagination count rows.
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

    // Display editions lead the search set so that, when two editions tie on
    // position, the displayed one is the row's search_edition.
    let search_editions: Vec<String> = match params.search_editions.as_deref().map(str::trim) {
        None | Some("") => editions.clone(),
        Some(spec) if spec.eq_ignore_ascii_case("all") => {
            let mut set = editions.clone();
            for slug in state.edition_service.word_level_edition_slugs().await? {
                if !set.contains(&slug) {
                    set.push(slug);
                }
            }
            set
        }
        Some(spec) => {
            let listed = validate_edition_filter(spec)?;
            state
                .edition_service
                .validate_existing_editions(&listed)
                .await?;
            let mut set: Vec<String> = editions
                .iter()
                .filter(|e| listed.contains(e))
                .cloned()
                .collect();
            for slug in listed {
                if !set.contains(&slug) {
                    set.push(slug);
                }
            }
            set
        }
    };

    let range_filter = match &params.range {
        Some(range) => Some(parse_range_filter(range)?),
        None => None,
    };

    let terms = parse_search_terms(&params.other)?;
    if terms.is_empty() {
        return Err(AppError::BadRequest("No search terms provided".into()));
    }
    // A partner edition is validated like a searched one; it need not be
    // searched or displayed, since the partner is reached through alignment.
    let partner_editions: Vec<String> = terms
        .iter()
        .flat_map(|term| term.aligned.iter().chain(term.unaligned.iter()))
        .flat_map(|spec| spec.editions.iter().cloned())
        .collect();
    if !partner_editions.is_empty() {
        state
            .edition_service
            .validate_existing_editions(&partner_editions)
            .await?;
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
                .range_text_unit_mask(&search_editions, filter)
                .await?;
            tracing::debug!(
                event = "search_range_mask",
                edition_count = search_editions.len(),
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
            &search_editions,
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
        search_editions = ?search_editions,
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
