use std::sync::Arc;

use crate::artifacts::Artifacts;
use crate::error::AppError;
use crate::models::domain::LexiconNavEntry;
use crate::models::rows::{LexiconEntryRefRow, LexiconEntryRow, LexiconHeadwordRow};

pub struct LexiconService {
    artifacts: Arc<Artifacts>,
}

impl LexiconService {
    pub fn new(artifacts: Arc<Artifacts>) -> Self {
        Self { artifacts }
    }

    fn index(&self) -> &crate::artifacts::LexiconIndex {
        &self.artifacts.lexicon
    }

    /// Return all distinct lexicon slugs, sorted.
    pub async fn get_lexicon_slugs(&self) -> Result<Vec<String>, AppError> {
        Ok(self.index().lexicon_slugs())
    }

    /// Fetch all lexicon entries linked to a specific token, across all lexicons.
    pub async fn get_entries_for_token(
        &self,
        corpus_slug: &str,
        token_id: u64,
        lexicons: &[String],
    ) -> Result<Vec<LexiconEntryRefRow>, AppError> {
        Ok(self
            .index()
            .entries_for_token(corpus_slug, token_id, lexicons)
            .into_iter()
            .map(into_ref_row)
            .collect())
    }

    /// Fetch entries linked to a lexeme string, optionally filtered to specific lexicons.
    /// `lexicons` is a pre-validated list of slug strings (may be empty = all).
    pub async fn get_entries_for_lexeme(
        &self,
        lexeme: &str,
        lexicons: &[String],
    ) -> Result<Vec<LexiconEntryRefRow>, AppError> {
        Ok(self
            .index()
            .entries_for_lexeme(lexeme, lexicons)
            .into_iter()
            .map(into_ref_row)
            .collect())
    }

    /// Return headwords whose normalized form starts with `prefix`, ordered by sort_key.
    /// `lexicons` is an optional filter to specific lexicons.
    pub async fn get_headwords_by_prefix(
        &self,
        lexicons: &[String],
        prefix: &str,
        limit: u32,
    ) -> Result<Vec<LexiconHeadwordRow>, AppError> {
        Ok(self
            .index()
            .headwords_by_prefix(lexicons, prefix, limit)
            .into_iter()
            .map(|h| LexiconHeadwordRow {
                lexeme_normalized: String::new(),
                lexeme: h.lexeme,
                lexicon_entries: h
                    .entries
                    .into_iter()
                    .map(|(lexicon_slug, entry_id)| crate::models::rows::LexiconEntry {
                        lexicon_slug,
                        entry_id,
                    })
                    .collect(),
            })
            .collect())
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
        let index = self.index();
        let Some(entry) = index.entry(lexicon_slug, entry_id) else {
            return Ok(None);
        };
        let (prev, next) = index.neighbours(lexicon_slug, entry_id);
        let nav = |v: Option<(u32, String)>| {
            v.map(|(entry_id, headword)| LexiconNavEntry {
                entry_id,
                headword,
            })
        };
        Ok(Some((
            LexiconEntryRow {
                lexicon_slug: entry.lexicon_slug,
                entry_id: entry.entry_id,
                original_id: entry.original_id,
                headword: entry.headword,
                headword_normalized: entry.headword_normalized,
                part_of_speech: entry.part_of_speech,
                sort_key: entry.sort_key,
                html_content: entry.html_content,
                source_page_ref: String::new(),
            },
            nav(next),
            nav(prev),
        )))
    }
}

/// An artifact entry reference as the API layer's row.
fn into_ref_row(r: crate::artifacts::lexicon::EntryRef) -> LexiconEntryRefRow {
    LexiconEntryRefRow {
        lexicon_slug: r.lexicon_slug,
        entry_id: r.entry_id,
        headword: r.headword,
        part_of_speech: r.part_of_speech,
        anchor_id: r.anchor_id,
        short_def: r.short_def,
    }
}
