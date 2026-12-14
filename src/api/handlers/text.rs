use axum::{
    extract::{Query, State},
    response::Response,
};
use serde::Deserialize;
use std::sync::Arc;
use utoipa::IntoParams;

use crate::api::compute::{self, Cost};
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
    /// Read `ref` in this edition's reference scheme instead of the base
    /// edition's: `ref=Ant 1.1&scheme=josephus.whiston` is Whiston's chapter 1
    /// (Niese 1.27-33) whichever edition is the base. `/v1/structure` says
    /// which scheme a book's chapters follow.
    #[param(example = "josephus.whiston")]
    pub scheme: Option<String>,
    /// Comma-separated extras. `lexemes` adds to every word of an edition
    /// with word-level data its lexeme key (`lx`, the `lexeme_normalized`
    /// value a search term or `/v1/lexemes/{lexeme}` takes) and its part of
    /// speech (`pos`), so that two passages can be compared word for word;
    /// a content word also gets its information content in bits (`ic`, −log2
    /// of its share of its language's content words) and the words it is
    /// derived from, up to two steps back (`fam`).
    #[param(example = "lexemes")]
    pub include: Option<String>,
}

#[utoipa::path(
    get,
    path = "/v1/text",
    params(TextParams),
    responses(
        (status = 200, description = "Parallel text content", body = TextResponse),
        (status = 400, description = "Invalid reference or editions, or a passage too long to serve at once (about three chapters in ten editions is the most)", body = crate::error::ErrorResponse),
        (status = 500, description = "Internal error", body = crate::error::ErrorResponse)
    ),
    tag = "Text"
)]
#[tracing::instrument(skip_all, fields(editions = %params.editions, reference = %params.reference))]
pub async fn get_text(
    State(state): State<Arc<AppState>>,
    Query(params): Query<TextParams>,
) -> Result<Response, AppError> {
    let job_state = Arc::clone(&state);
    state
        .compute
        .run(Cost::Light, move || async move {
            compute::json(&run_text(job_state, params).await?)
        })
        .await
}

pub(crate) async fn run_text(
    state: Arc<AppState>,
    params: TextParams,
) -> Result<TextResponse, AppError> {
    let editions = validate_editions(&params.editions)?;
    state
        .edition_service
        .validate_existing_editions(&editions)
        .await?;
    if let Some(scheme) = params.scheme.as_deref() {
        state
            .edition_service
            .validate_existing_editions(std::slice::from_ref(&scheme.to_string()))
            .await?;
    }
    let reference = parse_reference(&params.reference)?;
    let mut lexemes = false;
    for part in params
        .include
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        match part {
            "lexemes" => lexemes = true,
            other => {
                return Err(AppError::BadRequest(format!(
                    "unknown include `{other}` (expected `lexemes`)"
                )))
            }
        }
    }
    let response = state
        .text_service
        .get_text_response(&editions, &reference, params.scheme.as_deref(), lexemes)
        .await?;

    tracing::info!(
        event = "text_view",
        editions = ?editions,
        reference = %params.reference,
        row_count = response.rows.len(),
        "Text viewed"
    );

    Ok(response)
}
