use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use std::sync::Arc;
use utoipa::IntoParams;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::TextResponse;
use crate::models::reference::parse_reference;
use crate::validation::validate_editions;

#[derive(Deserialize, IntoParams)]
pub struct TextParams {
    #[serde(rename = "ref")]
    #[param(rename = "ref", example = "MAT 5:1-10")]
    pub reference: String,
    #[param(example = "bible.sblgnt,bible.net")]
    pub editions: String,
}

#[utoipa::path(
    get,
    path = "/v1/text",
    params(TextParams),
    responses(
        (status = 200, description = "Parallel text content", body = TextResponse),
        (status = 400, description = "Invalid reference or editions", body = crate::error::ErrorResponse),
        (status = 500, description = "Database error", body = crate::error::ErrorResponse)
    ),
    tag = "Text"
)]
#[tracing::instrument(skip_all, fields(editions = %params.editions, reference = %params.reference))]
pub async fn get_text(
    State(state): State<Arc<AppState>>,
    Query(params): Query<TextParams>,
) -> Result<Json<TextResponse>, AppError> {
    let editions = validate_editions(&params.editions)?;
    state
        .edition_service
        .validate_existing_editions(&editions)
        .await?;
    let reference = parse_reference(&params.reference)?;
    let response = state
        .text_service
        .get_text_response(&editions, &reference)
        .await?;

    tracing::info!(
        event = "text_view",
        editions = ?editions,
        reference = %params.reference,
        row_count = response.rows.len(),
        "Text viewed"
    );

    Ok(Json(response))
}
