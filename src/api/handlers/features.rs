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
use crate::models::domain::FeaturesResponse;
use crate::validation::validate_editions;

#[derive(Deserialize, IntoParams)]
pub struct FeaturesParams {
    /// Editions to describe, comma-separated. Every edition with word-level
    /// data when omitted.
    #[param(example = "bible.sblgnt")]
    pub editions: Option<String>,
    /// Describe only this feature, e.g. to page through the values of an
    /// open-ended one such as `lexeme` with `prefix`.
    #[param(example = "case")]
    pub feature: Option<String>,
    /// Only values beginning with this, ignoring case, accents and vowel
    /// points: `λογ` finds λόγος, `דבר` finds דָּבָר.
    pub prefix: Option<String>,
    /// Values listed per feature, most frequent first (0-1000, default 50).
    /// `0` lists the features alone.
    pub limit: Option<u32>,
}

/// What a search can ask for
///
/// The features the words of these editions carry, the values each takes and
/// how often, and the scopes each edition's words are grouped into: the
/// vocabulary of `/v1/search`, read from the data the server is serving, so
/// it is current wherever these docs are not.
///
/// A feature's `name` goes in `t.N.features.<name>` and a listed `value` after
/// the `=`, exactly as given. `/v1/search` does not reject names or values it
/// does not know, it finds nothing, and the same is true of a scope an
/// edition lacks, so this is the place to check a query that unexpectedly
/// returns no results.
///
/// The token endpoint (`/v1/editions/{slug}/tokens/{id}`) shows the same
/// features for a single word, which is often the quickest way to find what
/// to ask for: look at a word like the one you want and copy its features.
#[utoipa::path(
    get,
    path = "/v1/features",
    params(FeaturesParams),
    responses(
        (status = 200, description = "Features and scopes of the editions", body = FeaturesResponse),
        (status = 400, description = "Invalid parameters", body = crate::error::ErrorResponse),
        (status = 404, description = "Unknown edition or feature", body = crate::error::ErrorResponse),
        (status = 500, description = "Internal error", body = crate::error::ErrorResponse)
    ),
    tag = "Search"
)]
#[tracing::instrument(skip_all)]
pub async fn get_features(
    State(state): State<Arc<AppState>>,
    Query(params): Query<FeaturesParams>,
) -> Result<Response, AppError> {
    let job_state = Arc::clone(&state);
    state
        .compute
        .run(Cost::Light, move || async move {
            compute::json(&run_features(job_state, params).await?)
        })
        .await
}

async fn run_features(
    state: Arc<AppState>,
    params: FeaturesParams,
) -> Result<FeaturesResponse, AppError> {
    let editions = match params.editions.as_deref().map(str::trim) {
        None | Some("") => state.edition_service.word_level_edition_slugs().await?,
        Some(spec) => {
            let editions = validate_editions(spec)?;
            state
                .edition_service
                .validate_existing_editions(&editions)
                .await?;
            editions
        }
    };
    let limit = params.limit.unwrap_or(50);
    if limit > 1000 {
        return Err(AppError::BadRequest("limit must be 0-1000".into()));
    }
    let feature = params
        .feature
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty());
    let prefix = params
        .prefix
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty());

    let response = state
        .search_service
        .features(&editions, feature, prefix, limit as usize)
        .await?;
    Ok(response)
}
