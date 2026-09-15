use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use serde::Deserialize;

use std::path::Path;

use crate::artifacts::Artifacts;
use crate::config::CONFIG;
use crate::db::client::DbClient;
use crate::db::models::{EditionSlugRow, TraditionOrderingRow};
use crate::error::AppError;
use crate::models::reference::{RangeClause as ParsedRangeClause, RangeFilter, ReferenceSelector};
use crate::models::search::{SearchScope, SearchTerm};
use parabible_search_index::mapped::MappedIndex;
use parabible_search_index::{
    RangeClause, RangeReferenceRecord, ScopeKind, SearchIndex, SearchIndexBuilder, SearchQuery,
    SearchTerm as IndexSearchTerm, TextUnitMask, TokenKey, TokenRecord,
};
use tokio::sync::OnceCell;

const TOKEN_FEATURES: [(&str, &str); 8] = [
    ("part_of_speech", "part_of_speech"),
    ("lexeme", "lexeme"),
    ("lexeme_normalized", "lexeme_normalized"),
    ("number", "number"),
    ("gender", "gender"),
    ("person", "person"),
    ("case", "case_"),
    ("stem", "stem"),
];

#[derive(Debug, Clone)]
pub struct SearchHit {
    /// Which edition produced the row that ordered/deduplicated the match.
    pub search_edition: String,
    /// Edition-local verse reference. Bitmap search leaves this empty so
    /// TextService resolves it from hydrated display refs.
    pub display_ref: Vec<String>,
    /// Canonical text_unit_slugs for cross-edition alignment.
    pub text_unit_slugs: Vec<String>,
    /// Edition-qualified token IDs that matched positive search terms.
    pub hot_token_keys: Vec<String>,
    /// Editions that contributed at least one hot token, in first-seen order.
    /// Lets the API say where a match came from when that edition is not
    /// among the display editions.
    pub matched_editions: Vec<String>,
    /// Edition-qualified token IDs in the same scope as matches.
    pub warm_token_keys: Vec<String>,
}

pub struct SearchService {
    db: DbClient,
    index: OnceCell<Arc<SearchIndex>>,
    artifacts: Option<Arc<Artifacts>>,
}

#[derive(Debug, Deserialize)]
struct RangeIndexRow {
    textual_edition_slug: String,
    order_tradition_slug: String,
    text_unit_slug: String,
    corpus: String,
    verse_id: u64,
    verse_reference: Vec<String>,
}

impl SearchService {
    pub fn new(db: DbClient) -> Self {
        Self::with_artifacts(db, None)
    }

    pub fn with_artifacts(db: DbClient, artifacts: Option<Arc<Artifacts>>) -> Self {
        Self {
            db,
            index: OnceCell::new(),
            artifacts,
        }
    }

