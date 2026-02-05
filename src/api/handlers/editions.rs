use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use std::sync::Arc;
use utoipa::IntoParams;

use crate::api::state::AppState;
use crate::db::models::TextualEditionRow;
use crate::error::AppError;
use crate::models::domain::{Edition, EditionUrl, EditionsResponse};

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
        (status = 500, description = "Database error", body = crate::error::ErrorResponse)
    ),
    tag = "Metadata"
)]
pub async fn get_editions(
    State(state): State<Arc<AppState>>,
    Query(params): Query<EditionsParams>,
) -> Result<Json<EditionsResponse>, AppError> {
    // Build query with optional filters
    // Cast reading_direction from Enum8 to String for deserialization
    let mut query = String::from(
        "SELECT edition_slug, title, shortname, description, language, \
         CAST(reading_direction AS String) AS reading_direction, \
         license, copyright_holders, url_labels, url_urls, ref_delimiters, spine_edition, \
         corpus, has_word_level_data, has_apparatus, has_syntax_data \
         FROM textual_editions WHERE 1=1",
    );

    if let Some(ref corpus) = params.corpus {
        query.push_str(&format!(" AND corpus = '{}'", corpus));
    }
    if let Some(ref language) = params.language {
        query.push_str(&format!(" AND language = '{}'", language));
    }
    query.push_str(" ORDER BY edition_slug");

    let rows: Vec<TextualEditionRow> = state.db.query(&query).fetch_all().await?;

    // Convert rows to Edition structs
    let editions: Vec<Edition> = rows.into_iter().map(|row| row.into()).collect();

    Ok(Json(EditionsResponse { editions }))
}

impl From<TextualEditionRow> for Edition {
    fn from(row: TextualEditionRow) -> Self {
        // Zip url_labels and url_urls into EditionUrl structs
        let urls: Vec<EditionUrl> = row
            .url_labels
            .into_iter()
            .zip(row.url_urls)
            .map(|(label, url)| EditionUrl { label, url })
            .collect();

        Edition {
            slug: row.edition_slug,
            shortname: row.shortname,
            title: row.title,
            description: row.description,
            language: row.language,
            reading_direction: row.reading_direction,
            license: row.license,
            copyright_holders: row.copyright_holders,
            urls,
            corpus: row.corpus,
            has_word_level_data: row.has_word_level_data != 0,
            has_apparatus: row.has_apparatus != 0,
            has_syntax_data: row.has_syntax_data != 0,
        }
    }
}
