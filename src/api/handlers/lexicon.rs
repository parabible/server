use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{
    LexiconEntriesResponse, LexiconEntry, LexiconEntryRef, LexiconEntryResponse, LexiconHeadword,
    LexiconHeadwordsResponse, LexiconLexemeLookup, LexiconsResponse,
};
use crate::validation::validate_editions;
use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde::Deserialize;
use std::sync::Arc;

/// List all available lexicon slugs
#[utoipa::path(
    get,
    path = "/v1/lexicons",
    responses(
        (status = 200, description = "List of available lexicon slugs", body = LexiconsResponse),
        (status = 500, description = "Database error", body = crate::error::ErrorResponse)
    ),
    tag = "Lexicon"
)]
pub async fn get_lexicons(
    State(state): State<Arc<AppState>>,
) -> Result<Json<LexiconsResponse>, AppError> {
    let lexicons = state.lexicon_service.get_lexicon_slugs().await?;
    Ok(Json(LexiconsResponse { lexicons }))
}

/// Get a full lexicon entry by slug and entry ID
#[utoipa::path(
    get,
    path = "/v1/lexicons/{lexicon_slug}/entries/{entry_id}",
    params(
        ("lexicon_slug" = String, Path, description = "Lexicon slug (e.g., lexicon.sdbg)"),
        ("entry_id" = u32, Path, description = "Numeric entry ID")
    ),
    responses(
        (status = 200, description = "Full lexicon entry with HTML content and navigation", body = LexiconEntryResponse),
        (status = 404, description = "Entry not found", body = crate::error::ErrorResponse),
        (status = 500, description = "Database error", body = crate::error::ErrorResponse)
    ),
    tag = "Lexicon"
)]
pub async fn get_lexicon_entry(
    State(state): State<Arc<AppState>>,
    Path((lexicon_slug, entry_id)): Path<(String, u32)>,
) -> Result<Json<LexiconEntryResponse>, AppError> {
    let (row, next, prev) = state
        .lexicon_service
        .get_entry(&lexicon_slug, entry_id)
        .await?
        .ok_or_else(|| {
            AppError::NotFound(format!(
                "Entry {} not found in lexicon {}",
                entry_id, lexicon_slug
            ))
        })?;

    Ok(Json(LexiconEntryResponse {
        entry: LexiconEntry {
            lexicon_slug: row.lexicon_slug,
            entry_id: row.entry_id,
            original_id: row.original_id,
            headword: row.headword,
            part_of_speech: row.part_of_speech,
            html_content: row.html_content,
            next,
            prev,
        },
    }))
}

#[derive(Deserialize)]
pub struct LexiconEntriesParams {
    pub lexeme: Option<String>,
    pub token_id: Option<u64>,
    pub edition_slug: Option<String>,
    /// Comma-separated lexicon slugs to restrict results (optional)
    pub lexicons: Option<String>,
}

/// Get lexicon entries matching a lexeme string OR a token/edition
#[utoipa::path(
    get,
    path = "/v1/lexicons/entries",
    params(
        ("lexeme" = Option<String>, Query, description = "Lexeme string to look up"),
        ("token_id" = Option<u64>, Query, description = "Token ID to look up"),
        ("edition_slug" = Option<String>, Query, description = "Edition slug (required if token_id is provided)"),
        ("lexicons" = Option<String>, Query, description = "Comma-separated lexicon slugs to restrict results")
    ),
    responses(
        (status = 200, description = "Matching lexicon entries", body = LexiconEntriesResponse),
        (status = 400, description = "Missing required parameters", body = crate::error::ErrorResponse),
        (status = 500, description = "Database error", body = crate::error::ErrorResponse)
    ),
    tag = "Lexicon"
)]
pub async fn get_lexicon_entries(
    State(state): State<Arc<AppState>>,
    Query(params): Query<LexiconEntriesParams>,
) -> Result<Json<LexiconEntriesResponse>, AppError> {
    let lexicons: Vec<String> = params
        .lexicons
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let rows = if let Some(lexeme) = params.lexeme {
        state
            .lexicon_service
            .get_entries_for_lexeme(&lexeme, &lexicons)
            .await?
    } else if let (Some(token_id), Some(edition_slug)) = (params.token_id, params.edition_slug) {
        let editions = validate_editions(&edition_slug)?;
        if editions.len() != 1 {
            return Err(AppError::BadRequest(
                "Expected exactly one edition_slug".into(),
            ));
        }
        let edition_slug = editions
            .first()
            .ok_or_else(|| AppError::BadRequest("No edition_slug specified".into()))?;
        state
            .edition_service
            .validate_existing_editions(&editions)
            .await?;
        state
            .lexicon_service
            .get_entries_for_token(edition_slug, token_id, &lexicons)
            .await?
    } else {
        return Err(AppError::BadRequest(
            "Either 'lexeme' or both 'token_id' and 'edition_slug' must be provided".into(),
        ));
    };

    let entries = rows
        .into_iter()
        .map(|r| LexiconEntryRef {
            lexicon_slug: r.lexicon_slug,
            entry_id: r.entry_id,
            headword: r.headword,
            part_of_speech: r.part_of_speech,
            anchor_id: if r.anchor_id.is_empty() {
                None
            } else {
                Some(r.anchor_id)
            },
            short_def: if r.short_def.is_empty() {
                None
            } else {
                Some(r.short_def)
            },
        })
        .collect();

    Ok(Json(LexiconEntriesResponse { entries }))
}