    pub async fn search(
        &self,
        scope: SearchScope,
        terms: Vec<SearchTerm>,
        editions: &[String],
        primary_edition: &str,
        range: Option<TextUnitMask>,
        page: u32,
        page_size: u32,
    ) -> Result<(Vec<SearchHit>, u64), AppError> {
        if terms.is_empty() {
            return Err(AppError::BadRequest("No search terms provided".into()));
        }

        let index = self.index().await?;
        let Some(primary_edition_id) = index.edition_id(primary_edition) else {
            return Ok((Vec::new(), 0));
        };

        let search_editions = editions
            .iter()
            .filter_map(|edition| index.edition_id(edition))
            .collect::<Vec<_>>();
        if search_editions.is_empty() {
            return Ok((Vec::new(), 0));
        }

        if range.as_ref().map(TextUnitMask::is_empty).unwrap_or(false) {
            return Ok((Vec::new(), 0));
        }

        let query = SearchQuery {
            scope: scope.into(),
            editions: search_editions,
            primary_edition: primary_edition_id,
            terms: terms.into_iter().map(index_term).collect(),
            range,
            page,
            page_size,
        };
        let output = index.search(&query);

        let hits = output
            .hits
            .into_iter()
            .map(|hit| {
                let search_edition = index
                    .edition_slug(hit.search_edition)
                    .ok_or_else(|| {
                        AppError::Internal("Search index returned an unknown edition".into())
                    })?
                    .to_string();
                let text_unit_slugs = hit
                    .text_units
                    .into_iter()
                    .map(|id| {
                        index
                            .text_unit_slug(id)
                            .ok_or_else(|| {
                                AppError::Internal(
                                    "Search index returned an unknown text unit".into(),
                                )
                            })
                            .map(str::to_string)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let mut matched_editions: Vec<String> = Vec::new();
                for key in &hit.hot_token_keys {
                    let edition = index.edition_slug(key.edition).ok_or_else(|| {
                        AppError::Internal("Search index returned an unknown token edition".into())
                    })?;
                    if !matched_editions.iter().any(|e| e == edition) {
                        matched_editions.push(edition.to_string());
                    }
                }
                Ok(SearchHit {
                    search_edition,
                    display_ref: Vec::new(),
                    text_unit_slugs,
                    matched_editions,
                    hot_token_keys: format_token_keys(index.as_ref(), &hit.hot_token_keys)?,
                    warm_token_keys: format_token_keys(index.as_ref(), &hit.warm_token_keys)?,
                })
            })
            .collect::<Result<Vec<_>, AppError>>()?;

        Ok((hits, output.total))
    }

    /// Text units selected by a range, over every requested edition.
    ///
    /// The search itself runs across all of `editions`, so the range must too;
    /// resolving it against the primary alone made the result count depend on
    /// edition order (bible.sblgnt first turned `range=ot` into an empty mask).
    /// The primary edition still decides ordering and versification, downstream.
    pub async fn range_text_unit_mask(
        &self,
        editions: &[String],
        range_filter: &RangeFilter,
    ) -> Result<TextUnitMask, AppError> {
        let index = self.index().await?;
        let clauses = range_filter
            .clauses
            .iter()
            .map(index_range_clause)
            .collect::<Result<Vec<_>, _>>()?;

        let artifacts = self
            .artifacts
            .as_ref()
            .ok_or_else(|| AppError::Internal("range search needs artifacts".into()))?;
        let spines: Vec<(&str, &str)> = editions
            .iter()
            .map(|edition| {
                artifacts
                    .order_tradition(edition)
                    .map(|tradition| (edition.as_str(), tradition))
                    .ok_or_else(|| AppError::BadRequest(format!("Unknown edition slug: {edition}")))
            })
            .collect::<Result<_, _>>()?;

        // Resolution belongs to the spine, which already answers exactly this
        // for /v1/text; the search index only has to turn slugs into a mask.
        // Editions the spine does not know fall back to the index's own
        // partitions below, and the two masks are unioned.
        let mut mask = TextUnitMask::default();
        let mut unspined: Vec<(&str, &str)> = spines.clone();
        if let Some(spine) = self.artifacts.as_ref().map(|a| &a.range) {
            let (spined, rest): (Vec<_>, Vec<_>) = spines
                .iter()
                .copied()
                .partition(|(edition, tradition)| spine.has_spine(edition, tradition));
            unspined = rest;
            if !spined.is_empty() {
                let ids = spine.slug_ids_for_clauses_in(&spined, &clauses);
                // Both sides index the same slugs.txt, so a mapped index takes
                // the ids as they are. A database-built index numbers text units
                // its own way and has to go through the slug.
                mask = if index.is_mapped() {
                    index.text_unit_mask_from_ids(&ids)
                } else {
                    let slugs: Vec<&str> = ids.iter().filter_map(|id| spine.slug_at(*id)).collect();
                    index.text_unit_mask(slugs)
                };
            }
        }

        for (edition, tradition) in unspined {
            if let Some(edition_id) = index.edition_id(edition) {
                mask.union_with(index.range_mask(edition_id, tradition, &clauses));
            }
        }
        Ok(mask)
    }

    pub async fn index(&self) -> Result<Arc<SearchIndex>, AppError> {
        self.index
            .get_or_try_init(|| async { self.build_index().await.map(Arc::new) })
            .await
            .cloned()
    }

    async fn build_index(&self) -> Result<SearchIndex, AppError> {
        let started = Instant::now();

        // Mapping the artifacts replaces the whole load below: no export, no
        // parse, no heap-resident postings.
        if let Some(dir) = CONFIG.artifact_dir.as_deref() {
            let index = MappedIndex::open(Path::new(dir))
                .map_err(|err| AppError::Internal(format!("opening search artifacts: {err}")))?;
            tracing::info!(
                tokens = index.token_count(),
                elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
                "Mapped search index"
            );
            return Ok(SearchIndex::from_artifacts(index));
        }

        let mut builder = SearchIndexBuilder::new();

        let editions: Vec<EditionSlugRow> = self
            .db
            .query_fetch_all("SELECT edition_slug FROM textual_editions ORDER BY edition_slug")
            .await?;
        for row in editions {
            builder.add_edition(&row.edition_slug);
        }

        let ordering: Vec<TraditionOrderingRow> = self
            .db
            .query_fetch_all(
                "SELECT text_unit_slug, corpus, position_in_default, position_in_bhs, position_in_lxx \
                 FROM tradition_ordering_index \
                 ORDER BY text_unit_slug",
            )
            .await?;
        for row in ordering {
            builder.add_text_unit(
                &row.text_unit_slug,
                &row.corpus,
                row.position_in_default.unwrap_or(0),
                row.position_in_bhs.unwrap_or(0),
                row.position_in_lxx.unwrap_or(0),
            );
        }

        let range_rows = self.load_range_references(&mut builder).await?;
        let token_rows = self.load_tokens(&mut builder).await?;
        let index = builder.finish();
        tracing::info!(
            token_rows,
            range_rows,
            elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
            "Built bitmap search index"
        );

        Ok(index)
    }

    async fn load_tokens(&self, builder: &mut SearchIndexBuilder) -> Result<usize, AppError> {
        let select_features = TOKEN_FEATURES
            .iter()
            .map(|(_, column)| *column)
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT token_uuid, textual_edition_slug, token_id, text_unit_slug, \
                    verse_id, sentence_node_id, clause_node_id, phrase_node_id, {select_features} \
             FROM tokens \
             ORDER BY token_uuid"
        );

        let bytes = self.db.query_fetch_bytes(&sql, "TabSeparatedRaw").await?;
        let text = String::from_utf8(bytes).map_err(|err| {
            AppError::Internal(format!("Search index token export was not UTF-8: {err}"))
        })?;

        let mut rows = 0usize;
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let cols = line.split('\t').collect::<Vec<_>>();
            if cols.len() != 8 + TOKEN_FEATURES.len() {
                return Err(AppError::Internal(format!(
                    "Search index token export returned {} columns; expected {}",
                    cols.len(),
                    8 + TOKEN_FEATURES.len()
                )));
            }

            let features = TOKEN_FEATURES
                .iter()
                .enumerate()
                .map(|(offset, (feature_key, _))| (*feature_key, cols[8 + offset]))
                .collect::<Vec<_>>();

            builder
                .add_token(TokenRecord {
                    token_uuid: parse_u32(cols[0], "token_uuid")?,
                    edition_slug: cols[1],
                    token_id: parse_u32(cols[2], "token_id")?,
                    text_unit_slug: cols[3],
                    verse_id: parse_u64(cols[4], "verse_id")?,
                    sentence_id: parse_u64(cols[5], "sentence_node_id")?,
                    clause_id: parse_u64(cols[6], "clause_node_id")?,
                    phrase_id: parse_u64(cols[7], "phrase_node_id")?,
                    features,
                })
                .map_err(|err| AppError::Internal(err.to_string()))?;
            rows += 1;
        }

        Ok(rows)
    }

