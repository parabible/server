use serde::Serialize;
use utoipa::ToSchema;

// === Corpora Response ===

#[derive(Serialize, ToSchema)]
pub struct CorporaResponse {
    pub corpora: Vec<Corpus>,
}

#[derive(Serialize, ToSchema)]
pub struct Corpus {
    pub id: String,
    pub name: String,
    pub books: Vec<Book>,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct Book {
    pub id: u32,
    pub name: String,
    pub abbreviation: String,
    pub chapters: Vec<String>,
}

// === Editions Response ===

#[derive(Serialize, ToSchema)]
pub struct EditionsResponse {
    pub editions: Vec<Edition>,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct Edition {
    pub slug: String,
    pub shortname: String,
    pub title: String,
    pub description: String,
    pub language: String,
    pub reading_direction: String,
    pub license: String,
    pub copyright_holders: Vec<String>,
    pub urls: Vec<EditionUrl>,
    pub corpora: Vec<String>,
    pub has_word_level_data: bool,
    pub has_apparatus: bool,
    pub has_syntax_data: bool,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct EditionUrl {
    pub label: String,
    pub url: String,
}

// === Text Response ===

#[derive(Serialize, ToSchema)]
pub struct NavigationInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct TextResponse {
    pub range: RangeInfo,
    pub navigation: NavigationInfo,
    pub rows: Vec<Vec<EditionContent>>,
}

#[derive(Serialize, ToSchema)]
pub struct RangeInfo {
    pub start: String,
    pub end: String,
}

#[derive(Serialize, ToSchema)]
pub struct EditionContent {
    pub edition: String,
    /// A unit has exactly one label. Where a source verse covers a span, the
    /// label carries it -- ["SUS", "1", "60-62"] -- rather than the unit holding
    /// several labels for the display layer to collapse.
    pub display_ref: Vec<String>,
    #[serde(rename = "type")]
    pub content_type: String,
    /// Position within the text_unit (e.g. 0 = main content, negative = before).
    pub offset: i8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_html: Option<String>,
    /// Stored as a pre-serialized fragment: `/v1/text` copies it through verbatim
    /// instead of building a `serde_json::Value` DOM it never inspects. Only the
    /// search path, which injects hot/warm markers, pays to parse it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub content_json: Option<Box<serde_json::value::RawValue>>,
}

// === Token Response ===

#[derive(Serialize, ToSchema)]
pub struct Feature {
    pub key: String,
    pub value: String,
}

#[derive(Serialize, ToSchema)]
pub struct TokenResponse {
    pub token_id: u64,
    pub surface: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lexeme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gloss: Option<String>,
    pub features: Vec<Feature>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lexicon_entries_by_token: Option<Vec<LexiconEntryRef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lexicon_entries_by_lexeme: Option<Vec<LexiconEntryRef>>,
}

// === Lexicon Domain Models ===

#[derive(Serialize, ToSchema)]
pub struct LexiconsResponse {
    pub lexicons: Vec<String>,
}

/// Slim lexicon entry reference — used inside TokenResponse
#[derive(Serialize, ToSchema)]
pub struct LexiconEntryRef {
    pub lexicon_slug: String,
    pub entry_id: u32,
    pub headword: String,
    pub part_of_speech: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short_def: Option<String>,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct LexiconNavEntry {
    pub entry_id: u32,
    pub headword: String,
}

/// Full lexicon entry with HTML content
#[derive(Serialize, ToSchema)]
pub struct LexiconEntry {
    pub lexicon_slug: String,
    pub entry_id: u32,
    pub original_id: String,
    pub headword: String,
    pub part_of_speech: String,
    pub html_content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<LexiconNavEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev: Option<LexiconNavEntry>,
}

#[derive(Serialize, ToSchema)]
pub struct LexiconEntryResponse {
    pub entry: LexiconEntry,
}

/// Response for lexeme-based entry lookup (may span multiple lexicons)
#[derive(Serialize, ToSchema)]
pub struct LexiconEntriesResponse {
    pub entries: Vec<LexiconEntryRef>,
}

#[derive(Serialize, ToSchema)]
pub struct LexiconLexemeLookup {
    pub lexicon_slug: String,
    pub entry_id: u32,
}

/// Slim headword item for prefix-search results
#[derive(Serialize, ToSchema)]
pub struct LexiconHeadword {
    pub lexeme: String,
    pub lexicon_entries: Vec<LexiconLexemeLookup>,
}

#[derive(Serialize, ToSchema)]
pub struct LexiconHeadwordsResponse {
    pub headwords: Vec<LexiconHeadword>,
}

// === Resources Response ===

#[derive(Serialize, ToSchema, Clone)]
pub struct Resource {
    pub resource_slug: String,
    pub resource_type: String,
    pub resource_title: String,
    pub shortname: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copyright_holders: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publication_year: Option<u16>,
}

#[derive(Serialize, ToSchema)]
pub struct ResourcesResponse {
    pub resources: Vec<Resource>,
}

// === Note Response ===

#[derive(Serialize, ToSchema)]
pub struct NoteResponse {
    pub note_id: String,
    pub note_type: String,
    pub content_html: String,
}

// === Search Response ===

#[derive(Serialize, ToSchema)]
pub struct SearchResultRow {
    /// Master reference display (e.g., ["GEN", "3", "16"])
    pub display_ref: Vec<String>,
    /// Which edition produced the matching token IDs
    pub search_edition: String,
    /// Editions whose tokens matched but which are not among the display
    /// editions. Only present when `searchEditions` widened the search past
    /// `editions`; the client uses it to explain a row with no highlights.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden_match_editions: Vec<String>,
    /// Text content from each requested edition
    pub editions: Vec<EditionContent>,
}

#[derive(Serialize, ToSchema)]
pub struct SearchResponse {
    pub total_results: u64,
    pub page: u32,
    pub page_size: u32,
    pub results: Vec<SearchResultRow>,
}
