use crate::db::client::DbClient;
use crate::db::models::{LexiconEntryRefRow, LexiconEntryRow, LexiconHeadwordRow};
use crate::error::AppError;
use crate::models::domain::LexiconNavEntry;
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
            .query_fetch_all(
                "SELECT DISTINCT lexicon_slug FROM lexicon_entries ORDER BY lexicon_slug",
            )
            .await?;

        Ok(rows.into_iter().map(|r| r.lexicon_slug).collect())
    }

    /// Fetch all lexicon entries linked to a specific token, across all lexicons.
    pub async fn get_entries_for_token(
        &self,
        corpus_slug: &str,
        token_id: u64,
        lexicons: &[String],
    ) -> Result<Vec<LexiconEntryRefRow>, AppError> {
        let mut sql = format!(
            "SELECT lt.lexicon_slug, lt.entry_id, le.headword, le.part_of_speech, lt.anchor_id, ifNull(la.short_def, '') \
             FROM lexicon_token_lookup lt \
             JOIN lexicon_entries le ON lt.lexicon_slug = le.lexicon_slug AND lt.entry_id = le.entry_id \
             LEFT JOIN lexicon_anchors la ON lt.lexicon_slug = la.lexicon_slug AND lt.entry_id = la.entry_id AND lt.anchor_id = la.anchor_id \
             WHERE lt.corpus_slug = '{}' AND lt.token_id = {}",
            escape_sql_string(corpus_slug),
            token_id,
        );
        if !lexicons.is_empty() {
            let list = lexicons
                .iter()
                .map(|s| format!("'{}'", escape_sql_string(s)))
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(&format!(" AND lt.lexicon_slug IN ({})", list));
        }
        sql.push_str(" ORDER BY lt.lexicon_slug");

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
            "SELECT ll.lexicon_slug, ll.entry_id, le.headword, le.part_of_speech, ll.anchor_id, ifNull(la.short_def, '') \
            FROM lexicon_lexeme_lookup ll \
            JOIN lexicon_entries le ON ll.lexicon_slug = le.lexicon_slug AND ll.entry_id = le.entry_id \
            LEFT JOIN lexicon_anchors la ON ll.lexicon_slug = la.lexicon_slug AND ll.entry_id = la.entry_id AND ll.anchor_id = la.anchor_id \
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
    /// `lexicons` is an optional filter to specific lexicons.
    pub async fn get_headwords_by_prefix(
        &self,
        lexicons: &[String],
        prefix: &str,
        limit: u32,
    ) -> Result<Vec<LexiconHeadwordRow>, AppError> {
        // NOTE: This argMin prefers unpointed Hebrew (shorter without vowel points) and simpler Greek forms (e.g., γίνομαι vs γίγνομαι). But it is not perfect. I just don't have counter examples yet, so I'm leaving it like this.
        let mut sql = format!(
            "SELECT lexeme_normalized, argMin(lexeme, length(lexeme)) as lexeme, groupArray((lexicon_slug, entry_id)) AS lexicon_entries \
            FROM lexicon_lexeme_lookup \
            WHERE startsWith(lexeme_normalized, '{}')",
            escape_sql_string(prefix),
        );
        if !lexicons.is_empty() {
            let list = lexicons
                .iter()
                .map(|s| format!("'{}'", escape_sql_string(s)))
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(&format!(" AND lexicon_slug IN ({})", list));
        }
        sql.push_str(&format!(
            "GROUP BY lexeme_normalized ORDER BY lexeme_normalized LIMIT {}",
            limit
        ));
        Ok(self.db.query_fetch_all(&sql).await?)
    }

    /// Fetch a single full lexicon entry by slug and numeric ID, including next/prev nav.
    pub async fn get_entry(
        &self,
        lexicon_slug: &str,
        entry_id: u32,
    ) -> Result<
        Option<(
            LexiconEntryRow,
            Option<LexiconNavEntry>,
            Option<LexiconNavEntry>,
        )>,
        AppError,
    > {
        let sql = format!(
            "SELECT lexicon_slug, entry_id, original_id, headword, headword_normalized, \
                    part_of_speech, sort_key, html_content, \
                    source_page_ref \
             FROM lexicon_entries \
             WHERE lexicon_slug = '{}' AND entry_id = {} \
             LIMIT 1",
            escape_sql_string(lexicon_slug),
            entry_id,
        );

        let row: Option<LexiconEntryRow> = self.db.query_fetch_optional(&sql).await?;

        if let Some(row) = row {
            let sort_key = &row.sort_key;
            let entry_id = row.entry_id;

            // Get prev
            let prev_sql = format!(
                "SELECT entry_id, headword FROM lexicon_entries \
                 WHERE lexicon_slug = '{}' AND (sort_key < '{}' OR (sort_key = '{}' AND entry_id < {})) \
                 ORDER BY sort_key DESC, entry_id DESC LIMIT 1",
                escape_sql_string(lexicon_slug),
                escape_sql_string(sort_key),
                escape_sql_string(sort_key),
                entry_id
            );

            // Get next
            let next_sql = format!(
                "SELECT entry_id, headword FROM lexicon_entries \
                 WHERE lexicon_slug = '{}' AND (sort_key > '{}' OR (sort_key = '{}' AND entry_id > {})) \
                 ORDER BY sort_key ASC, entry_id ASC LIMIT 1",
                escape_sql_string(lexicon_slug),
                escape_sql_string(sort_key),
                escape_sql_string(sort_key),
                entry_id
            );

            #[derive(clickhouse::Row, serde::Deserialize)]
            struct NavRow {
                entry_id: u32,
                headword: String,
            }

            let prev_row: Option<NavRow> = self.db.query_fetch_optional(&prev_sql).await?;
            let next_row: Option<NavRow> = self.db.query_fetch_optional(&next_sql).await?;

            let prev = prev_row.map(|r| LexiconNavEntry {
                entry_id: r.entry_id,
                headword: r.headword,
            });
            let next = next_row.map(|r| LexiconNavEntry {
                entry_id: r.entry_id,
                headword: r.headword,
            });

            Ok(Some((row, next, prev)))
        } else {
            Ok(None)
        }
    }
}