    async fn load_range_references(
        &self,
        builder: &mut SearchIndexBuilder,
    ) -> Result<usize, AppError> {
        let sql = r#"
            SELECT
                textual_edition_slug,
                order_tradition_slug,
                text_unit_slug,
                corpus,
                verse_id,
                verse_reference
            FROM ref_text_unit_lookup
            ORDER BY textual_edition_slug, order_tradition_slug, verse_id, text_unit_slug
        "#;

        let bytes = self.db.query_fetch_bytes(sql, "JSONEachRow").await?;
        let text = String::from_utf8(bytes).map_err(|err| {
            AppError::Internal(format!(
                "Search index range-reference export was not UTF-8: {err}"
            ))
        })?;

        let mut row_count = 0usize;
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let row: RangeIndexRow = serde_json::from_str(line).map_err(|err| {
                AppError::Internal(format!("Search index range-reference export failed: {err}"))
            })?;
            builder.add_range_reference(RangeReferenceRecord {
                edition_slug: &row.textual_edition_slug,
                order_tradition_slug: &row.order_tradition_slug,
                text_unit_slug: &row.text_unit_slug,
                corpus: &row.corpus,
                verse_id: row.verse_id,
                verse_reference: row.verse_reference.iter().map(String::as_str).collect(),
            });
            row_count += 1;
        }

