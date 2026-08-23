use axum::{
    extract::{Path, State},
    Json,
};
use std::sync::Arc;

use crate::api::state::AppState;
use crate::db::models::NoteRow;
use crate::error::AppError;
use crate::models::domain::NoteResponse;
use crate::validation::escape_sql_string;

/// Get a footnote or apparatus entry
#[utoipa::path(
    get,
    path = "/v1/notes/{slug}/{note_id}",
    params(
        ("slug" = String, Path, description = "Source slug (e.g., bible.sblgnt, lexicon.sdbg)"),
        ("note_id" = String, Path, description = "Note ID")
    ),
    responses(
        (status = 200, description = "Note content", body = NoteResponse),
        (status = 404, description = "Note not found", body = crate::error::ErrorResponse),
        (status = 500, description = "Database error", body = crate::error::ErrorResponse)
    ),
    tag = "Text"
)]
pub async fn get_note(
    State(state): State<Arc<AppState>>,
    Path((slug, note_id)): Path<(String, String)>,
) -> Result<Json<NoteResponse>, AppError> {
    if let Some(docs) = state.artifacts.as_ref().map(|a| &a.docs) {
        return match docs.note(&slug, &note_id) {
            Some(note) => Ok(Json(NoteResponse {
                note_id,
                note_type: note.note_type,
                content_html: note.content_html,
            })),
            None => Err(AppError::NotFound(format!(
                "Note {} not found in {}",
                note_id, slug
            ))),
        };
    }

    let sql = format!(
        r#"
SELECT
    source_slug,
    note_id,
    note_type,
    content_html
FROM footnotes
WHERE source_slug = '{}'
  AND note_id = '{}'
LIMIT 1
        "#,
        escape_sql_string(&slug),
        escape_sql_string(&note_id)
    );

    let note: Option<NoteRow> = state.db.query_fetch_optional(&sql).await?;

    match note {
        Some(n) => Ok(Json(NoteResponse {
            note_id: n.note_id,
            note_type: n.note_type,
            content_html: n.content_html,
        })),
        None => Err(AppError::NotFound(format!(
            "Note {} not found in {}",
            note_id, slug
        ))),
    }
}
