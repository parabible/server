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
    /// Reading order the edition follows: `default`, `bhs` or `lxx`.
    pub order_tradition: String,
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

// === Lexeme Profile ===

/// How one lexeme is used across a population of texts: every word-level
/// edition in its language by default, narrowed by `range`. Editions are
/// witnesses to the corpus, not the subject, so counts, ranks and densities
/// are relative to the population requested.
#[derive(Serialize, ToSchema)]
pub struct LexemeProfileResponse {
    /// The lexeme as requested.
    pub lexeme: String,
    /// The spelling shown for this word wherever one label is needed: the New
    /// Testament tagger's where the word occurs there, else the LXX's, else
    /// the Apostolic Fathers'.
    pub label: String,
    /// The identity key (`lexeme_normalized`) the profile was computed for.
    /// Not meant for display; it is what search terms can filter on.
    pub key: String,
    pub language: String,
    /// The range the profile was restricted to, as requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    pub population: Population,
    /// Every spelling that shares the key, per witness, with whole-edition
    /// counts. Several spellings inside one witness are tagging noise worth
    /// fixing upstream (λεγω beside λέγω).
    pub spellings: Vec<Spelling>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<LexemeSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distribution: Option<LexemeDistribution>,
    /// One breakdown per morphological feature the lexeme's tokens carry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub morphology: Option<Vec<FeatureBreakdown>>,
    /// Heatmap-ready cross-tabs chosen by part of speech and language: tense
    /// by mood and person by number for Greek verbs, stem by form for Hebrew
    /// verbs, case by number for nominals.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paradigm: Option<Vec<Facet>>,
    /// Cross-tabulations requested with `facet`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub facets: Option<Vec<Facet>>,
    /// Surface forms, most frequent first. Opt-in via `include=forms`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forms: Option<Vec<CountedValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collocations: Option<Collocations>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub related: Option<RelatedLexemes>,
    /// Lexicon entries for any of the counted spellings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lexicon_entries: Option<Vec<LexiconEntryRef>>,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct Population {
    /// Editions whose tokens make up the population, one per book by default.
    pub witnesses: Vec<String>,
    /// Word-level editions in the language left out because they are variant
    /// texts of a witness (Judges A beside Rahlfs). Select them with `witnesses`.
    pub excluded_variants: Vec<String>,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct Spelling {
    pub edition: String,
    pub lexeme: String,
    /// Tokens in the whole edition, before any range.
    pub count: u32,
    /// Whether this is the string the caller asked for.
    pub exact: bool,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct CountedValue {
    pub value: String,
    pub count: u32,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct CorpusCount {
    pub corpus: String,
    pub count: u32,
    /// Population tokens in this corpus.
    pub tokens: u32,
    pub per_10k: f64,
}

#[derive(Serialize, ToSchema)]
pub struct LexemeSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lexeme_normalized: Option<String>,
    /// Occurrences inside the range (or the whole population without one).
    pub occurrences: u32,
    /// Distinct text units (verses) those occurrences fall in.
    pub verses: u32,
    /// Population tokens inside the same range; the density denominator.
    pub tokens_in_scope: u32,
    pub per_10k: f64,
    /// Whole-population figures, unaffected by `range`.
    pub population_occurrences: u32,
    pub population_tokens: u32,
    /// 1 is the most frequent lexeme in scope, ranked among identity keys.
    pub rank: u32,
    /// Distinct lexemes (identity keys) in scope.
    pub lexeme_types: u32,
    /// Share of lexeme types that occur less often than this one, 0-100.
    pub percentile: f64,
    /// Occurrences, tokens and density per corpus in scope.
    pub by_corpus: Vec<CorpusCount>,
    pub part_of_speech: Vec<CountedValue>,
    /// Token glosses, as the sources tagged them. A gloss range, not a sense list.
    pub glosses: Vec<CountedValue>,
    /// Semantic domain codes on the lexeme's tokens: Louw-Nida for Greek,
    /// SDBH domains for Hebrew.
    pub domains: Vec<CountedValue>,
}

#[derive(Serialize, ToSchema)]
pub struct LexemeDistribution {
    /// `corpus`, `book` or `chapter`: the finest level present.
    pub by: String,
    pub corpora: Vec<CorpusCount>,
    /// Books in reading order (OT, deuterocanon, NT, Apostolic Fathers), only
    /// those with occurrences. Empty when `by=corpus`.
    pub books: Vec<BookDistribution>,
}

#[derive(Serialize, ToSchema)]
pub struct BookDistribution {
    /// The reference token for the book, e.g. `ROM` or `1Clem`.
    pub book: String,
    pub corpus: String,
    pub count: u32,
    /// Population tokens in this book.
    pub tokens: u32,
    pub per_10k: f64,
    /// Every chapter of the book, zeros included, so a sparkline has its axis.
    /// Chapter labels are the witness's own (LXX Psalm 118, not 119).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chapters: Option<Vec<ChapterDistribution>>,
}

#[derive(Serialize, ToSchema)]
pub struct ChapterDistribution {
    pub chapter: String,
    pub count: u32,
    pub tokens: u32,
}

#[derive(Serialize, ToSchema)]
pub struct FeatureBreakdown {
    pub feature: String,
    pub values: Vec<CountedValue>,
}

#[derive(Serialize, ToSchema)]
pub struct Facet {
    pub features: Vec<String>,
    /// One axis per feature, values in paradigm order (nom, gen, dat, acc,
    /// voc; sg, pl; pres, impf, fut, aor, perf, plupf) where the feature has
    /// one, otherwise by frequency. Only values that occur are listed, and `-`
    /// stands for "unset".
    pub axes: Vec<FacetAxis>,
    /// Cells with at least one token, largest first.
    pub cells: Vec<FacetCell>,
}

#[derive(Serialize, ToSchema)]
pub struct FacetAxis {
    pub feature: String,
    pub values: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct FacetCell {
    pub values: Vec<String>,
    pub count: u32,
}

/// Every count here is reproducible with `/v1/search`: `searchEditions` set to
/// `editions`, `scope` set to `window`, the same `range`, and the two keys as
/// `lexeme_normalized` terms. Witnesses lacking the window are left out rather
/// than counted with a coarser one, so the section answers a query a client
/// can actually pose.
#[derive(Serialize, ToSchema)]
pub struct Collocations {
    /// One of the search scopes: phrase, clause, sentence, verse.
    pub window: String,
    /// Witnesses aggregated: those in the population with data at this window.
    pub editions: Vec<String>,
    /// Witnesses in the population left out, and why.
    pub excluded: Vec<ExcludedEdition>,
    /// Windows that contained the lexeme.
    pub windows: u32,
    /// Windows available in scope; the association baseline.
    pub total_windows: u32,
    pub items: Vec<Collocate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct ExcludedEdition {
    pub edition: String,
    pub reason: String,
}

#[derive(Serialize, ToSchema)]
pub struct Collocate {
    /// Display label (New Testament spelling first).
    pub lexeme: String,
    /// Identity key, for a `lexeme_normalized` search term.
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part_of_speech: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gloss: Option<String>,
    /// Windows containing both lexemes.
    pub count: u32,
    /// Windows containing the collocate at all.
    pub frequency: u32,
    /// Signed log-likelihood (G²); larger means more strongly associated.
    pub score: f64,
}

#[derive(Serialize, ToSchema)]
pub struct LexemeRef {
    /// Display label (New Testament spelling first).
    pub lexeme: String,
    /// Identity key, for a `lexeme_normalized` search term.
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part_of_speech: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gloss: Option<String>,
    /// Tokens.
    pub count: u32,
    /// Distinct verses: what a verse-scope search for this row returns.
    pub verses: u32,
    /// The word's occurrences in scope where `count` is only those inside a
    /// set (a semantic domain): "69 of 73".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u32>,
}

#[derive(Serialize, ToSchema)]
pub struct RelatedLexemes {
    /// Words related by form: what this word derives from, what derives from
    /// it, and what shares a base with it. Greek from Strong's derivation
    /// notes plus a preverb heuristic for verbs Strong's lacks; Hebrew from
    /// Strong's Hebrew. Only words occurring in the population are listed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family: Option<WordFamily>,
    /// Words related by meaning: the same Louw-Nida code (Greek) or the same
    /// SDBH semantic domain (Hebrew).
    pub domains: Vec<DomainSiblings>,
}

#[derive(Serialize, ToSchema)]
pub struct WordFamily {
    pub bases: Vec<FamilyMember>,
    pub derivatives: Vec<FamilyMember>,
    /// Other words derived from the same base.
    pub siblings: Vec<FamilyMember>,
}

#[derive(Serialize, ToSchema)]
pub struct FamilyMember {
    pub lexeme: String,
    pub key: String,
    /// Occurrences in scope, as tokens.
    pub count: u32,
    /// Distinct verses: what a verse-scope search for the key returns.
    pub verses: u32,
    /// `compound`, `derivative`, or for siblings the shared base's key.
    pub relation: String,
    /// `strongs` or `preverb-heuristic`.
    pub source: String,
}

#[derive(Serialize, ToSchema)]
pub struct DomainSiblings {
    pub code: String,
    /// The profiled word's occurrences in scope carrying this code.
    pub count: u32,
    /// `count` over all of the word's occurrences in scope, so a client can
    /// tell a word's main sense from a domain it enters twice.
    pub share: f64,
    /// Words the dictionary lists as synonyms of the sense in this domain
    /// (SDBH; Louw-Nida has none). Not repeated in `lexemes`.
    pub synonyms: Vec<LexemeRef>,
    pub antonyms: Vec<LexemeRef>,
    /// Other words tagged with this code, ranked by association with it
    /// (log-likelihood against the scope) rather than raw frequency, with
    /// `count` their tokens carrying the code and `total` all their tokens.
    pub lexemes: Vec<LexemeRef>,
}
