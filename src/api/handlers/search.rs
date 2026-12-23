use axum::{
    extract::{Query, State},
    response::Response,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;
use utoipa::IntoParams;

use crate::api::compute::{self, Cost};
use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::SearchResponse;
use crate::models::reference::parse_range_filter;
use crate::models::search::{parse_search_terms, SearchScope};
use crate::validation::{validate_edition_filter, validate_editions, validate_pagination};

#[derive(Deserialize, IntoParams)]
pub struct SearchParams {
    /// Editions to show each result in, comma-separated (slugs from
    /// `/v1/editions`). The first orders the results and gives their
    /// references. Also the editions searched, unless `searchEditions` says
    /// otherwise.
    #[param(example = "bible.sblgnt")]
    pub editions: String,
    /// Editions to search in, when they differ from `editions`: a
    /// comma-separated list, or `all` for every edition with word-level data.
    /// A row whose matches all come from editions that are not displayed has
    /// no highlights, and names them in `hidden_match_editions`.
    #[param(example = "bible.sblgnt")]
    #[serde(default)]
    #[serde(rename = "searchEditions")]
    #[param(rename = "searchEditions")]
    pub search_editions: Option<String>,
    /// Where to search, comma-separated: corpus ids and book codes from
    /// `/v1/corpora` (`nt`, `ROM`), chapters (`ROM 3`) or passages
    /// (`ROM 3:21-26`). Everywhere when omitted.
    #[param(example = "nt")]
    #[serde(default)]
    pub range: Option<String>,
    /// The unit all the terms must fall within. `parallel` (the default) and
    /// `verse` work in every edition; `phrase`, `clause` and `sentence` only
    /// in editions with syntax data (see `/v1/features`), and find nothing
    /// in the others.
    #[serde(default)]
    pub scope: SearchScope,
    /// Page of results, from 0.
    #[serde(default)]
    pub page: u32,
    /// Results per page, 1-100 (default 10).
    #[serde(default = "default_page_size")]
    #[serde(rename = "pageSize")]
    #[param(rename = "pageSize")]
    pub page_size: u32,
    /// The search terms, each its own query parameter: `t.0.features.<name>=<value>`,
    /// `t.1.features.<name>=<value>`, `t.1.inverted=true`, ... See the
    /// description above for the full grammar. At least one is required.
    #[serde(flatten)]
    #[param(inline, rename = "terms", example = json!({"t.0.features.lexeme_base": "λογος"}))]
    pub other: HashMap<String, String>,
}

fn default_page_size() -> u32 {
    10
}

/// Find passages where words with the features you describe occur together
///
/// ## Terms
///
/// A search is a set of numbered **terms**, each describing one word:
///
/// ```text
/// t.0.features.<name>=<value>
/// ```
///
/// Several features on one term must all hold of the same word, so
/// `t.0.features.tense=aor&t.0.features.mood=impv` is one aorist imperative.
/// Several terms must all occur within one `scope` (a verse, by default), as
/// different words: two terms asking for a noun need two nouns. A term with
/// `t.N.inverted=true` turns this around: the scope must contain no word like
/// it. Terms are numbered from 0; the numbers only group parameters.
///
/// ## Finding names and values
///
/// The names and values a term can use come from the data and differ by
/// edition and language: Hebrew verbs have a `stem`, Greek verbs a `tense`.
/// Don't guess them. A feature name the data does not have is refused with
/// a 400 and the code `UNKNOWN_FEATURE`, but **a value the data does not
/// have is not an error: the search simply finds nothing.** Look them up:
///
/// - `GET /v1/features?editions=<slug>` lists every feature the edition's
///   words carry and its values, most frequent first, with counts, and the
///   scopes the edition supports. Add `feature=<name>&prefix=<start>` to
///   look up values of an open-ended feature such as a lemma or gloss.
/// - `GET /v1/editions/{slug}/tokens/{id}` shows one word's features. Every
///   word in a result has an `id`, so find a word like the one you want and
///   copy its features.
/// - `GET /v1/lexemes?prefix=<start>` finds lemmas, ignoring accents and
///   vowel points. A row's `base` is the value for `lexeme_base`, which
///   matches the lemma in every Greek or every Hebrew edition alike. Use this
///   rather than typing a lemma: lemma values carry details (a Hebrew shin
///   dot, say) that are easy to get wrong.
///
/// ## Surface forms
///
/// `t.N.features.surface=<form>` matches words by their spelling in the text,
/// ignoring case, punctuation and cantillation. It is the one feature that
/// works in every edition, including translations that have no other
/// word-level data.
///
/// ## Alignment
///
/// A term can also require its word to be translated, or not, by a word like
/// another. `t.N.aligned.<name>=<value>` describes that partner word with the
/// same names and values as `features`, and `t.N.aligned.edition=<slug,...>`
/// limits which editions it may come from (any aligned edition by default).
/// `t.N.unaligned.*` takes the same parameters and means the opposite.
/// Partner words are highlighted too, and an undisplayed edition they come
/// from is named in `hidden_match_editions`.
///
/// ## Results
///
/// Each result row is one passage: matching scopes that cover the same
/// verses are combined into one row. `total_results` and the pages count
/// rows. A row holds the passage in each of `editions`. In editions given as
/// a word list (`content_json`), each word has an `id` (for the token
/// endpoint), and matched words have `"temp": "hot"`. With a scope smaller
/// than a verse, the rest of the matching scope has `"temp": "warm"`.
/// Editions given as HTML (`content_html`) mark matched words with the
/// class `hot`.
///
/// ## Examples
///
/// Feature names and values here were current when written; check them
/// against `/v1/features` before relying on them.
///
/// - Every verse with λόγος in the SBLGNT:
///   `editions=bible.sblgnt&t.0.features.lexeme_base=λογος`
/// - Aorist imperatives in Romans:
///   `editions=bible.sblgnt&range=ROM&t.0.features.tense=aor&t.0.features.mood=impv`
/// - Clauses with both πίστις and δικαιοσύνη:
///   `editions=bible.sblgnt&scope=clause&t.0.features.lexeme_base=πιστις&t.1.features.lexeme_base=δικαιοσυνη`
/// - Clauses in Genesis where אמר (as a wayyiqtol) has no explicit subject:
///   `editions=bible.bhsa&range=GEN&scope=clause&t.0.features.lexeme_base=אמר&t.0.features.verbal_form=wayq&t.1.features.phrase_function=Subj&t.1.inverted=true`
/// - Search the Greek and show the English:
///   `editions=bible.bsb&searchEditions=bible.sblgnt&t.0.features.lexeme_base=λογος`
/// - A word in a translation:
///   `editions=bible.bsb&t.0.features.surface=grace`
/// - Where the Septuagint renders שׁמע with ἀκούω:
///   `editions=bible.bhsa&t.0.features.lexeme_base=שׁמע&t.0.aligned.lexeme_base=ακουω&t.0.aligned.edition=bible.rahlfs_lxx`
#[utoipa::path(
    get,
    path = "/v1/search",
    params(SearchParams),
    responses(
        (status = 200, description = "Search results", body = SearchResponse),
        (status = 400, description = "Invalid search parameters; `UNKNOWN_FEATURE` when a term names a feature the data does not have", body = crate::error::ErrorResponse),
        (status = 500, description = "Internal error", body = crate::error::ErrorResponse)
    ),
    tag = "Search"
)]
#[tracing::instrument(skip_all, fields(editions = %params.editions, scope = ?params.scope))]
pub async fn search(
    State(state): State<Arc<AppState>>,
    Query(params): Query<SearchParams>,
) -> Result<Response, AppError> {
    let cost = search_cost(&params);
    let job_state = Arc::clone(&state);
    state
        .compute
        .run(cost, move || async move {
            compute::json(&run_search(job_state, params).await?)
        })
        .await
}

