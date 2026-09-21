use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{Feature, LexiconEntryRef, ParentToken, TokenResponse};
use crate::validation::{escape_sql_string, validate_editions};

#[derive(Deserialize)]
pub struct TokenParams {
    pub include: Option<String>,
}

/// Check if a field should be excluded from features
fn is_excluded_field(key: &str) -> bool {
    // Exclude internal/structural fields
    key.ends_with("_node_id")
        || matches!(
            key,
            "textual_edition_slug"
                | "token_uuid"
                | "token_id"
                | "verse_id"
                | "text_unit_slug"
                | "surface_text"
                | "lexeme"
                | "gloss"
        )
}

/// The pre-artifact path. Kept until ClickHouse leaves the deployment, so the
/// two can be differenced; it is what `SELECT *` plus JSON decoding costs.
async fn fetch_token_from_db(
    state: &Arc<AppState>,
    slug: &str,
    token_id: u64,
) -> Result<(u64, String, Option<String>, Option<String>, Vec<Feature>), AppError> {
    let sql = format!(
        "SELECT * FROM tokens WHERE textual_edition_slug = '{}' AND token_id = {} LIMIT 1",
        escape_sql_string(slug),
        token_id
    );

    // Use fetch_bytes with JSONEachRow format for dynamic column handling
    let bytes = state.db.query_fetch_bytes(&sql, "JSONEachRow").await?;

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
            value.as_str().filter(|s| !s.is_empty()).map(|v| Feature {
                key: key.clone(),
                value: v.to_string(),
            })
        })
        .collect();

    Ok((token_id, surface, lexeme, gloss, features))
}

/// Get morphological data for a specific token
#[utoipa::path(
    get,
    path = "/v1/editions/{slug}/tokens/{token_id}",
    params(
        ("slug" = String, Path, description = "Edition slug (e.g., bible.sblgnt)"),
        ("token_id" = u64, Path, description = "Token ID"),
        ("include" = Option<String>, Query, description = "Set to 'lexicon' to include slim lexicon entry references")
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
    Query(params): Query<TokenParams>,
) -> Result<Json<TokenResponse>, AppError> {
    let editions = validate_editions(&slug)?;
    if editions.len() != 1 {
        return Err(AppError::BadRequest(
            "Expected exactly one edition slug".into(),
        ));
    }
    let slug = editions
        .first()
        .ok_or_else(|| AppError::BadRequest("No edition specified".into()))?
        .clone();
    state
        .edition_service
        .validate_existing_editions(&editions)
        .await?;

    // Artifact path: one binary search into tokidx.bin and a fixed-width row of
    // feature-value ids, instead of SELECT * plus JSON decoding thirty columns.
    let from_artifacts = state
        .artifacts
        .as_ref()
        .and_then(|a| a.docs.token(&slug, token_id));
    let (token_id, surface, lexeme, gloss, features) = if let Some(detail) = from_artifacts {
        let mut lexeme = None;
        let mut gloss = None;
        let mut features = Vec::new();
        for (key, value) in detail.features {
            match key.as_str() {
                "lexeme" => lexeme = Some(value),
                "gloss" => gloss = Some(value),
                _ if is_excluded_field(&key) => {}
                _ => features.push(Feature { key, value }),
            }
        }
        // The database path iterated a JSON object, which serde orders by key.
        // Feature order is observable in the response, so match it rather than
        // emit them in the artifact's column order.
        features.sort_by(|a, b| a.key.cmp(&b.key));
        (detail.token_id, detail.surface, lexeme, gloss, features)
    } else if state.artifacts.is_some() {
        return Err(AppError::NotFound(format!(
            "Token {} not found in {}",
            token_id, slug
        )));
    } else {
        fetch_token_from_db(&state, &slug, token_id).await?
    };

    // Optionally fetch lexicon entries by token and by lexeme in parallel
    let (lexicon_entries_by_token, lexicon_entries_by_lexeme) = if params.include.as_deref()
        == Some("lexicon")
    {
        let by_token_fut = state
            .lexicon_service
            .get_entries_for_token(&slug, token_id, &[]);
        let by_lexeme_fut = async {
            match &lexeme {
                Some(lex) => state.lexicon_service.get_entries_for_lexeme(lex, &[]).await,
                None => Ok(vec![]),
            }
        };
        let (by_token_rows, by_lexeme_rows) = tokio::try_join!(by_token_fut, by_lexeme_fut)?;

        let map_ref = |r: crate::db::models::LexiconEntryRefRow| LexiconEntryRef {
            lexicon_slug: r.lexicon_slug,
            entry_id: r.entry_id,
            headword: r.headword,
            part_of_speech: r.part_of_speech,
            anchor_id: if r.anchor_id.is_empty() {
                None
            } else {
                Some(r.anchor_id)
            },
            short_def: if r.short_def.is_empty() {
                None
            } else {
                Some(r.short_def)
            },
        };

        let by_token: Vec<LexiconEntryRef> = by_token_rows.into_iter().map(&map_ref).collect();
        let by_lexeme: Vec<LexiconEntryRef> = by_lexeme_rows.into_iter().map(&map_ref).collect();

        (
            if by_token.is_empty() {
                None
            } else {
                Some(by_token)
            },
            if by_lexeme.is_empty() {
                None
            } else {
                Some(by_lexeme)
            },
        )
    } else {
        (None, None)
    };

    // A translation's word renders original-language words; name them, with
    // their lemma and gloss, so a click on "formless" can show תֹּהוּ.
    let parents = state.artifacts.as_ref().and_then(|a| {
        let token = a.docs.token_number(&slug, token_id)?;
        let parents: Vec<ParentToken> = a
            .align
            .parents(token)
            .into_iter()
            .filter_map(|parent| {
                let edition = a.docs.token_edition(parent)?.to_string();
                let local = a.docs.token_local_id(parent)? as u64;
                let detail = a.docs.token_detail(parent, local)?;
                let mut lexeme = None;
                let mut gloss = None;
                for (key, value) in detail.features {
                    match key.as_str() {
                        "lexeme" => lexeme = Some(value),
                        "gloss" => gloss = Some(value),
                        _ => {}
                    }
                }
                Some(ParentToken {
                    edition,
                    token_id: local,
                    surface: detail.surface,
                    lexeme,
                    gloss,
                })
            })
            .collect();
        (!parents.is_empty()).then_some(parents)
    });

    Ok(Json(TokenResponse {
        token_id,
        surface,
        lexeme,
        gloss,
        features,
        lexicon_entries_by_token,
        lexicon_entries_by_lexeme,
        parents,
    }))
}
