use clickhouse::Client;

use crate::db::models::{LexiconEntryRefRow, LexiconEntryRow};
use crate::error::AppError;
use crate::validation::escape_sql_string;

pub struct LexiconService {
    db: Client,
}

impl LexiconService {
    pub fn new(db: Client) -> Self {
        Self { db }
    }

    /// Return all distinct lexicon slugs, sorted.
    pub async fn get_lexicon_slugs(&self) -> Result<Vec<String>, AppError> {
        #[derive(clickhouse::Row, serde::Deserialize)]
        struct SlugRow {
            lexicon_slug: String,
        }

        let rows: Vec<SlugRow> = self
            .db
            .query("SELECT DISTINCT lexicon_slug FROM lexicon_entries ORDER BY lexicon_slug")
            .fetch_all()
            .await?;

        Ok(rows.into_iter().map(|r| r.lexicon_slug).collect())
    }

    /// Fetch all lexicon entries linked to a specific token, across all lexicons.
    pub async fn get_entries_for_token(
        &self,
        corpus_slug: &str,
        token_id: u64,
    ) -> Result<Vec<LexiconEntryRefRow>, AppError> {
        let sql = format!(
            "SELECT lt.lexicon_slug, lt.entry_id, le.headword, le.part_of_speech, lt.anchor_id \
             FROM lexicon_token_lookup lt \
             JOIN lexicon_entries le ON lt.lexicon_slug = le.lexicon_slug AND lt.entry_id = le.entry_id \
             WHERE lt.corpus_slug = '{}' AND lt.token_id = {} \
             ORDER BY lt.lexicon_slug",
            escape_sql_string(corpus_slug),
            token_id,
        );

        Ok(self.db.query(&sql).fetch_all().await?)
    }

    /// Fetch a single full lexicon entry by slug and numeric ID.
    pub async fn get_entry(
        &self,
        lexicon_slug: &str,
        entry_id: u32,
    ) -> Result<Option<LexiconEntryRow>, AppError> {
        let sql = format!(
            "SELECT lexicon_slug, entry_id, original_id, headword, headword_normalized, \
                    part_of_speech, sort_key, parent_entry_id, html_content, \
                    source_page_ref, strongs_numbers \
             FROM lexicon_entries \
             WHERE lexicon_slug = '{}' AND entry_id = {} \
             LIMIT 1",
            escape_sql_string(lexicon_slug),
            entry_id,
        );

        Ok(self.db.query(&sql).fetch_optional().await?)
    }
}