        Ok(row_count)
    }
}

impl From<SearchScope> for ScopeKind {
    fn from(scope: SearchScope) -> Self {
        match scope {
            SearchScope::Phrase => ScopeKind::Phrase,
            SearchScope::Clause => ScopeKind::Clause,
            SearchScope::Sentence => ScopeKind::Sentence,
            SearchScope::Verse => ScopeKind::Verse,
            SearchScope::Parallel => ScopeKind::Parallel,
        }
    }
}

fn index_term(term: SearchTerm) -> IndexSearchTerm {
    IndexSearchTerm {
        inverted: term.inverted,
        features: term
            .features
            .into_iter()
            .map(|(key, value)| (normalize_feature_key(&key).to_string(), value))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn index_range_clause(clause: &ParsedRangeClause) -> Result<RangeClause, AppError> {
    match clause {
        ParsedRangeClause::Corpus(corpus) => Ok(RangeClause::Corpus {
            corpus_ids: corpus
                .corpus_ids()
                .into_iter()
                .map(str::to_string)
                .collect(),
        }),
        ParsedRangeClause::Book { book } => Ok(RangeClause::Book {
            book_tokens: book.reference_tokens.clone(),
        }),
        ParsedRangeClause::BookRange { books, .. } => Ok(RangeClause::Book {
            book_tokens: books
                .iter()
                .flat_map(|book| book.reference_tokens.clone())
                .collect(),
        }),
        ParsedRangeClause::ChapterRange {
            book,
            start_chapter,
            end_chapter,
        } => Ok(RangeClause::ChapterRange {
            book_tokens: book.reference_tokens.clone(),
            start_chapter: *start_chapter,
            end_chapter: *end_chapter,
        }),
        ParsedRangeClause::Reference(reference) => match &reference.selector {
            ReferenceSelector::Chapter { book, chapter } => Ok(RangeClause::ChapterRange {
                book_tokens: book.reference_tokens.clone(),
                start_chapter: *chapter,
                end_chapter: *chapter,
            }),
            ReferenceSelector::Exact { book, tail } if tail.len() == 1 => {
                Ok(RangeClause::ChapterLabel {
                    book_tokens: book.reference_tokens.clone(),
                    chapter_label: tail[0].clone(),
                })
            }
            ReferenceSelector::Exact { .. } => Ok(RangeClause::Exact {
                references: reference.exact_references(),
            }),
            ReferenceSelector::Range { .. } => {
                let (start_references, end_references) = reference
                    .range_reference_candidates()
                    .ok_or_else(|| AppError::Internal("Expected range reference".into()))?;
                Ok(RangeClause::VerseRange {
                    start_references,
                    end_references,
                })
            }
        },
    }
}

fn normalize_feature_key(key: &str) -> &str {
    match key {
        "case_" => "case",
        other => other,
    }
}

fn format_token_keys(index: &SearchIndex, keys: &[TokenKey]) -> Result<Vec<String>, AppError> {
    keys.iter()
        .map(|key| {
            let edition = index.edition_slug(key.edition).ok_or_else(|| {
                AppError::Internal("Search index returned an unknown token edition".into())
            })?;
            Ok(format!("{}:{}", edition, key.token_id))
        })
        .collect()
}

fn parse_u32(value: &str, name: &str) -> Result<u32, AppError> {
    value
        .parse::<u32>()
        .map_err(|err| AppError::Internal(format!("Invalid {name} in token export: {err}")))
}

fn parse_u64(value: &str, name: &str) -> Result<u64, AppError> {
    value
        .parse::<u64>()
        .map_err(|err| AppError::Internal(format!("Invalid {name} in token export: {err}")))
}
