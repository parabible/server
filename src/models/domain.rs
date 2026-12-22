use serde::{Deserialize, Serialize};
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

// === Structure Response ===

/// How the works a set of editions covers divide up for navigation, in the
/// reference scheme of the edition best placed to say (`scheme`): chapters,
/// and for a work whose scheme has a level between book and unit (Whiston's
/// chapters inside a Niese book of Josephus, the Visions and Mandates of
/// Hermas were they cited that way) the sub-chapters as children.
#[derive(Serialize, ToSchema)]
pub struct StructureResponse {
    pub books: Vec<BookStructure>,
}

#[derive(Serialize, ToSchema)]
pub struct BookStructure {
    /// the book's reference token, as `/v1/corpora` reports it
    pub book: String,
    /// the edition whose reference scheme the chapters follow; pass it as
    /// `scheme` to `/v1/text` when it is not the base edition
    pub scheme: String,
    pub chapters: Vec<StructureNode>,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct StructureNode {
    /// the level's token ("3", "prologue", "pr")
    pub id: String,
    /// a reference `/v1/text` resolves to exactly this node ("Ant 1.pr", "SIR prologue")
    pub reference: String,
    /// alignable units under the node
    pub units: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(no_recursion)]
    pub children: Vec<StructureNode>,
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
    /// The books the edition has any text for, each by its token (`GEN`,
    /// `IgnEph`: what `/v1/corpora` and `/v1/structure` call it, what `ref=`
    /// takes and the first part of a `display_ref`), in the edition's reading
    /// order. `corpora` says where an edition belongs; this says where it can
    /// be read, which for a fragmentary witness is far less: a scroll of
    /// Isaiah is `ot` and has no Genesis. A client showing several texts uses
    /// it to tell which of them have the book being read.
    pub books: Vec<String>,
    /// Reading order the edition follows: `default`, `bhs` or `lxx`.
    pub order_tradition: String,
    pub has_word_level_data: bool,
    pub has_apparatus: bool,
    pub has_syntax_data: bool,
    /// Whether the edition can be read on its own as a page, with its
    /// paragraphs, poetry and headings (`/v1/page`).
    pub has_page: bool,
    /// For an original-language edition whose token ids are word coordinates:
    /// the prefix those coordinates carry (`g` for the SBLGNT, `h` for the
    /// BHSA). An aligned translation's words carry `data-h="g12 g13"`, naming
    /// the words they render; a word of this edition is its own coordinate,
    /// `<prefix><token_id>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinate_prefix: Option<String>,
    /// The original-language editions this edition's words are aligned to,
    /// one per corpus, with the provenance of the alignment.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub alignments: Vec<AlignmentDecl>,
    /// Where the layout of the edition's page comes from, a feature at a
    /// time. A translation's is its source's and says nothing here; an
    /// original-language edition says which of its paragraphs and lines are
    /// its witness's own and which are derived.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub layout: Vec<LayoutSource>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Default)]
pub struct LayoutSource {
    /// What is laid out: `sections`, `paragraphs`, `lines of verse`.
    pub feature: String,
    /// Where it comes from, for a reader.
    #[serde(default)]
    pub source: String,
    /// `witness` when the manuscript or edition itself has it, `derived`
    /// when it is worked out from the text.
    #[serde(default)]
    pub basis: String,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Default)]
