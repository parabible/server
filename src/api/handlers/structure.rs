use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use std::sync::Arc;
use utoipa::IntoParams;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::StructureResponse;
use crate::validation::validate_editions;

#[derive(Deserialize, IntoParams)]
pub struct StructureParams {
    /// Comma-separated edition slugs, base edition first (as for `/v1/text`), the rest in
    /// the order they are read: a book the base lacks is numbered by the first that has it.
    #[param(example = "josephus.grc,josephus.whiston")]
    pub editions: String,
}

/// How the books these editions cover divide up for navigation.
///
/// For each book the chapters (and sub-chapters, where the scheme has them)
/// come from the edition best placed to say: the corpus's declared
/// navigation edition, else the reference edition of the ordering tradition
/// of the first edition asked for that has the book, else that edition
/// itself. Each node carries the reference that
/// resolves to it; when a book's `scheme` is not the base edition, pass it as
/// `scheme` to `/v1/text` so the reference is read in that edition's numbering.
#[utoipa::path(
    get,
    path = "/v1/structure",
    params(StructureParams),
    responses(
        (status = 200, description = "Chapter structure per book", body = StructureResponse),
        (status = 400, description = "Invalid editions", body = crate::error::ErrorResponse),
        (status = 500, description = "Internal error", body = crate::error::ErrorResponse)
    ),
    tag = "Metadata"
)]
#[tracing::instrument(skip_all, fields(editions = %params.editions))]
pub async fn get_structure(
    State(state): State<Arc<AppState>>,
    Query(params): Query<StructureParams>,
) -> Result<Json<StructureResponse>, AppError> {
    let editions = validate_editions(&params.editions)?;
    state
        .edition_service
        .validate_existing_editions(&editions)
        .await?;
    let response = state.text_service.get_structure(&editions).await?;
    Ok(Json(response))
}
