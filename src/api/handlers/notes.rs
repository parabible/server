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
    path = "/v1/editions/{slug}/notes/{note_id}",
    params(
        ("slug" = String, Path, description = "Edition slug (e.g., bible.sblgnt)"),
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
    let sql = format!(
        r#"
SELECT
    edition_slug,
    note_id,
    note_type,
    content_html
FROM text_footnotes
WHERE edition_slug = '{}'
  AND note_id = '{}'
LIMIT 1
        "#,
        escape_sql_string(&slug),
        escape_sql_string(&note_id)
    );

    let note: Option<NoteRow> = state.db.query(&sql).fetch_optional().await?;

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
