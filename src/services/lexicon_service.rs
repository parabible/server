use crate::db::client::DbClient;
use crate::db::models::{LexiconEntryRefRow, LexiconEntryRow, LexiconHeadwordRow};
use crate::error::AppError;
use crate::validation::escape_sql_string;

pub struct LexiconService {
    db: DbClient,
}

impl LexiconService {
    pub fn new(db: DbClient) -> Self {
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
            .query_fetch_all("SELECT DISTINCT lexicon_slug FROM lexicon_entries ORDER BY lexicon_slug")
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

        Ok(self.db.query_fetch_all(&sql).await?)
    }

    /// Fetch entries linked to a lexeme string, optionally filtered to specific lexicons.
    /// `lexicons` is a pre-validated list of slug strings (may be empty = all).
    pub async fn get_entries_for_lexeme(
        &self,
        lexeme: &str,
        lexicons: &[String],
    ) -> Result<Vec<LexiconEntryRefRow>, AppError> {
        let mut sql = format!(
            "SELECT ll.lexicon_slug, ll.entry_id, le.headword, le.part_of_speech, ll.anchor_id \
            FROM lexicon_lexeme_lookup ll \
            JOIN lexicon_entries le ON ll.lexicon_slug = le.lexicon_slug AND ll.entry_id = le.entry_id \
            WHERE ll.lexeme = '{}'",
            escape_sql_string(lexeme),
        );
        if !lexicons.is_empty() {
            let list = lexicons
                .iter()
                .map(|s| format!("'{}'", escape_sql_string(s)))
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(&format!(" AND ll.lexicon_slug IN ({})", list));
        }
        sql.push_str(" ORDER BY ll.lexicon_slug");
        Ok(self.db.query_fetch_all(&sql).await?)
    }

    /// Return headwords whose normalized form starts with `prefix`, ordered by sort_key.
    pub async fn get_headwords_by_prefix(
        &self,
        lexicon_slug: &str,
        prefix: &str,
        limit: u32,
    ) -> Result<Vec<LexiconHeadwordRow>, AppError> {
        let sql = format!(
            "SELECT entry_id, headword, headword_normalized, part_of_speech \
            FROM lexicon_entries \
            WHERE lexicon_slug = '{}' AND startsWith(headword_normalized, '{}') \
            ORDER BY sort_key \
            LIMIT {}",
            escape_sql_string(lexicon_slug),
            escape_sql_string(prefix),
            limit,
        );
        Ok(self.db.query_fetch_all(&sql).await?)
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

        Ok(self.db.query_fetch_optional(&sql).await?)
    }
}