#[derive(Deserialize)]
pub struct HeadwordsParams {
    pub prefix: String,
    /// Comma-separated lexicon slugs to restrict results (optional)
    pub lexicons: Option<String>,
    #[serde(default = "default_headword_limit")]
    pub limit: u32,
}

fn default_headword_limit() -> u32 {
    20
}

/// List headwords matching a normalized prefix (optionally filtered by lexicon slugs)
#[utoipa::path(
    get,
    path = "/v1/lexicons/headwords",
    params(
        ("prefix" = String, Query, description = "Normalized prefix to match headwords against"),
        ("lexicons" = Option<String>, Query, description = "Comma-separated lexicon slugs to restrict results"),
        ("limit" = Option<u32>, Query, description = "Maximum results to return (default 20, max 100)")
    ),
    responses(
        (status = 200, description = "Matching headwords", body = LexiconHeadwordsResponse),
        (status = 500, description = "Database error", body = crate::error::ErrorResponse)
    ),
    tag = "Lexicon"
)]
pub async fn get_headwords_all(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HeadwordsParams>,
) -> Result<Json<LexiconHeadwordsResponse>, AppError> {
    let lexicons: Vec<String> = params
        .lexicons
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    get_headwords_internal(state, lexicons, params).await
}

/// List headwords in a lexicon matching a normalized prefix
#[utoipa::path(
    get,
    path = "/v1/lexicons/{lexicon_slug}/headwords",
    params(
        ("lexicon_slug" = String, Path, description = "Lexicon slug (e.g., lexicon.sdbg)"),
        ("prefix" = String, Query, description = "Normalized prefix to match headwords against"),
        ("limit" = Option<u32>, Query, description = "Maximum results to return (default 20, max 100)")
    ),
    responses(
        (status = 200, description = "Matching headwords", body = LexiconHeadwordsResponse),
        (status = 500, description = "Database error", body = crate::error::ErrorResponse)
    ),
    tag = "Lexicon"
)]
pub async fn get_headwords(
    State(state): State<Arc<AppState>>,
    Path(lexicon_slug): Path<String>,
    Query(params): Query<HeadwordsParams>,
) -> Result<Json<LexiconHeadwordsResponse>, AppError> {
    get_headwords_internal(state, vec![lexicon_slug], params).await
}

async fn get_headwords_internal(
    state: Arc<AppState>,
    lexicons: Vec<String>,
    params: HeadwordsParams,
) -> Result<Json<LexiconHeadwordsResponse>, AppError> {
    let limit = params.limit.min(100);
    let rows = state
        .lexicon_service
        .get_headwords_by_prefix(&lexicons, &params.prefix, limit)
        .await?;

    let headwords = rows
        .into_iter()
        .map(|r| LexiconHeadword {
            lexeme: r.lexeme,
            lexicon_entries: r
                .lexicon_entries
                .into_iter()
                .map(|l| LexiconLexemeLookup {
                    lexicon_slug: l.lexicon_slug,
                    entry_id: l.entry_id,
                })
                .collect(),
        })
        .collect();

    Ok(Json(LexiconHeadwordsResponse { headwords }))
}
