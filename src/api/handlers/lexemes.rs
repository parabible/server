use axum::{
    extract::{Path, Query, State},
    response::Response,
};
use serde::Deserialize;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;
use utoipa::IntoParams;

use crate::api::compute::{self, Cost};
use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{LexemeProfileResponse, LexemeSuggestion, LexiconEntryRef};
use crate::models::reference::parse_range_filter;
use crate::services::{infer_language, CollocationWindow, DistributionLevel, ProfileSections};
use crate::validation::validate_edition_filter;

#[derive(Deserialize, IntoParams)]
pub struct LexemeProfileParams {
    /// `grc` or `hbo`. Inferred from the lexeme's script when omitted.
    #[param(example = "grc")]
    pub language: Option<String>,
    /// Restrict the profile to a range, in the same vocabulary `/v1/search`
    /// accepts: corpora (`nt`), books (`ROM,GAL`), chapters (`ROM 1-8`).
    /// Whole-population figures in the summary are unaffected.
    #[param(example = "JDG")]
    pub range: Option<String>,
    /// Comma-separated editions to stand for the language, replacing the
    /// default of every word-level edition except variant texts.
    #[param(example = "bible.rahlfs_lxx,bible.rahlfs_lxx.jdg_a")]
    pub witnesses: Option<String>,
    /// Comma-separated sections: summary, distribution, morphology, paradigm,
    /// collocations, related, renderings, equivalents, lexicon, forms. Default is all but `forms`.
    #[param(example = "summary,distribution")]
    pub include: Option<String>,
    /// Distribution depth: corpus, book, or chapter (default).
    #[param(example = "book")]
    pub by: Option<String>,
    /// Comma-separated features to cross-tabulate, at most three
    /// (`stem,tense`). Omitted unless given.
    #[param(example = "case,number")]
    pub facet: Option<String>,
    /// Collocation window, one of the search scopes: phrase, clause (default),
    /// sentence, verse. Only witnesses with data at that level are aggregated.
    #[param(example = "verse")]
    pub window: Option<String>,
    /// Maximum collocates returned (1-100, default 30).
    pub limit: Option<u32>,
}

fn csv_list(spec: Option<&str>) -> Vec<String> {
    spec.unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

#[derive(Deserialize, IntoParams)]
pub struct LexemeSuggestParams {
    /// What the reader has typed. Matched against the base lemma, and against
    /// its diacritic-blind form, so λογος finds λόγος and אלהים finds אֱלֹהִים.
    #[param(example = "λογ")]
    pub prefix: String,
    /// `grc` or `hbo`. Both when omitted.
    #[param(example = "grc")]
    pub language: Option<String>,
    /// Maximum rows (1-50, default 20).
    pub limit: Option<u32>,
}

/// Lemmas beginning with a prefix, for a type-ahead
///
/// A row is a base lemma: the value a `lexeme_base` search term wants, which
/// matches every homograph under it. Where a base covers more than one, the
/// homographs come with it, each with the gloss that tells it apart and the
/// `lexeme_normalized` key that asks for it alone.
#[utoipa::path(
    get,
    path = "/v1/lexemes",
    params(LexemeSuggestParams),
    responses(
        (status = 200, description = "Matching lemmas, most frequent first", body = [LexemeSuggestion]),
        (status = 400, description = "Invalid parameters", body = crate::error::ErrorResponse),
        (status = 500, description = "Internal error", body = crate::error::ErrorResponse)
    ),
    tag = "Lexicon"
)]
#[tracing::instrument(skip_all, fields(prefix = %params.prefix))]
pub async fn suggest_lexemes(
    State(state): State<Arc<AppState>>,
    Query(params): Query<LexemeSuggestParams>,
) -> Result<Response, AppError> {
    let job_state = Arc::clone(&state);
    state
        .compute
        .run(Cost::Light, move || async move {
            compute::json(&run_suggest(job_state, params).await?)
        })
        .await
}

async fn run_suggest(
    state: Arc<AppState>,
    params: LexemeSuggestParams,
) -> Result<Vec<LexemeSuggestion>, AppError> {
    let prefix = params.prefix.trim();
    if prefix.is_empty() || prefix.chars().count() > 100 {
        return Err(AppError::BadRequest(
            "prefix must be 1-100 characters".into(),
        ));
    }
    let language = match params.language.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(lang) => {
            let lang = lang.to_ascii_lowercase();
            if lang != "grc" && lang != "hbo" {
                return Err(AppError::BadRequest("language must be grc or hbo".into()));
            }
            Some(lang)
        }
    };
    let limit = params.limit.unwrap_or(20).clamp(1, 50) as usize;

    let index = state.search_service.index().await?;
    let rows = state
        .lexeme_service
        .suggest(index, prefix, language.as_deref(), limit)
        .await?;
    Ok(rows)
}

