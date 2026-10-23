//! Row shapes read from the serving artifacts (meta.json, the hydrate and
//! lexicon indexes) and handed to the API layer.

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct TextUnitContentRow {
    pub textual_edition_slug: String,
    pub text_unit_slug: String,
    pub kind: String,
    pub offset: i8,
    pub content_html: Option<String>,
    pub content_json: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TextualEditionRow {
    pub edition_slug: String,
    pub title: String,
    pub shortname: String,
    pub description: String,
    pub language: String,
    pub reading_direction: String,
    pub license: String,
    pub copyright_holders: Vec<String>,
    pub url_labels: Vec<String>,
    pub url_urls: Vec<String>,
    pub ref_delimiters: Vec<String>,
    pub spine_edition: Option<String>,
    /// Reading order the edition follows (`default`, `bhs`, `lxx`), declared by
    /// its builder. Navigation and search hit ordering are keyed by it.
    pub order_tradition: String,
    pub corpora: Vec<String>,
    pub has_word_level_data: u8,
    pub has_apparatus: u8,
    pub has_syntax_data: u8,
}

// === Resource Row Models ===

#[derive(Debug, Clone, Deserialize)]
pub struct ResourceRow {
    pub resource_slug: String,
    pub resource_type: String,
    pub title: String,
    pub shortname: String,
    pub description: String,
    pub license: String,
    pub copyright_holders: Vec<String>,
    pub publication_year: u16,
}

// === Lexicon Row Models ===

/// Full row from lexicon_entries
#[derive(Debug, Clone, Deserialize)]
pub struct LexiconEntryRow {
    pub lexicon_slug: String,
    pub entry_id: u32,
    pub original_id: String,
    pub headword: String,
    pub headword_normalized: String,
    pub part_of_speech: String,
    pub sort_key: String,
    pub html_content: String,
    pub source_page_ref: String,
}

/// Slim join result from lexicon_token_lookup → lexicon_entries
#[derive(Debug, Clone, Deserialize)]
pub struct LexiconEntryRefRow {
    pub lexicon_slug: String,
    pub entry_id: u32,
    pub headword: String,
    pub part_of_speech: String,
    pub anchor_id: String,
    pub short_def: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LexiconEntry {
    pub lexicon_slug: String,
    pub entry_id: u32,
}

/// Slim row for headword prefix search results
#[derive(Debug, Clone, Deserialize)]
pub struct LexiconHeadwordRow {
    pub lexeme_normalized: String,
    pub lexeme: String,
    pub lexicon_entries: Vec<LexiconEntry>,
}
