use axum::{
    extract::DefaultBodyLimit,
    http::StatusCode,
    middleware,
    routing::{get, post},
    Router,
};
use std::sync::Arc;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::timeout::TimeoutLayer;
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;

use crate::api::caching;
use crate::api::handlers;
use crate::api::state::AppState;
use crate::config::CONFIG;
use crate::error::ErrorResponse;
use crate::models::domain::{
    Book, BookDistribution, BookStructure, ChapterDistribution, Collocate, Collocations,
    CorporaResponse, Corpus, CorpusCount, LayoutSource, PageResponse, EditionVocabulary, FeatureVocabulary, FeaturesResponse, CountedValue, DomainSiblings, Edition, EditionContent,
    EditionsResponse, ExcludedEdition, Facet, FacetAxis, FacetCell, Feature, FeatureBreakdown, LexemeDistribution,
    StructureNode, StructureResponse,
    LexemeProfileResponse, LexemeRef, LexemeSense, LexemeSuggestion, LexemeSummary,
    Population, Spelling,
    LexiconEntriesResponse, LexiconEntry, LexiconEntryRef, LexiconEntryResponse, LexiconHeadword,
    LexiconHeadwordsResponse, LexiconsResponse, NoteResponse, RangeInfo, Resource,
    RelatedLexemes, ResourcesResponse, SearchResponse, TextResponse, TokenResponse, WordFamily,
    FamilyMember, EditionRenderings, RenderingGroup, EditionEquivalents, EquivalentLexeme,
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
        handlers::page::get_page,
        handlers::structure::get_structure,
        handlers::tokens::get_token,
        handlers::lexemes::get_lexeme_profile,
        handlers::lexemes::suggest_lexemes,
        handlers::notes::get_note,
        handlers::search::search,
        handlers::features::get_features,
        handlers::lexicon::get_lexicons,
        handlers::lexicon::get_lexicon_entry,
        handlers::lexicon::get_lexicon_entries,
        handlers::lexicon::get_headwords,
        handlers::lexicon::get_headwords_all,
        handlers::resources::get_resources,
        handlers::resources::get_resource,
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
        StructureResponse,
        BookStructure,
        StructureNode,
        EditionsResponse,
        Edition,
        TextResponse,
        PageResponse,
        LayoutSource,
        RangeInfo,
        EditionContent,
        TokenResponse,
        Feature,
        // Lexeme profile
        LexemeProfileResponse,
        LexemeSuggestion,
        LexemeSense,
        LexemeSummary,
        LexemeDistribution,
        BookDistribution,
        ChapterDistribution,
        FeatureBreakdown,
        CountedValue,
        CorpusCount,
        Population,
        Spelling,
        Facet,
        FacetCell,
        FacetAxis,
        Collocations,
        Collocate,
        ExcludedEdition,
        RelatedLexemes,
        WordFamily,
        FamilyMember,
        EditionRenderings,
        RenderingGroup,
        EditionEquivalents,
        EquivalentLexeme,
        DomainSiblings,
        LexemeRef,
        NoteResponse,
        SearchResponse,
        SearchScope,
        FeaturesResponse,
        EditionVocabulary,
        FeatureVocabulary,
        // Lexicon
        LexiconsResponse,
        LexiconEntryRef,
        LexiconEntry,
        LexiconEntryResponse,
        LexiconEntriesResponse,
        LexiconHeadword,
        LexiconHeadwordsResponse,
        // Resources
        Resource,
        ResourcesResponse,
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
        .route("/v1/resources", get(handlers::resources::get_resources))
        .route(
            "/v1/resources/{slug}",
            get(handlers::resources::get_resource),
        )
        // Text Retrieval
        .route("/v1/text", get(handlers::text::get_text))
        .route("/v1/page", get(handlers::page::get_page))
        .route("/v1/structure", get(handlers::structure::get_structure))
        .route(
            "/v1/editions/{slug}/tokens/{token_id}",
            get(handlers::tokens::get_token),
        )
        .route("/v1/notes/{slug}/{note_id}", get(handlers::notes::get_note))
        // Search
        .route("/v1/search", get(handlers::search::search))
        .route("/v1/preview.png", get(handlers::preview::preview))
        .route("/v1/card/{spec}", get(handlers::preview::card_png))
        .route("/v1/features", get(handlers::features::get_features))
        // Analytics: the clients' own events, not part of the documented API
        .route(
            "/v1/e",
            post(handlers::events::record).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        // Lexicon
        .route("/v1/lexemes", get(handlers::lexemes::suggest_lexemes))
        .route(
            "/v1/lexemes/{lexeme}",
            get(handlers::lexemes::get_lexeme_profile),
        )
        .route("/v1/lexicons", get(handlers::lexicon::get_lexicons))
        .route(
            "/v1/lexicons/entries",
            get(handlers::lexicon::get_lexicon_entries),
        )
        .route(
            "/v1/lexicons/headwords",
            get(handlers::lexicon::get_headwords_all),
        )
        .route(
            "/v1/lexicons/{lexicon_slug}/entries/{entry_id}",
            get(handlers::lexicon::get_lexicon_entry),
        )
        .route(
            "/v1/lexicons/{lexicon_slug}/headwords",
            get(handlers::lexicon::get_headwords),
        )
        // Innermost first: a panic is a 500, a request over the limit
        // (`REQUEST_TIMEOUT_SECS`) a 503, and either is marked uncacheable on
        // the way out. A job still running when its request times out
        // finishes in the background (`crate::api::compute`).
        .layer(CatchPanicLayer::new())
        .layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            CONFIG.request_timeout,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            caching::cache_headers,
        ))
        .with_state(state)
}
