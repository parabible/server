use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use std::sync::Arc;
use utoipa::IntoParams;

use crate::api::state::AppState;
use crate::db::models::EditionSlugRow;
use crate::error::AppError;
use crate::models::domain::{Edition, EditionsResponse};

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
    // Query distinct editions from text_units
    let rows: Vec<EditionSlugRow> = state
        .db
        .query("SELECT DISTINCT edition_slug FROM text_units ORDER BY edition_slug")
        .fetch_all()
        .await?;

    // Map to Edition structs, applying filters
    let editions: Vec<Edition> = rows
        .into_iter()
        .filter_map(|row| parse_edition_slug(&row.edition_slug))
        .filter(|e| {
            let corpus_match = params
                .corpus
                .as_ref()
                .map_or(true, |c| e.slug.starts_with(&c.to_lowercase()));
            let language_match = params
                .language
                .as_ref()
                .map_or(true, |l| e.language.eq_ignore_ascii_case(l));
            corpus_match && language_match
        })
        .collect();

    Ok(Json(EditionsResponse { editions }))
}

fn parse_edition_slug(slug: &str) -> Option<Edition> {
    // Parse "bible.sblgnt" -> corpus=bible, shortname=sblgnt
    let parts: Vec<&str> = slug.splitn(2, '.').collect();
    if parts.len() != 2 {
        return None;
    }

    let _corpus = parts[0];
    let name = parts[1];

    Some(Edition {
        slug: slug.to_string(),
        shortname: name.to_uppercase(),
        title: format_title(name),
        language: infer_language(name),
        license: None,
    })
}

fn format_title(name: &str) -> String {
    match name.to_lowercase().as_str() {
        "sblgnt" => "SBL Greek New Testament".into(),
        "na28" => "Nestle-Aland 28th Edition".into(),
        "bhsa" => "Biblia Hebraica Stuttgartensia Amstelodamensis".into(),
        "rahlfs_lxx" | "lxx" => "Rahlfs Septuagint".into(),
        "net" => "New English Translation".into(),
        "niv" => "New International Version".into(),
        "esv" => "English Standard Version".into(),
        "kjv" => "King James Version".into(),
        "nrsv" => "New Revised Standard Version".into(),
        "ult" => "unfoldingWord Literal Text".into(),
        "ust" => "unfoldingWord Simplified Text".into(),
        "grc" => "Greek Text".into(),
        other => other.to_uppercase(),
    }
}

fn infer_language(name: &str) -> String {
    match name.to_lowercase().as_str() {
        "sblgnt" | "na28" | "grc" => "grc".into(),
        "bhsa" => "hbo".into(),
        "rahlfs_lxx" | "lxx" => "grc".into(),
        "net" | "niv" | "esv" | "kjv" | "nrsv" | "ult" | "ust" => "eng".into(),
        _ => "unknown".into(),
    }
}
