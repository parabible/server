use axum::{
    extract::{Path, State},
    Json,
};
use serde_json::Value;
use std::sync::Arc;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{Feature, TokenResponse};
use crate::validation::escape_sql_string;

/// Check if a field should be excluded from features
fn is_excluded_field(key: &str) -> bool {
    // Exclude internal/structural fields
    key.ends_with("_node_id")
        || matches!(
            key,
            "edition_slug" | "token_id" | "ref_path" | "surface_text" | "lexeme" | "gloss"
        )
}

/// Get morphological data for a specific token
#[utoipa::path(
    get,
    path = "/v1/editions/{slug}/tokens/{token_id}",
    params(
        ("slug" = String, Path, description = "Edition slug (e.g., bible.sblgnt)"),
        ("token_id" = u64, Path, description = "Token ID")
    ),
    responses(
        (status = 200, description = "Token morphological data", body = TokenResponse),
        (status = 404, description = "Token not found", body = crate::error::ErrorResponse),
        (status = 500, description = "Database error", body = crate::error::ErrorResponse)
    ),
    tag = "Text"
)]
pub async fn get_token(
    State(state): State<Arc<AppState>>,
    Path((slug, token_id)): Path<(String, u64)>,
) -> Result<Json<TokenResponse>, AppError> {
    let sql = format!(
        "SELECT * FROM tokens WHERE edition_slug = '{}' AND token_id = {} LIMIT 1",
        escape_sql_string(&slug),
        token_id
    );

    // Use fetch_bytes with JSONEachRow format for dynamic column handling
    let mut cursor = state.db.query(&sql).fetch_bytes("JSONEachRow")?;
    let bytes = cursor.collect().await?;

    if bytes.is_empty() {
        return Err(AppError::NotFound(format!(
            "Token {} not found in {}",
            token_id, slug
        )));
    }

    // Parse the JSON response
    let body = String::from_utf8_lossy(&bytes);
    let row: Value = serde_json::from_str(&body)
        .map_err(|e| AppError::Internal(format!("Failed to parse JSON: {}", e)))?;

    let obj = row
        .as_object()
        .ok_or_else(|| AppError::Internal("Expected JSON object".into()))?;

    // Extract required fields
    let token_id = obj
        .get("token_id")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| AppError::Internal("Missing token_id".into()))?;

    let surface = obj
        .get("surface_text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let lexeme = obj
        .get("lexeme")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from);

    let gloss = obj
        .get("gloss")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from);

    // Build features from all non-excluded, non-empty string fields
    let features: Vec<Feature> = obj
        .iter()
        .filter(|(key, _)| !is_excluded_field(key))
        .filter_map(|(key, value)| {
            value
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|v| Feature {
                    key: key.clone(),
                    value: v.to_string(),
                })
        })
        .collect();

    Ok(Json(TokenResponse {
        token_id,
        surface,
        lexeme,
        gloss,
        features,
    }))
}