pub struct AlignmentDecl {
    pub corpus: String,
    pub parent_edition: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub license: String,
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

// === Page Response ===

#[derive(Serialize, ToSchema)]
pub struct PageResponse {
    pub edition: String,
    /// The chapter served, as the edition writes it (`PSA 23`); when the page
    /// holds more than one, the first.
    pub reference: String,
    /// The book as the edition's references name it.
    pub book: String,
    pub chapter: String,
    /// When the reference named a verse: that verse as this edition numbers
    /// it, which is not always as the reference did (`scheme`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verse: Option<String>,
    /// When that verse is not in the page's first chapter: the chapter it is
    /// in. A verse of another numbering is answered with its chapter there,
    /// which can begin in an earlier chapter of this edition's (`ref=GEN
    /// 31:55` by the English count is the Hebrew's 32:1, on the page that
    /// begins at its 31:1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verse_chapter: Option<String>,
    /// When it named a range within the chapter: the range's last verse.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
    /// When the page holds more than one of the edition's chapters: each of
    /// them, in order, as the edition writes it. A chapter of another
    /// numbering can be several of this edition's (`ref=Life 12` by
    /// Whiston's is the Greek's sections 62-67, each a chapter).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chapters: Option<Vec<String>>,
    /// When the page begins inside its (first) chapter: the verse it begins
    /// at. A chapter of another numbering can be part of one of this
    /// edition's (`ref=Ant 18.3` by Whiston's is sections 55-84 of the
    /// Greek's book 18); the page keeps the chapter's node.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_verse: Option<String>,
    /// When the page ends inside its (last) chapter: the last verse it holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_verse: Option<String>,
    /// The chapters read before and after this page, across books. A page
    /// that is part of a chapter names that chapter: the rest of it is what
    /// is read before or after.
    pub navigation: NavigationInfo,
    /// The page as USJ, the JSON form of USFM: `{"type": "USJ", "version":
    /// "3.1", "content": [...]}`. A page that begins a book is preceded by
    /// the book's titles. A whole chapter is passed through as stored, never
    /// rebuilt; part of one keeps the stored text of what it holds.
    #[schema(value_type = Object)]
    pub document: Box<serde_json::value::RawValue>,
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
    /// For a translation's word: the original-language words it renders.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parents: Option<Vec<ParentToken>>,
}

#[derive(Serialize, ToSchema)]
pub struct ParentToken {
    pub edition: String,
    pub token_id: u64,
    pub surface: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lexeme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gloss: Option<String>,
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
    /// Edition used to represent and order the grouped row.
    /// Highlighted tokens can come from other editions too.
    pub search_edition: String,
    /// Editions contributing hot tokens, including alignment partners, which
    /// are not displayed. The client uses this to explain undisplayed matches.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden_match_editions: Vec<String>,
    /// The word coordinates of the hits in those editions that the displayed
    /// hits do not already account for: each hot word's own coordinate and
    /// those of the originals it renders (`g1696` for a hidden SBLGNT hit).
    /// A displayed word whose `data-h` or `h` names one is aligned to a hit,
    /// so a translation can show where the match is though its source is
    /// hidden. Sorted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden_hits: Vec<String>,
    /// Text content from each requested edition
    pub editions: Vec<EditionContent>,
}

#[derive(Serialize, ToSchema)]
pub struct SearchResponse {
    /// Number of grouped result rows, rather than matching scopes or tokens.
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
    /// How aligned translations render the word: per translation, the phrases
    /// its aligned words form, most frequent first. Opt-in via `include=renderings`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renderings: Option<Vec<EditionRenderings>>,
    /// The words of aligned editions that have word-level data: the Greek
    /// lemmas the Septuagint renders a Hebrew word with, and the Hebrew lemmas
    /// a Septuagint word renders. Opt-in via `include=equivalents`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub equivalents: Option<Vec<EditionEquivalents>>,
    /// Lexicon entries for any of the counted spellings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lexicon_entries: Option<Vec<LexiconEntryRef>>,
}

/// One aligned edition's lemma-level equivalents of the profiled word.
///
/// Unlike `renderings`, which can only count the surface phrases of a
/// translation with no morphology, an aligned edition that has word-level
/// data supplies its own lemmas, so this is a lemma-to-lemma index: for
/// Hebrew, which Greek words the Septuagint chose; for a Septuagint word,
/// which Hebrew words it stands for. Every row is reproducible with one
/// `/v1/search`: both keys as `lexeme_normalized` terms, `scope=parallel`
/// (verse scopes are edition-local, so only a parallel scope can hold words
/// of two editions) and `searchEditions` naming both editions.
#[derive(Serialize, ToSchema)]
pub struct EditionEquivalents {
    pub edition: String,
    /// How that edition's words stand to the profiled one: `rendered_by` when
    /// they render it (the Septuagint of a Hebrew word), `renders` when it
    /// renders them (a Septuagint word's Hebrew), `parallel` when both render
    /// the same original (an English translation beside a Septuagint word,
    /// reached by going up to the Hebrew and back down).
    pub direction: String,
    /// Occurrences in scope with at least one aligned word in this edition.
    pub aligned: u32,
    /// Occurrences in scope, in the `via` editions, with none. Occurrences in
    /// witnesses no alignment reaches (the Samaritan Pentateuch beside BHSA)
    /// are not counted here: they say nothing about this edition.
    pub unaligned: u32,
    /// Editions of the profiled word these alignments come from. Only some
    /// witnesses of a population carry alignment (of forty-seven Hebrew
    /// witnesses only BHSA is aligned to the Septuagint), so this is the
    /// edition list a search for the pair should be restricted to, and
    /// `aligned + unaligned` is the word's occurrences in these editions.
    pub via: Vec<String>,
    pub items: Vec<EquivalentLexeme>,
}

#[derive(Serialize, ToSchema)]
pub struct EquivalentLexeme {
    /// Display spelling: the one the aligned tokens carry most often.
    pub lexeme: String,
    /// Identity key, for a `lexeme_normalized` search term.
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gloss: Option<String>,
    /// Occurrences of the profiled word this lemma stands for; an occurrence
    /// rendered by two words of one lemma counts once, so the items sum to at
    /// most `aligned`.
    pub count: u32,
    /// Distinct verses of the profiled word among those occurrences.
    pub verses: u32,
}

/// One translation's renderings of the profiled word, from word alignment.
/// A rendering is the aligned words of one occurrence in reading order,
/// folded ("Said," and "said" are one). Renderings that share a core word
/// are one group (`artifacts/renderings.rs`), each still listed within it.
#[derive(Serialize, ToSchema)]
pub struct EditionRenderings {
    pub edition: String,
    /// Occurrences in scope with at least one aligned word in this edition.
    pub aligned: u32,
    /// Occurrences in scope, in the `via` editions, with none: the translation
    /// renders the word by nothing the aligners could point at, or lacks the
    /// passage. Occurrences in witnesses no alignment reaches are not counted
    /// here: they say nothing about this edition.
    pub unaligned: u32,
    /// Editions of the profiled word these alignments come from (see
    /// `EditionEquivalents::via`); `aligned + unaligned` is the word's
    /// occurrences in them.
    pub via: Vec<String>,
    /// Rendering groups, most frequent first. Every aligned occurrence is in
    /// exactly one, so the counts are shares of `aligned`.
    pub items: Vec<RenderingGroup>,
}

/// Renderings of one translation that are one word: "say", "says",
/// "saying", "and he says" under the label "say", with each listed.
#[derive(Serialize, ToSchema, Clone)]
pub struct RenderingGroup {
    /// The label: the commonest form of the group's core word in the edition.
    pub value: String,
    /// What `t.N.aligned.rendering_group` takes to find exactly these
    /// occurrences; the same as `value`, kept apart so a label may change.
    pub key: String,
    /// Occurrences rendered by any member, the sum of the variants.
    pub count: u32,
    /// The renderings merged here, most frequent first; each is what
    /// `t.N.aligned.rendering` takes.
    pub variants: Vec<CountedValue>,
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

/// What `/v1/search` can ask of a set of editions, read from the index.
#[derive(Serialize, ToSchema)]
pub struct FeaturesResponse {
    /// The editions asked about, in the order given.
    pub editions: Vec<EditionVocabulary>,
    /// Features any of them carry, in index order.
    pub features: Vec<FeatureVocabulary>,
}

#[derive(Serialize, ToSchema)]
pub struct EditionVocabulary {
    pub edition: String,
    /// Words in the edition; 0 when it has none a feature can find.
    pub tokens: u32,
    /// Scopes the edition's words are grouped into. A search at any other
    /// scope finds nothing in this edition.
    #[schema(value_type = Vec<crate::models::search::SearchScope>)]
    pub scopes: Vec<crate::models::search::SearchScope>,
}

#[derive(Serialize, ToSchema)]
pub struct FeatureVocabulary {
    /// The `<name>` in `t.N.features.<name>` (and `t.N.aligned.<name>`).
    pub name: String,
    /// Editions, of those asked about, whose words carry the feature.
    pub editions: Vec<String>,
    /// Words carrying a listed or unlisted value (matching `prefix`, if given).
    pub tokens: u32,
    /// Distinct values (matching `prefix`, if given), of which `values` lists
    /// at most `limit`.
    pub distinct_values: u32,
    /// The values a term may ask for, most frequent first, with the number
    /// of words in these editions that carry each.
    pub values: Vec<CountedValue>,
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
    /// The gloss its tokens in scope carry most often, as the sources tagged
    /// them; absent when no witness glosses the word.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gloss: Option<String>,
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

/// One row of the lemma type-ahead: a lemma as a reader would type it, with
/// the homographs it covers.
#[derive(Serialize, ToSchema)]
pub struct LexemeSuggestion {
    /// Value for a `lexeme_base` term. Matches every homograph below.
    pub base: String,
    /// Display spelling, the most frequent one under this base.
    pub lemma: String,
    /// `grc` or `hbo`.
    pub language: String,
    /// Gloss of the most frequent homograph, so a row is readable on its own:
    /// it is what tells שַׁבָּת "sabbath" from the verb שׁבת "cease".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gloss: Option<String>,
    /// Tokens under the base, homographs included.
    pub count: u32,
    /// The homographs this base covers, most frequent first. Only sent when
    /// there is more than one, since that is the only time the reader has a
    /// choice to make.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub senses: Vec<LexemeSense>,
}

/// One homograph under a base lemma: what tells it apart, and how to ask for
/// it alone.
#[derive(Serialize, ToSchema)]
pub struct LexemeSense {
    /// Value for a `lexeme_normalized` term, and the key `/v1/lexemes/{lexeme}` profiles.
    pub key: String,
    /// Display spelling. Identical across Hebrew homographs, which is why they
    /// need the gloss to be told apart.
    pub lemma: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gloss: Option<String>,
    pub count: u32,
}
