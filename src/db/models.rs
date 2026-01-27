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
    pub edition_slug: String,
    pub note_id: String,
    pub note_type: String,
    pub content_html: String,
}

#[derive(Debug, Clone, Row, Deserialize)]
pub struct EditionSlugRow {
    pub edition_slug: String,
}
