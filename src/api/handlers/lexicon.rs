use axum::{
    extract::{Path, State},
    Json,
};
use std::sync::Arc;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{LexiconEntry, LexiconEntryResponse, LexiconsResponse};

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
