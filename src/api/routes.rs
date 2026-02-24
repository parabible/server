use axum::{routing::get, Router};
use std::sync::Arc;
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;

use crate::api::handlers;
use crate::api::state::AppState;
use crate::error::ErrorResponse;
use crate::models::domain::{
    Book, CorporaResponse, Corpus, Edition, EditionContent, EditionsResponse, Feature,
    LexiconEntry, LexiconEntryRef, LexiconHeadword, LexiconHeadwordsResponse, LexiconEntryResponse, LexiconEntriesResponse, LexiconsResponse,
    NoteResponse, RangeInfo, SearchResponse, TextResponse, TokenResponse,
};
use crate::models::search::SearchScope;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Parabible API",
        version = "0.1.0",
        description = "API for accessing biblical texts, parallel editions, and morphological search"
    ),
    paths(
        handlers::health::health,
        handlers::corpora::get_corpora,
        handlers::editions::get_editions,
        handlers::text::get_text,
        handlers::tokens::get_token,
        handlers::notes::get_note,
        handlers::search::search,
        handlers::lexicon::get_lexicons,
        handlers::lexicon::get_lexicon_entry,
        handlers::lexicon::get_entries_for_lexeme,
        handlers::lexicon::get_headwords,
    ),
    components(schemas(
        // Health
        handlers::health::HealthResponse,
        // Error
        ErrorResponse,
        // Domain models
        CorporaResponse,
        Corpus,
        Book,
        EditionsResponse,
        Edition,
        TextResponse,
        RangeInfo,
        EditionContent,
        TokenResponse,
        Feature,
        NoteResponse,
        SearchResponse,
        SearchScope,
        // Lexicon
        LexiconsResponse,
        LexiconEntryRef,
        LexiconEntry,
        LexiconEntryResponse,
        LexiconEntriesResponse,
        LexiconHeadword,
        LexiconHeadwordsResponse,
    )),
    tags(
        (name = "Health", description = "Health check endpoints"),
        (name = "Metadata", description = "Corpus and edition discovery"),
        (name = "Text", description = "Text retrieval and morphological data"),
        (name = "Search", description = "Morphological search"),
        (name = "Lexicon", description = "Lexicon browsing and entry retrieval")
    )
)]
pub struct ApiDoc;

pub fn create_router(state: Arc<AppState>) -> Router {
    Router::new()
        // OpenAPI/Swagger
        .merge(SwaggerUi::new("/swagger-ui").url("/api-doc/openapi.json", ApiDoc::openapi()))
        // Health check
        .route("/health", get(handlers::health::health))
        // Discovery & Metadata
        .route("/v1/corpora", get(handlers::corpora::get_corpora))
        .route("/v1/editions", get(handlers::editions::get_editions))
        // Text Retrieval
        .route("/v1/text", get(handlers::text::get_text))
        .route(
            "/v1/editions/{slug}/tokens/{token_id}",
            get(handlers::tokens::get_token),
        )
        .route(
            "/v1/editions/{slug}/notes/{note_id}",
            get(handlers::notes::get_note),
        )
        // Search
        .route("/v1/search", get(handlers::search::search))
        // Lexicon
        .route("/v1/lexicons", get(handlers::lexicon::get_lexicons))
        .route("/v1/lexicons/entries", get(handlers::lexicon::get_entries_for_lexeme))
        .route(
            "/v1/lexicons/{lexicon_slug}/entries/{entry_id}",
            get(handlers::lexicon::get_lexicon_entry),
        )
        .route(
            "/v1/lexicons/{lexicon_slug}/headwords",
            get(handlers::lexicon::get_headwords),
        )
        .with_state(state)
}
