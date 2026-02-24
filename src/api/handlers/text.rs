use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use utoipa::IntoParams;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{EditionContent, NavigationInfo, RangeInfo, TextResponse};
use crate::models::reference::parse_reference;
use crate::validation::validate_editions;

/// Query parameters for the /v1/text endpoint
#[derive(Deserialize, IntoParams)]
pub struct TextParams {
    /// Reference string like "MAT 5" or "MAT 5:1-10"
    #[serde(rename = "ref")]
    #[param(rename = "ref", example = "MAT 5:1-10")]
    pub reference: String,
    /// Comma-separated list of edition slugs
    #[param(example = "bible.sblgnt,bible.net")]
    pub editions: String,
}

/// Fetch parallel text for multiple editions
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
    // Validate inputs
    let editions = validate_editions(&params.editions)?;
    let reference = parse_reference(&params.reference)?;

    // Fetch text using the text service
    let rows = state.text_service.get_text(&editions, &reference).await?;

    if rows.is_empty() {
        return Err(AppError::NotFound(format!(
            "No content found for reference '{}' in the requested editions",
            params.reference
        )));
    }

    // Determine driver edition (first edition in user's order that has content)
    let driver_edition = editions
        .iter()
        .find(|e| rows.iter().any(|r| &r.edition_slug == *e))
        .cloned();

    // Calculate navigation using the driver edition
    let navigation = if let Some(ref driver) = driver_edition {
        state
            .text_service
            .calculate_navigation(&reference, driver)
            .await
            .unwrap_or(NavigationInfo {
                prev: None,
                next: None,
            })
    } else {
        NavigationInfo {
            prev: None,
            next: None,
        }
    };

    // Group results by master_ref_start to create aligned rows
    let mut grouped: HashMap<Vec<u32>, Vec<_>> = HashMap::new();
    for row in rows {
        grouped
            .entry(row.master_ref_start.clone())
            .or_default()
            .push(row);
    }

    // Convert to response format, maintaining order by driver's sort_order
    let mut result_rows: Vec<_> = grouped.into_iter().collect();
    result_rows.sort_by_key(|(_, v)| v.first().map(|r| r.sort_order).unwrap_or(0));

    let rows: Vec<Vec<EditionContent>> = result_rows
        .into_iter()
        .map(|(_, mut units)| {
            // Sort units by the user's requested edition order
            units.sort_by_key(|u| {
                editions
                    .iter()
                    .position(|e| e == &u.edition_slug)
                    .unwrap_or(usize::MAX)
            });
            units
                .into_iter()
                .map(|u| EditionContent {
                    edition: u.edition_slug,
                    display_ref: parse_display_ref(&u.ref_display_label),
                    content_type: u.segment_type, // Maps to "type" in JSON via serde rename
                    content_html: u.content_html,
                    content_json: u.content_json.and_then(|s| serde_json::from_str(&s).ok()),
                })
                .collect()
        })
        .collect();

    tracing::info!(
        event = "text_view",
        editions = ?editions,
        book_id = reference.book_id,
        book_name = %reference.book_name,
        start_chapter = reference.start_chapter,
        end_chapter = reference.end_chapter,
        row_count = rows.len(),
        "Text viewed"
    );

    Ok(Json(TextResponse {
        range: RangeInfo {
            start: reference.format_start(),
            end: reference.format_end(),
        },
        navigation,
        rows,
    }))
}

/// Parse the display reference label into components
fn parse_display_ref(label: &str) -> Vec<String> {
    label.split_whitespace().map(String::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_display_ref() {
        let result = parse_display_ref("Matthew 5:3");
        assert_eq!(result, vec!["Matthew", "5:3"]);
    }

    #[test]
    fn test_parse_display_ref_with_number() {
        let result = parse_display_ref("1 Corinthians 13:4");
        assert_eq!(result, vec!["1", "Corinthians", "13:4"]);
    }
}