/// A search over every edition, or one that walks the alignment, reads
/// several times the postings of an ordinary one: half a second or more.
fn search_cost(params: &SearchParams) -> Cost {
    let everywhere = params
        .search_editions
        .as_deref()
        .is_some_and(|spec| spec.trim().eq_ignore_ascii_case("all"));
    let aligned = params.other.keys().any(|key| {
        key.starts_with("t.") && (key.contains(".aligned.") || key.contains(".unaligned."))
    });
    if everywhere || aligned {
        Cost::Heavy
    } else {
        Cost::Light
    }
}

pub(crate) async fn run_search(
    state: Arc<AppState>,
    params: SearchParams,
) -> Result<SearchResponse, AppError> {
    let editions = validate_editions(&params.editions)?;
    state
        .edition_service
        .validate_existing_editions(&editions)
        .await?;
    let primary_edition = editions
        .first()
        .ok_or_else(|| AppError::BadRequest("No editions specified".into()))?;

    // Display editions lead the search set so that, when two editions tie on
    // position, the displayed one is the row's search_edition.
    let search_editions: Vec<String> = match params.search_editions.as_deref().map(str::trim) {
        None | Some("") => editions.clone(),
        Some(spec) if spec.eq_ignore_ascii_case("all") => {
            let mut set = editions.clone();
            for slug in state.edition_service.word_level_edition_slugs().await? {
                if !set.contains(&slug) {
                    set.push(slug);
                }
            }
            set
        }
        Some(spec) => {
            let listed = validate_edition_filter(spec)?;
            state
                .edition_service
                .validate_existing_editions(&listed)
                .await?;
            let mut set: Vec<String> = editions
                .iter()
                .filter(|e| listed.contains(e))
                .cloned()
                .collect();
            for slug in listed {
                if !set.contains(&slug) {
                    set.push(slug);
                }
            }
            set
        }
    };

    let range_filter = match &params.range {
        Some(range) => Some(parse_range_filter(range)?),
        None => None,
    };

    let terms = parse_search_terms(&params.other)?;
    if terms.is_empty() {
        return Err(AppError::BadRequest("No search terms provided".into()));
    }
    state.search_service.check_feature_names(&terms).await?;
    // A partner edition is validated like a searched one; it need not be
    // searched or displayed, since the partner is reached through alignment.
    let partner_editions: Vec<String> = terms
        .iter()
        .flat_map(|term| term.aligned.iter().chain(term.unaligned.iter()))
        .flat_map(|spec| spec.editions.iter().cloned())
        .collect();
    if !partner_editions.is_empty() {
        state
            .edition_service
            .validate_existing_editions(&partner_editions)
            .await?;
    }

    // Preserve the dashboard field only when detailed logging is requested.
    let terms_json = tracing::enabled!(tracing::Level::DEBUG).then(|| {
        let features: Vec<_> = terms.iter().map(|term| &term.features).collect();
        serde_json::to_string(&features).unwrap_or_default()
    });
    let term_count = terms.len();
    let (page, page_size) = validate_pagination(params.page, params.page_size)?;

    let range = match &range_filter {
        Some(filter) => {
            let started = Instant::now();
            let mask = state
                .search_service
                .range_text_unit_mask(&search_editions, filter)
                .await?;
            tracing::debug!(
                event = "search_range_mask",
                edition_count = search_editions.len(),
                elapsed_us = started.elapsed().as_micros(),
                "Resolved search range"
            );
            Some(mask)
        }
        None => None,
    };

    let (hits, total) = state
        .search_service
        .search(
            params.scope,
            terms,
            &search_editions,
            primary_edition,
            range,
            page,
            page_size,
        )
        .await?;

    let results = state
        .text_service
        .build_search_result_rows(&editions, primary_edition, &hits)
        .await?;

    tracing::info!(
        event = "search",
        editions = ?editions,
        search_editions = ?search_editions,
        primary_edition = %primary_edition,
        scope = ?params.scope,
        term_count = term_count,
        search_terms = terms_json.as_deref(),
        range = ?params.range,
        result_count = total,
        page = page,
        "Search executed"
    );

    Ok(SearchResponse {
        total_results: total,
        page,
        page_size,
        results,
    })
}
