use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use std::sync::Arc;
use utoipa::IntoParams;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::EditionsResponse;

#[derive(Deserialize, IntoParams)]
pub struct EditionsParams {
    /// Filter by corpus (e.g., "bible", "af")
    pub corpus: Option<String>,
    /// Filter by language code (e.g., "grc", "hbo", "eng")
    pub language: Option<String>,
}

/// Get available text editions
#[utoipa::path(
    get,
    path = "/v1/editions",
    params(EditionsParams),
    responses(
        (status = 200, description = "List of available editions", body = EditionsResponse),
        (status = 500, description = "Internal error", body = crate::error::ErrorResponse)
    ),
    tag = "Metadata"
)]
pub async fn get_editions(
    State(state): State<Arc<AppState>>,
    Query(params): Query<EditionsParams>,
) -> Result<Json<EditionsResponse>, AppError> {
    let editions = state
        .edition_service
        .get_editions(params.corpus, params.language)
        .await?;

    Ok(Json(EditionsResponse { editions }))
}
