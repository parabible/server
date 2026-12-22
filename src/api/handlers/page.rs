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
use crate::models::domain::PageResponse;
use crate::models::reference::parse_reference;
use crate::validation::validate_editions;

#[derive(Deserialize, IntoParams)]
pub struct PageParams {
    /// The edition to read. `has_page` in `/v1/editions` marks the
    /// editions that can be read this way.
    #[param(example = "bible.bsb")]
    pub edition: String,
    /// A chapter, or any verse or range within it; the answer is the whole
    /// chapter. Read in another edition's numbering (`scheme`), a chapter is
    /// this edition's text of it, which can be part of one of this edition's
    /// chapters (`from_verse`, `to_verse`) or several of them (`chapters`).
    #[serde(rename = "ref")]
    #[param(rename = "ref", example = "PSA 23")]
    pub reference: String,
    /// Read `ref` in this edition's numbering instead of the page's own,
    /// as `/v1/text` does: `edition=bible.rahlfs_lxx&ref=PSA 23&scheme=bible.bsb`
    /// is the Septuagint's Psalm 22. `verse` in the answer is then the verse
    /// meant as the page numbers it.
    #[param(example = "bible.bsb")]
    pub scheme: Option<String>,
}

/// One chapter of one edition, as the edition has it: its page.
///
/// `/v1/text` lays editions side by side in rows, and a row holds only what
/// lines up. This is the edition read alone: its paragraphs and poetry lines
/// at their levels, its headings of every rank, its notes in place.
///
/// A chapter of another numbering (`scheme`) is the passage it names, as this
/// edition has it, which need not be one of this edition's chapters:
/// Whiston's `Ant 18.3` is sections 55-84 of the Greek's book 18 (`from_verse`,
/// `to_verse`), his `Life 12` the Greek's sections 62-67, each a chapter
/// (`chapters`). Part of a chapter is cut at verse markers and keeps the
/// chapter's node and its paragraphs.
///
/// The chapter is [USJ](https://docs.usfm.bible/usfm/latest/usj/index.html),
/// the JSON form of USFM, with two additions made the way USFM provides for:
///
/// - Every word is a `w` character span carrying `x-w`, its token id in the
///   edition (what `/v1/editions/{slug}/tokens/{id}` takes), and `x-h`, the
///   coordinates of the original-language words it is aligned to. They are
///   the `data-w` and `data-h` of the same word in `/v1/text`.
/// - `zunit-s` and `zunit-e` milestones bracket each alignable unit, with the
///   unit's slug as `sid` / `eid`: the text between them is one row of the
///   parallel view.
///
/// `navigation` names the chapters before and after, across books, in the
/// edition's own numbering; for part of a chapter, that chapter.
#[utoipa::path(
    get,
    path = "/v1/page",
    params(PageParams),
    responses(
        (status = 200, description = "The chapter as a USJ document", body = PageResponse),
        (status = 400, description = "Invalid reference or edition", body = crate::error::ErrorResponse),
        (status = 404, description = "The edition has no page, or lacks the chapter", body = crate::error::ErrorResponse),
        (status = 500, description = "Internal error", body = crate::error::ErrorResponse)
    ),
    tag = "Text"
)]
#[tracing::instrument(skip_all, fields(edition = %params.edition, reference = %params.reference))]
pub async fn get_page(
    State(state): State<Arc<AppState>>,
    Query(params): Query<PageParams>,
) -> Result<Response, AppError> {
    let job_state = Arc::clone(&state);
    state
        .compute
        .run(Cost::Light, move || async move {
            compute::json(&run_page(job_state, params).await?)
        })
        .await
}

pub(crate) async fn run_page(
    state: Arc<AppState>,
    params: PageParams,
) -> Result<PageResponse, AppError> {
    let editions = validate_editions(&params.edition)?;
    let [edition] = &editions[..] else {
        return Err(AppError::BadRequest(
            "A page is one edition's; give exactly one".into(),
        ));
    };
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
    let response = state
        .document_service
        .chapter(
            &state.text_service,
            edition,
            &reference,
            params.scheme.as_deref(),
        )
        .await?;

    tracing::info!(
        event = "page_view",
        edition = %edition,
        reference = %response.reference,
        "Page viewed"
    );

    Ok(response)
}
