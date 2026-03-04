use clickhouse::Row;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Row, Deserialize, Serialize)]
pub struct TextUnitRow {
    pub edition_slug: String,
    pub ref_display_label: String,
    pub master_ref_start: Vec<u32>,
    pub content_html: Option<String>,
    pub content_json: Option<String>,
    pub segment_type: String,
    pub local_sequence: u64,
    /// Sort order from the driver/base edition (only set in get_text queries)
    #[serde(default)]
    pub sort_order: u64,
    /// The ref_path used for lookup (only set in get_text_by_master_refs)
    #[serde(default)]
    pub ref_path: Vec<u32>,
}

#[derive(Debug, Clone, Row, Deserialize, Serialize)]
pub struct TokenRow {
    pub edition_slug: String,
    pub token_id: u32,
    pub surface_text: String,
    pub lexeme: Option<String>,
    pub gloss: Option<String>,
    pub part_of_speech: Option<String>,
    pub clause_node_id: Option<u32>,
    pub sentence_node_id: Option<u32>,
    pub phrase_node_id: Option<u32>,
    pub master_ref_node_id: Option<u32>,
}

#[derive(Debug, Clone, Row, Deserialize, Serialize)]
pub struct NoteRow {
    pub source_slug: String,
    pub note_id: String,
    pub note_type: String,
    pub content_html: String,
}

#[derive(Debug, Clone, Row, Deserialize)]
pub struct EditionSlugRow {
    pub edition_slug: String,
}

#[derive(Debug, Clone, Row, Deserialize)]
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
    pub corpora: Vec<String>,
    pub has_word_level_data: u8,
    pub has_apparatus: u8,
    pub has_syntax_data: u8,
}

// === Resource Row Models ===

#[derive(Debug, Clone, Row, Deserialize)]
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
#[derive(Debug, Clone, Row, Deserialize)]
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
#[derive(Debug, Clone, Row, Deserialize)]
pub struct LexiconEntryRefRow {
    pub lexicon_slug: String,
    pub entry_id: u32,
    pub headword: String,
    pub part_of_speech: String,
    pub anchor_id: String,
    pub short_def: String,
}

#[derive(Debug, Clone, Row, Deserialize)]
pub struct LexiconEntry {
    pub lexicon_slug: String,
    pub entry_id: u32,
}

/// Slim row for headword prefix search results
#[derive(Debug, Clone, Row, Deserialize)]
pub struct LexiconHeadwordRow {
    pub lexeme_normalized: String,
    pub lexeme: String,
    pub lexicon_entries: Vec<LexiconEntry>,
}
