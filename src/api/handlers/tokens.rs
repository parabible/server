use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde::Deserialize;
use std::sync::Arc;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{Feature, LexiconEntryRef, ParentToken, TokenResponse};
use crate::validation::validate_editions;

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
        (status = 500, description = "Internal error", body = crate::error::ErrorResponse)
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
    let (token_id, surface, lexeme, gloss, features) =
        if let Some(detail) = state.artifacts.docs.token(&slug, token_id) {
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
            // Features are ordered by key, as they always have been. Feature order
            // is observable in the response, so keep it rather than emit them in
            // the artifact's column order.
            features.sort_by(|a, b| a.key.cmp(&b.key));
            (detail.token_id, detail.surface, lexeme, gloss, features)
        } else {
            return Err(AppError::NotFound(format!(
                "Token {} not found in {}",
                token_id, slug
            )));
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

        let map_ref = |r: crate::models::rows::LexiconEntryRefRow| LexiconEntryRef {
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
    let a = &state.artifacts;
    let parents = a.docs.token_number(&slug, token_id).and_then(|token| {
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