/// Usage profile of a lexeme across the texts in its language
#[utoipa::path(
    get,
    path = "/v1/lexemes/{lexeme}",
    params(
        ("lexeme" = String, Path, description = "Lexeme as the sources spell it (or its normalized form), URL-encoded", example = "λόγος"),
        LexemeProfileParams
    ),
    responses(
        (status = 200, description = "Lexeme usage profile", body = LexemeProfileResponse),
        (status = 400, description = "Invalid parameters", body = crate::error::ErrorResponse),
        (status = 404, description = "Lexeme not found in the population", body = crate::error::ErrorResponse),
        (status = 500, description = "Internal error", body = crate::error::ErrorResponse)
    ),
    tag = "Lexicon"
)]
#[tracing::instrument(skip_all, fields(lexeme = %lexeme))]
pub async fn get_lexeme_profile(
    State(state): State<Arc<AppState>>,
    Path(lexeme): Path<String>,
    Query(params): Query<LexemeProfileParams>,
) -> Result<Response, AppError> {
    let job_state = Arc::clone(&state);
    state
        .compute
        .run(Cost::Heavy, move || async move {
            compute::json(&run_profile(job_state, lexeme, params).await?)
        })
        .await
}

async fn run_profile(
    state: Arc<AppState>,
    lexeme: String,
    params: LexemeProfileParams,
) -> Result<LexemeProfileResponse, AppError> {
    let lexeme = lexeme.trim();
    if lexeme.is_empty() || lexeme.chars().count() > 100 {
        return Err(AppError::BadRequest(
            "Lexeme must be 1-100 characters".into(),
        ));
    }

    let language = match params.language.as_deref().map(str::trim) {
        Some(lang) if !lang.is_empty() => lang.to_ascii_lowercase(),
        _ => infer_language(lexeme)
            .ok_or_else(|| {
                AppError::BadRequest(
                    "Could not infer the language from the lexeme's script; pass `language`".into(),
                )
            })?
            .to_string(),
    };

    let sections = match params.include.as_deref().map(str::trim) {
        None | Some("") => ProfileSections::all(),
        Some(spec) => ProfileSections::parse(spec)?,
    };
    let window = CollocationWindow::parse(params.window.as_deref().unwrap_or("clause"))?;
    let level = DistributionLevel::parse(params.by.as_deref().unwrap_or("chapter"))?;
    let limit = params.limit.unwrap_or(30).clamp(1, 100) as usize;
    let facet_features = csv_list(params.facet.as_deref());

    let witnesses = match params.witnesses.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(spec) => {
            let listed = validate_edition_filter(spec)?;
            state
                .edition_service
                .validate_existing_editions(&listed)
                .await?;
            Some(listed)
        }
    };

    let started = Instant::now();
    let index = state.search_service.index().await?;
    let population = state
        .lexeme_service
        .resolve_population(index.clone(), &language, witnesses.as_deref())
        .await?;

    let range_mask = match params.range.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(range) => {
            let filter = parse_range_filter(range)?;
            Some((
                range,
                state
                    .search_service
                    .range_text_unit_mask(&population.witnesses, &filter)
                    .await?,
            ))
        }
    };

    let mut profile = state
        .lexeme_service
        .profile(
            index,
            &population,
            lexeme,
            range_mask.as_ref().map(|(label, mask)| (*label, mask)),
            sections,
            window,
            limit,
            level,
            &facet_features,
        )
        .await?;

    if sections.lexicon {
        // Entries for every counted spelling, deduplicated: the SBLGNT and LXX
        // spellings of one word usually reach the same entry.
        let mut seen: HashSet<(String, u32, String)> = HashSet::new();
        let mut entries: Vec<LexiconEntryRef> = Vec::new();
        let mut spellings: Vec<&str> = profile
            .spellings
            .iter()
            .map(|s| s.lexeme.as_str())
            .collect();
        spellings.sort_unstable();
        spellings.dedup();
        for spelling in spellings {
            for row in state
                .lexicon_service
                .get_entries_for_lexeme(spelling, &[])
                .await?
            {
                if !seen.insert((
                    row.lexicon_slug.clone(),
                    row.entry_id,
                    row.anchor_id.clone(),
                )) {
                    continue;
                }
                entries.push(LexiconEntryRef {
                    lexicon_slug: row.lexicon_slug,
                    entry_id: row.entry_id,
                    headword: row.headword,
                    part_of_speech: row.part_of_speech,
                    anchor_id: (!row.anchor_id.is_empty()).then_some(row.anchor_id),
                    short_def: (!row.short_def.is_empty()).then_some(row.short_def),
                });
            }
        }
        entries.sort_by(|a, b| {
            a.lexicon_slug
                .cmp(&b.lexicon_slug)
                .then(a.entry_id.cmp(&b.entry_id))
        });
        profile.lexicon_entries = Some(entries);
    }

    tracing::info!(
        event = "lexeme_profile",
        lexeme = %lexeme,
        language = %language,
        witnesses = ?population.witnesses,
        range = ?params.range,
        occurrences = profile.summary.as_ref().map(|s| s.occurrences),
        elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
        "Lexeme profile built"
    );

    Ok(profile)
}
