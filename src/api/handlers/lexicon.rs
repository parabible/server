use axum::{
    extract::{Path, State, Query},
    Json,
};
use std::sync::Arc;
use serde::Deserialize;
use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{
    LexiconEntry, LexiconEntriesResponse, LexiconEntryRef, LexiconEntryResponse,
    LexiconHeadword, LexiconHeadwordsResponse, LexiconsResponse,
};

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
        (status = 200, description = "Full lexicon entry with HTML content", body = LexiconEntryResponse),
        (status = 404, description = "Entry not found", body = crate::error::ErrorResponse),
        (status = 500, description = "Database error", body = crate::error::ErrorResponse)
    ),
    tag = "Lexicon"
)]
pub async fn get_lexicon_entry(
    State(state): State<Arc<AppState>>,
    Path((lexicon_slug, entry_id)): Path<(String, u32)>,
) -> Result<Json<LexiconEntryResponse>, AppError> {
    let row = state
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
            strongs_numbers: row.strongs_numbers,
        },
    }))
}

#[derive(Deserialize)]
pub struct LexemeParams {
    pub lexeme: String,
    /// Comma-separated lexicon slugs to restrict results (optional)
    pub lexicons: Option<String>,
}

/// Get lexicon entries matching a lexeme string
#[utoipa::path(
    get,
    path = "/v1/lexicons/entries",
    params(
        ("lexeme" = String, Query, description = "Lexeme string to look up"),
        ("lexicons" = Option<String>, Query, description = "Comma-separated lexicon slugs to restrict results")
    ),
    responses(
        (status = 200, description = "Matching lexicon entries", body = LexiconEntriesResponse),
        (status = 400, description = "Missing lexeme parameter", body = crate::error::ErrorResponse),
        (status = 500, description = "Database error", body = crate::error::ErrorResponse)
    ),
    tag = "Lexicon"
)]
pub async fn get_entries_for_lexeme(
    State(state): State<Arc<AppState>>,
    Query(params): Query<LexemeParams>,
) -> Result<Json<LexiconEntriesResponse>, AppError> {
    let lexicons: Vec<String> = params
        .lexicons
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let rows = state
        .lexicon_service
        .get_entries_for_lexeme(&params.lexeme, &lexicons)
        .await?;

    let entries = rows
        .into_iter()
        .map(|r| LexiconEntryRef {
            lexicon_slug: r.lexicon_slug,
            entry_id: r.entry_id,
            headword: r.headword,
            part_of_speech: r.part_of_speech,
            anchor_id: if r.anchor_id.is_empty() { None } else { Some(r.anchor_id) },
        })
        .collect();

    Ok(Json(LexiconEntriesResponse { entries }))
}

#[derive(Deserialize)]
pub struct HeadwordsParams {
    pub prefix: String,
    #[serde(default = "default_headword_limit")]
    pub limit: u32,
}

fn default_headword_limit() -> u32 {
    20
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
    let limit = params.limit.min(100);
    let rows = state
        .lexicon_service
        .get_headwords_by_prefix(&lexicon_slug, &params.prefix, limit)
        .await?;

    let headwords = rows
        .into_iter()
        .map(|r| LexiconHeadword {
            entry_id: r.entry_id,
            headword: r.headword,
            headword_normalized: r.headword_normalized,
            part_of_speech: r.part_of_speech,
        })
        .collect();

    Ok(Json(LexiconHeadwordsResponse { headwords }))
}