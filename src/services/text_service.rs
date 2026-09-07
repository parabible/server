use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use clickhouse::Row;
use serde::Deserialize;
use tokio::sync::RwLock;

use crate::artifacts::{Artifacts, RangeIndex};
use crate::db::client::DbClient;
use crate::db::models::TextUnitContentRow;
use crate::error::AppError;
use crate::models::domain::{
    Book, EditionContent, NavigationInfo, RangeInfo, SearchResultRow, TextResponse,
};
use crate::models::reference::{
    corpus_rank, format_reference, format_reference_range, lookup_book_by_reference_token,
    ParsedReference, ReferenceGranularity, ReferenceSelector, VerseReference,
};
use crate::services::search_service::SearchHit;
use crate::validation::escape_sql_string;

#[derive(Debug, Clone)]
struct OrderedVerse {
    textual_edition_slug: String,
    order_tradition_slug: String,
    verse_id: u32,
    verse_reference: VerseReference,
    text_unit_slugs: Vec<String>,
    corpus: String,
    corpus_rank: u8,
    order_in_tradition: u32,
}

#[derive(Debug, Clone, Row, Deserialize)]
struct OrderedVerseRow {
    textual_edition_slug: String,
    order_tradition_slug: String,
    verse_id: u32,
    verse_reference: Vec<String>,
    text_unit_slugs: Vec<String>,
    corpus: String,
    corpus_rank: u8,
    order_in_tradition: u32,
}

/// One edition's first sighting of a chapter label within a book. `min_verse_id`
/// orders labels within that edition only; verse ids are not comparable across
/// editions.
#[derive(Debug, Clone, Row, Deserialize)]
struct BookChapterRow {
    textual_edition_slug: String,
    book_token: String,
    chapter_label: String,
    min_verse_id: u32,
}

#[derive(Debug, Clone, Row, Deserialize)]
struct BookSectionRow {
    section_label: String,
    min_verse_id: u32,
}

#[derive(Debug, Clone, Row, Deserialize)]
struct RefDelimitersRow {
    ref_delimiters: Vec<String>,
}

/// Lightweight ref_lookup row for cross-edition search result assembly.
#[derive(Debug, Clone, Row, Deserialize)]
struct DisplayRefRow {
    textual_edition_slug: String,
    verse_id: u32,
    verse_reference: Vec<String>,
    text_unit_slugs: Vec<String>,
}

pub struct TextService {
    db: DbClient,
    /// Every edition's (book, chapter label, first verse_id) rows; the books
    /// lists for any set of editions are derived from it.
    chapter_rows_cache: RwLock<Option<Arc<Vec<BookChapterRow>>>>,
    /// textual_editions holds 23 rows and never changes at runtime, so the
    /// per-request delimiter lookup is pure overhead.
    ref_delimiters_cache: RwLock<HashMap<String, Vec<String>>>,
    /// When present, reference resolution reads the spine instead of issuing
    /// ref_ordering queries. Absent keeps the ClickHouse path.
    artifacts: Option<Arc<Artifacts>>,
}

#[derive(Debug, Clone)]
struct DriverContext {
    edition: String,
    order_tradition: &'static str,
    verses: Vec<OrderedVerse>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct OrderSlot {
    corpus_rank: u8,
    order_in_tradition: u32,
}

#[derive(Debug, Clone)]
struct DriverSlotGroup {
    slot: OrderSlot,
    text_unit_slugs: Vec<String>,
}

impl OrderedVerse {
    fn slot(&self) -> OrderSlot {
        OrderSlot {
            corpus_rank: self.corpus_rank,
            order_in_tradition: self.order_in_tradition,
        }
    }
}

impl TextService {
    pub fn new(db: DbClient) -> Self {
        Self::with_artifacts(db, None)
    }

    pub fn with_artifacts(db: DbClient, artifacts: Option<Arc<Artifacts>>) -> Self {
        Self {
            db,
            chapter_rows_cache: RwLock::new(None),
            ref_delimiters_cache: RwLock::new(HashMap::new()),
            artifacts,
        }
    }

    /// The spine covers this (edition, tradition) pair, so resolution can skip
    /// ClickHouse entirely.
    fn spine_for(&self, edition: &str, tradition: &str) -> Option<&RangeIndex> {
        let index = &self.artifacts.as_ref()?.range;
        index.has_spine(edition, tradition).then_some(index)
    }

    /// Reference resolution from the positional spine.
    ///
    /// Mirrors the SQL branches exactly: a chapter or partial reference resolves
    /// to a prefix span, an exact reference to a single position, and a range to
    /// the inclusive slice between its endpoints.
    fn resolve_reference_from_spine(
        index: &RangeIndex,
        edition: &str,
        tradition: &str,
        reference: &ParsedReference,
    ) -> Result<Option<Vec<OrderedVerse>>, AppError> {
        // A prefix span bounds the scan, but it must not define the result: a
        // chapter's verses are not always positionally contiguous. The LXX order
        // parks MT-only verses where they have no LXX counterpart -- org.jer.46.1
        // sits 722 positions from org.jer.46.2 -- so slicing the span would return
        // the whole intervening block. Collect the accepted prefixes alongside it
        // and filter, which is what the SQL branches do.
        let mut accepted: Vec<Vec<String>> = Vec::new();
        let span = match &reference.selector {
            ReferenceSelector::Chapter { book, chapter } => book
                .reference_tokens
                .iter()
                .map(|token| vec![token.clone(), chapter.to_string()])
                .inspect(|prefix| accepted.push(prefix.clone()))
                .filter_map(|prefix| index.prefix_span(edition, tradition, &prefix))
                .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))),
            ReferenceSelector::Exact { book, tail } if tail.len() == 1 => book
                .reference_tokens
                .iter()
                .map(|token| vec![token.clone(), tail[0].clone()])
                .inspect(|prefix| accepted.push(prefix.clone()))
                .filter_map(|prefix| index.prefix_span(edition, tradition, &prefix))
                .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))),
            ReferenceSelector::Exact { .. } => reference
                .exact_references()
                .iter()
                .filter_map(|candidate| index.position_of(edition, tradition, candidate))
                .min()
                .map(|pos| (pos, pos)),
            ReferenceSelector::Range { .. } => {
                let (start_candidates, end_candidates) = reference
                    .range_reference_candidates()
                    .ok_or_else(|| AppError::Internal("Expected range reference".into()))?;
                let start = index.first_position_of_any(edition, tradition, &start_candidates);
                let end = index.first_position_of_any(edition, tradition, &end_candidates);
                let (Some(start), Some(end)) = (start, end) else {
                    // A missing endpoint means this edition does not carry the
                    // reference; the caller tries the next candidate edition and
                    // reports NotFound only if every one comes up empty.
                    return Ok(Some(Vec::new()));
                };
                // Bound by verse_id, not by position: an edition's label order and
                // its reading order can disagree (bible.brenton carries LXX labels
                // under the `default` tradition), and the caller asked for a span of
                // labels.
                let (Some(start_id), Some(end_id)) = (
                    index.verse_id_at(edition, tradition, start),
                    index.verse_id_at(edition, tradition, end),
                ) else {
                    return Ok(Some(Vec::new()));
                };
                if start_id > end_id {
                    return Err(AppError::InvalidReference(format!(
                        "Invalid range: {}",
                        reference.input
                    )));
                }
                let verses = index
                    .positions_with_verse_id_between(edition, tradition, start_id, end_id)
                    .into_iter()
                    .filter_map(|pos| index.verse_at(edition, tradition, pos))
                    .map(|verse| OrderedVerse {
                        textual_edition_slug: edition.to_string(),
                        order_tradition_slug: tradition.to_string(),
                        verse_id: verse.verse_id,
                        verse_reference: verse.verse_reference,
                        text_unit_slugs: verse.text_unit_slugs,
                        corpus: verse.corpus,
                        corpus_rank: verse.corpus_rank,
                        order_in_tradition: verse.order_in_tradition,
                    })
                    .collect();
                return Ok(Some(verses));
            }
        };

        let Some((lo, hi)) = span else {
            return Ok(Some(Vec::new()));
        };
        Ok(Some(
            index
                .slice(edition, tradition, lo, hi)
                .into_iter()
                .filter(|verse| {
                    // Only the prefix branches populate `accepted`; an exact
                    // reference resolves to a single position that is already the
                    // answer, so there is nothing to filter against.
                    accepted.is_empty()
                        || accepted.iter().any(|prefix| {
                            verse.verse_reference.len() >= prefix.len()
                                && verse.verse_reference[..prefix.len()] == prefix[..]
                        })
                })
                .map(|verse| OrderedVerse {
                    textual_edition_slug: edition.to_string(),
                    order_tradition_slug: tradition.to_string(),
                    verse_id: verse.verse_id,
                    verse_reference: verse.verse_reference,
                    text_unit_slugs: verse.text_unit_slugs,
                    corpus: verse.corpus,
                    corpus_rank: verse.corpus_rank,
                    order_in_tradition: verse.order_in_tradition,
                })
                .collect(),
        ))
    }

    /// Which ordering tradition an edition reads in.
    ///
    /// The rule is "does this edition carry LXX versification?", which is exactly
    /// `textual_editions.spine_edition = 'LXX'`. Comparing the two across all 23
    /// editions, the previous explicit list agreed everywhere except two LXX-spine
    /// editions it had simply omitted:
    ///
    ///   bible.brenton            read in Hebrew order, so EXO 39:2 landed after
    ///                            39:1 instead of before 37:1 (147 label-order
    ///                            inversions under lxx vs 154 under default)
    ///   bible.rahlfs_lxx.tob_s   no observable effect today -- Tobit's orderings
    ///                            are identical under all three traditions -- but
    ///                            inconsistent with its sibling variants
    ///
    /// Matching the rahlfs_lxx family by prefix rather than enumerating it is what
    /// stops the next variant being missed the same way.
    ///
    /// Note that `bhs` and `default` currently produce identical orderings for
    /// every edition; the distinction is kept because it is meaningful, not because
    /// it is load-bearing today.
    pub fn order_tradition_slug_for(primary_edition: &str) -> &'static str {
        match primary_edition {
            "bible.bhsa" | "bible.jps" => "bhs",
            edition
                if edition.starts_with("bible.rahlfs_lxx")
                    || edition == "bible.brenton"
                    || edition == "bible.en_lxx" =>
            {
                "lxx"
            }
            _ => "default",
        }
    }

    /// Books and chapter labels covered by `editions`, merged in the order the
    /// editions were requested: the first edition's chapter order is the base
    /// and each later edition slots its extra labels in after the label that
    /// precedes them in its own reading order.
    pub async fn get_books_for_editions(&self, editions: &[String]) -> Result<Vec<Book>, AppError> {
        if editions.is_empty() {
            return self.get_all_books_with_max_chapters().await;
        }

        let rows = self.chapter_rows().await?;
        let mut ordered: Vec<BookChapterRow> = Vec::new();
        for edition in editions {
            ordered.extend(
                rows.iter()
                    .filter(|row| row.textual_edition_slug == *edition)
                    .cloned(),
            );
        }
        Ok(build_books_from_chapter_rows(ordered))
    }

    pub async fn get_all_books_with_max_chapters(&self) -> Result<Vec<Book>, AppError> {
        let rows = self.chapter_rows().await?;
        Ok(build_books_from_chapter_rows(rows.as_ref().clone()))
    }

    /// Every edition's chapter rows, sorted by edition, book, then the edition's
    /// own verse_id. Fetched once per process.
    async fn chapter_rows(&self) -> Result<Arc<Vec<BookChapterRow>>, AppError> {
        {
            let cache = self.chapter_rows_cache.read().await;
            if let Some(rows) = &*cache {
                return Ok(Arc::clone(rows));
            }
        }

        let rows: Vec<BookChapterRow> = if let Some(spine) = self.artifacts.as_ref().map(|a| &a.range)
        {
            spine
                .book_chapters()
                .into_iter()
                .map(
                    |(textual_edition_slug, book_token, chapter_label, min_verse_id)| BookChapterRow {
                        textual_edition_slug,
                        book_token,
                        chapter_label,
                        min_verse_id,
                    },
                )
                .collect()
        } else {
            let sql = r#"
            SELECT
                textual_edition_slug,
                verse_reference[1] AS book_token,
                verse_reference[2] AS chapter_label,
                min(verse_id) AS min_verse_id
            FROM ref_lookup
            WHERE length(verse_reference) >= 2
            GROUP BY textual_edition_slug, book_token, chapter_label
            ORDER BY textual_edition_slug, book_token, min_verse_id, chapter_label
        "#;
            self.db.query_fetch_all(sql).await?
        };
        let rows = Arc::new(rows);

        {
            let mut cache = self.chapter_rows_cache.write().await;
            *cache = Some(Arc::clone(&rows));
        }

        Ok(rows)
    }

    pub async fn get_text_response(
        &self,
        editions: &[String],
        reference: &ParsedReference,
    ) -> Result<TextResponse, AppError> {
        if editions.is_empty() {
            return Err(AppError::BadRequest("No editions specified".into()));
        }

        let driver_context = self
            .resolve_reference_for_editions(editions, reference)
            .await?;
        let DriverContext {
            edition: primary_edition,
            order_tradition,
            verses: driver_verses,
        } = driver_context;

        let driver_slot_groups = collect_driver_slot_groups(&driver_verses);
        let first_driver_slot = driver_slot_groups
            .first()
            .map(|group| group.slot)
            .ok_or_else(|| {
                AppError::Internal("Resolved reference without ordered verses".into())
            })?;
        let last_driver_slot = driver_slot_groups
            .last()
            .map(|group| group.slot)
            .ok_or_else(|| {
                AppError::Internal("Resolved reference without ordered verses".into())
            })?;
        let driver_slug_set = unique_slugs(
            driver_slot_groups
                .iter()
                .flat_map(|group| group.text_unit_slugs.iter().cloned()),
        );
        // These three do not depend on each other: the delimiters are a property of the
        // driver edition, the upper bound of the last driver slot, and the slug-overlap
        // verses of the driver slug set. Previously they ran as three serial round trips.
        let (delimiters, next_slot, overlap_verses) = tokio::try_join!(
            self.get_ref_delimiters(&primary_edition),
            self.fetch_next_ordered_slot(&primary_edition, order_tradition, last_driver_slot),
            self.fetch_ordered_verses_for_slug_overlap(editions, order_tradition, &driver_slug_set),
        )?;

        // When the driver has nothing after the requested range -- the last chapter
        // of its last book -- the window must still stop at the driver's last slot.
        // Leaving it unbounded swept in every later slot from the other display
        // editions: MAL 3:24 with bhsa+net returned 1.8 MB containing the entire
        // New Testament, and REV 22 with an LXX edition alongside returned 7 MB.
        let upper_bound = next_slot.or(Some(OrderSlot {
            corpus_rank: last_driver_slot.corpus_rank,
            order_in_tradition: last_driver_slot.order_in_tradition.saturating_add(1),
        }));

        let mut display_verses = self
            .fetch_display_verses(editions, order_tradition, first_driver_slot, upper_bound)
            .await?;

        if let Some(last_driver_verse) = driver_verses.last() {
            trim_beyond_driver_tail(&mut display_verses, last_driver_slot, last_driver_verse);
        }

        display_verses.extend(overlap_verses);
        display_verses = dedupe_verses_by_tradition(display_verses, order_tradition);
        display_verses.sort_by(|left, right| {
            left.slot()
                .cmp(&right.slot())
                .then_with(|| left.textual_edition_slug.cmp(&right.textual_edition_slug))
                .then_with(|| left.verse_id.cmp(&right.verse_id))
        });
        let content_slugs = unique_slugs(
            display_verses
                .iter()
                .flat_map(|verse| verse.text_unit_slugs.iter().cloned()),
        );
        // Content fetch and navigation are independent of each other.
        let (text_units, navigation) = tokio::try_join!(
            self.fetch_text_units(editions, &content_slugs),
            self.calculate_navigation(
                &primary_edition,
                order_tradition,
                reference,
                &driver_verses,
                &delimiters,
            ),
        )?;
        let rows =
            self.assemble_text_rows(editions, &driver_slot_groups, &display_verses, &text_units);

        let first_ref = driver_verses.first().unwrap().verse_reference.clone();
        let last_ref = driver_verses.last().unwrap().verse_reference.clone();

        Ok(TextResponse {
            range: RangeInfo {
                start: format_reference(&first_ref, &delimiters),
                end: format_reference(&last_ref, &delimiters),
            },
            navigation,
            rows,
        })
    }

    async fn resolve_reference_for_editions(
        &self,
        editions: &[String],
        reference: &ParsedReference,
    ) -> Result<DriverContext, AppError> {
        // Resolve every candidate edition concurrently. `choose_driver_context` still
        // picks the first edition with content in the caller's order, so the outcome is
        // unchanged; only the round trips overlap.
        let resolutions = futures::future::join_all(editions.iter().map(|edition| {
            let order_tradition = Self::order_tradition_slug_for(edition);
            async move {
                let resolution = self
                    .resolve_reference(edition, order_tradition, reference)
                    .await;
                (edition.clone(), order_tradition, resolution)
            }
        }))
        .await;

        Self::choose_driver_context(resolutions, &reference.input)
    }

    fn choose_driver_context(
        candidates: Vec<(String, &'static str, Result<Vec<OrderedVerse>, AppError>)>,
        input_reference: &str,
    ) -> Result<DriverContext, AppError> {
        for (edition, order_tradition, resolution) in candidates {
            match resolution {
                Ok(verses) if !verses.is_empty() => {
                    return Ok(DriverContext {
                        edition,
                        order_tradition,
                        verses,
                    });
                }
                Ok(_) | Err(AppError::NotFound(_)) => continue,
                Err(err) => return Err(err),
            }
        }

        Err(AppError::NotFound(format!(
            "No content found for reference '{}'",
            input_reference
        )))
    }

    pub async fn build_search_result_rows(
        &self,
        editions: &[String],
        primary_edition: &str,
        hits: &[SearchHit],
    ) -> Result<Vec<SearchResultRow>, AppError> {
        if editions.is_empty() || hits.is_empty() {
            return Ok(vec![]);
        }

        // Collect all unique text_unit_slugs across all hits for a single batch fetch
        let all_hit_slugs: Vec<String> = unique_slugs(
            hits.iter()
                .flat_map(|hit| hit.text_unit_slugs.iter().cloned()),
        );

        // Editions that matched but are not displayed still need a verse
        // reference: when no display edition covers the hit (Tobit with the NET
        // as primary, say) the matched edition's own reference labels the row.
        let hidden_match_editions: Vec<String> = hits
            .iter()
            .flat_map(|hit| hit.matched_editions.iter())
            .filter(|edition| !editions.contains(edition))
            .fold(Vec::new(), |mut acc, edition| {
                if !acc.contains(edition) {
                    acc.push(edition.clone());
                }
                acc
            });
        let mut ref_editions: Vec<String> = editions.to_vec();
        ref_editions.extend(hidden_match_editions.iter().cloned());

        // Fetch ref_lookup rows for all display editions that overlap with hit slugs
        let order_tradition = Self::order_tradition_slug_for(primary_edition);
        let display_refs = self
            .fetch_display_refs_by_slugs(&ref_editions, order_tradition, &all_hit_slugs)
            .await?;

        // Fetch text_unit content for all slugs across all display editions
        let all_display_slugs: Vec<String> = unique_slugs(
            display_refs
                .iter()
                .filter(|dr| editions.contains(&dr.textual_edition_slug))
                .flat_map(|dr| dr.text_unit_slugs.iter().cloned()),
        );
        let text_units = self.fetch_text_units(editions, &all_display_slugs).await?;
        let units_by_key = index_text_units(&text_units);

        let mut rows = Vec::with_capacity(hits.len());
        for hit in hits {
            let hit_slug_set: HashSet<&String> = hit.text_unit_slugs.iter().collect();

            // Find ref_lookup rows for each display edition that share slugs with this hit
            let hit_display_refs: Vec<&DisplayRefRow> = display_refs
                .iter()
                .filter(|dr| {
                    dr.text_unit_slugs
                        .iter()
                        .any(|slug| hit_slug_set.contains(slug))
                })
                .collect();

            let mut editions_content = build_edition_content_from_display_refs(
                editions,
                &display_refs,
                &hit_slug_set,
                &units_by_key,
            );

            // Inject "temp" markers into content_json for every edition with
            // matching edition-qualified token IDs.
            inject_temp_markers(
                &mut editions_content,
                &hit.hot_token_keys,
                &hit.warm_token_keys,
            );

            // display_ref comes directly from the search query (search edition's verse_reference)
            let display_ref = if hit.display_ref.is_empty() {
                // Fallback: the primary edition's reference, then any other
                // display edition's, then a matched-but-undisplayed edition's.
                // `ref_editions` is already in that priority order.
                ref_editions
                    .iter()
                    .find_map(|edition| {
                        hit_display_refs
                            .iter()
                            .find(|dr| dr.textual_edition_slug == *edition)
                            .map(|dr| dr.verse_reference.clone())
                    })
                    .unwrap_or_default()
            } else {
                hit.display_ref.clone()
            };

            let hidden_match_editions: Vec<String> = hit
                .matched_editions
                .iter()
                .filter(|edition| !editions.contains(edition))
                .cloned()
                .collect();

            rows.push(SearchResultRow {
                display_ref,
                search_edition: hit.search_edition.clone(),
                hidden_match_editions,
                editions: editions_content,
            });
        }

        Ok(rows)
    }

    async fn get_ref_delimiters(&self, edition: &str) -> Result<Vec<String>, AppError> {
        {
            let cache = self.ref_delimiters_cache.read().await;
            if let Some(delimiters) = cache.get(edition) {
                return Ok(delimiters.clone());
            }
        }
        let delimiters = self.fetch_ref_delimiters(edition).await?;
        self.ref_delimiters_cache
            .write()
            .await
            .insert(edition.to_string(), delimiters.clone());
        Ok(delimiters)
    }

    async fn fetch_ref_delimiters(&self, edition: &str) -> Result<Vec<String>, AppError> {
        // meta.json carries the same column. Without this, a cold server with
        // artifacts still could not answer /v1/text until this one query ran.
        if let Some(artifacts) = &self.artifacts {
            let found = artifacts
                .docs
                .meta
                .get("textual_editions")
                .and_then(|v| v.as_array())
                .and_then(|rows| {
                    rows.iter().find(|row| {
                        row.get("edition_slug").and_then(|v| v.as_str()) == Some(edition)
                    })
                })
                .and_then(|row| row.get("ref_delimiters"))
                .and_then(|v| v.as_array())
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect::<Vec<_>>()
                });
            if let Some(delimiters) = found {
                return Ok(delimiters);
            }
        }

        let sql = format!(
            "SELECT ref_delimiters FROM textual_editions WHERE edition_slug = '{}' LIMIT 1",
            escape_sql_string(edition)
        );
        let row: RefDelimitersRow = self.db.query_fetch_one(&sql).await?;
        Ok(row.ref_delimiters)
    }

    async fn resolve_reference(
        &self,
        primary_edition: &str,
        order_tradition: &str,
        reference: &ParsedReference,
    ) -> Result<Vec<OrderedVerse>, AppError> {
        if let Some(index) = self.spine_for(primary_edition, order_tradition) {
            if let Some(verses) =
                Self::resolve_reference_from_spine(index, primary_edition, order_tradition, reference)?
            {
                return Ok(verses);
            }
        }

        match &reference.selector {
            ReferenceSelector::Chapter { book, chapter } => {
                let book_tokens = sql_string_list(&book.reference_tokens);
                let condition = format!(
                    "length(ro.verse_reference) >= 2 AND ro.verse_reference[1] IN ({}) AND toUInt32OrZero(ro.verse_reference[2]) = {}",
                    book_tokens, chapter
                );
                self.fetch_ordered_verses_by_condition(primary_edition, order_tradition, &condition)
                    .await
            }
            ReferenceSelector::Exact { book, tail } if tail.len() == 1 => {
                let condition = format!(
                    "length(ro.verse_reference) >= 2 AND ro.verse_reference[1] IN ({}) AND ro.verse_reference[2] = '{}'",
                    sql_string_list(&book.reference_tokens),
                    escape_sql_string(&tail[0]),
                );
                self.fetch_ordered_verses_by_condition(primary_edition, order_tradition, &condition)
                    .await
            }
            ReferenceSelector::Exact { .. } => {
                let condition =
                    exact_reference_condition("ro.verse_reference", &reference.exact_references());
                self.fetch_ordered_verses_by_condition(primary_edition, order_tradition, &condition)
                    .await
            }
            ReferenceSelector::Range { .. } => {
                let (start_candidates, end_candidates) = reference
                    .range_reference_candidates()
                    .ok_or_else(|| AppError::Internal("Expected range reference".into()))?;
                // Both endpoints are independent point lookups; a range reference
                // previously cost three serial round trips per candidate edition.
                let (start, end) = tokio::try_join!(
                    self.fetch_exact_verse(primary_edition, order_tradition, &start_candidates),
                    self.fetch_exact_verse(primary_edition, order_tradition, &end_candidates),
                )?;
                let not_found =
                    || AppError::NotFound(format!("Reference '{}' not found", reference.input));
                let start = start.ok_or_else(not_found)?;
                let end = end.ok_or_else(not_found)?;

                if start.verse_id > end.verse_id {
                    return Err(AppError::InvalidReference(format!(
                        "Invalid range: {}",
                        reference.input
                    )));
                }

                let condition = format!(
                    "ro.verse_id BETWEEN {} AND {}",
                    start.verse_id, end.verse_id
                );
                self.fetch_ordered_verses_by_condition(primary_edition, order_tradition, &condition)
                    .await
            }
        }
    }

    async fn fetch_exact_verse(
        &self,
        primary_edition: &str,
        order_tradition: &str,
        candidates: &[VerseReference],
    ) -> Result<Option<OrderedVerse>, AppError> {
        let condition = exact_reference_condition("ro.verse_reference", candidates);
        let rows = self
            .fetch_ordered_verses_by_condition(primary_edition, order_tradition, &condition)
            .await?;
        Ok(rows.into_iter().next())
    }

    async fn fetch_ordered_verses_by_condition(
        &self,
        edition: &str,
        order_tradition: &str,
        condition: &str,
    ) -> Result<Vec<OrderedVerse>, AppError> {
        let sql = self.ordered_verses_query(
            order_tradition,
            &format!("ro.textual_edition_slug = '{}'", escape_sql_string(edition)),
            condition,
        );
        let rows: Vec<OrderedVerseRow> = self.db.query_fetch_all(&sql).await?;
        Ok(rows.into_iter().map(OrderedVerse::from).collect())
    }

    async fn fetch_ordered_verses_for_slug_overlap(
        &self,
        editions: &[String],
        order_tradition: &str,
        slugs: &[String],
    ) -> Result<Vec<OrderedVerse>, AppError> {
        if let Some(artifacts) = &self.artifacts {
            let index = &artifacts.range;
            if editions
                .iter()
                .all(|edition| index.has_spine(edition, order_tradition))
            {
                let mut verses = Vec::new();
                for edition in editions {
                    for pos in index.positions_for_slugs(edition, order_tradition, slugs) {
                        if let Some(verse) = index.verse_at(edition, order_tradition, pos) {
                            verses.push(OrderedVerse {
                                textual_edition_slug: edition.clone(),
                                order_tradition_slug: order_tradition.to_string(),
                                verse_id: verse.verse_id,
                                verse_reference: verse.verse_reference,
                                text_unit_slugs: verse.text_unit_slugs,
                                corpus: verse.corpus,
                                corpus_rank: verse.corpus_rank,
                                order_in_tradition: verse.order_in_tradition,
                            });
                        }
                    }
                }
                verses.sort_by(|a, b| {
                    (a.corpus_rank, a.order_in_tradition, &a.textual_edition_slug, a.verse_id).cmp(
                        &(b.corpus_rank, b.order_in_tradition, &b.textual_edition_slug, b.verse_id),
                    )
                });
                return Ok(verses);
            }
        }

        if editions.is_empty() || slugs.is_empty() {
            return Ok(vec![]);
        }

        let edition_list = sql_string_list(editions);
        let slug_list = sql_string_list(slugs);
        let sql = format!(
            r#"
            SELECT
                textual_edition_slug,
                order_tradition_slug,
                verse_id,
                verse_reference,
                any(text_unit_slugs) AS text_unit_slugs,
                any(corpus) AS corpus,
                min(corpus_rank) AS corpus_rank,
                min(order_in_tradition) AS order_in_tradition
            FROM ref_text_unit_lookup
            WHERE textual_edition_slug IN ({edition_list})
              AND order_tradition_slug = '{order_tradition}'
              AND text_unit_slug IN ({slug_list})
            GROUP BY
                textual_edition_slug,
                order_tradition_slug,
                verse_id,
                verse_reference
            ORDER BY corpus_rank, order_in_tradition, textual_edition_slug, verse_id
            "#,
            edition_list = edition_list,
            order_tradition = escape_sql_string(order_tradition),
            slug_list = slug_list,
        );
        let rows: Vec<OrderedVerseRow> = self.db.query_fetch_all(&sql).await?;
        Ok(dedupe_verses_by_tradition(
            rows.into_iter().map(OrderedVerse::from),
            order_tradition,
        ))
    }

    async fn fetch_display_verses(
        &self,
        editions: &[String],
        order_tradition: &str,
        start_slot: OrderSlot,
        end_slot: Option<OrderSlot>,
    ) -> Result<Vec<OrderedVerse>, AppError> {
        if editions.is_empty() {
            return Ok(vec![]);
        }

        // Every requested edition is read under the driver's tradition, and each
        // spine is stored in slot order, so the window is a slice per edition.
        if let Some(artifacts) = &self.artifacts {
            let index = &artifacts.range;
            if editions
                .iter()
                .all(|edition| index.has_spine(edition, order_tradition))
            {
                let mut verses = Vec::new();
                for edition in editions {
                    let Some((lo, hi)) = index.positions_in_slot_range(
                        edition,
                        order_tradition,
                        (start_slot.corpus_rank, start_slot.order_in_tradition),
                        end_slot.map(|slot| (slot.corpus_rank, slot.order_in_tradition)),
                    ) else {
                        continue;
                    };
                    verses.extend(index.slice(edition, order_tradition, lo, hi).into_iter().map(
                        |verse| OrderedVerse {
                            textual_edition_slug: edition.clone(),
                            order_tradition_slug: order_tradition.to_string(),
                            verse_id: verse.verse_id,
                            verse_reference: verse.verse_reference,
                            text_unit_slugs: verse.text_unit_slugs,
                            corpus: verse.corpus,
                            corpus_rank: verse.corpus_rank,
                            order_in_tradition: verse.order_in_tradition,
                        },
                    ));
                }
                // Match the SQL's ORDER BY so downstream grouping sees the same order.
                verses.sort_by(|a, b| {
                    (a.corpus_rank, a.order_in_tradition, &a.textual_edition_slug, a.verse_id).cmp(
                        &(b.corpus_rank, b.order_in_tradition, &b.textual_edition_slug, b.verse_id),
                    )
                });
                return Ok(dedupe_verses_by_tradition(verses, order_tradition));
            }
        }

        let edition_list = sql_string_list(editions);
        let lower_bound = format!(
            "(corpus_rank > {corpus_rank} OR (corpus_rank = {corpus_rank} AND order_in_tradition >= {order_in_tradition}))",
            corpus_rank = start_slot.corpus_rank,
            order_in_tradition = start_slot.order_in_tradition,
        );
        let upper_bound = end_slot
            .map(|slot| {
                format!(
                    " AND (corpus_rank < {corpus_rank} OR (corpus_rank = {corpus_rank} AND order_in_tradition < {order_in_tradition}))",
                    corpus_rank = slot.corpus_rank,
                    order_in_tradition = slot.order_in_tradition,
                )
            })
            .unwrap_or_default();
        let sql = format!(
            r#"
            SELECT
                textual_edition_slug,
                order_tradition_slug,
                verse_id,
                verse_reference,
                text_unit_slugs,
                corpus,
                corpus_rank,
                order_in_tradition
            FROM ref_ordering
            WHERE textual_edition_slug IN ({edition_list})
              AND order_tradition_slug = '{order_tradition}'
              AND {lower_bound}{upper_bound}
            ORDER BY corpus_rank, order_in_tradition, textual_edition_slug, verse_id
            "#,
            edition_list = edition_list,
            order_tradition = escape_sql_string(order_tradition),
            lower_bound = lower_bound,
            upper_bound = upper_bound,
        );
        let rows: Vec<OrderedVerseRow> = self.db.query_fetch_all(&sql).await?;
        Ok(dedupe_verses_by_tradition(
            rows.into_iter().map(OrderedVerse::from),
            order_tradition,
        ))
    }

    async fn fetch_next_ordered_slot(
        &self,
        edition: &str,
        order_tradition: &str,
        anchor: OrderSlot,
    ) -> Result<Option<OrderSlot>, AppError> {
        if let Some(index) = self.spine_for(edition, order_tradition) {
            return Ok(index
                .next_slot_after(
                    edition,
                    order_tradition,
                    anchor.corpus_rank,
                    anchor.order_in_tradition,
                )
                .map(|(corpus_rank, order_in_tradition)| OrderSlot {
                    corpus_rank,
                    order_in_tradition,
                }));
        }

        #[derive(Row, Deserialize)]
        struct SlotRow {
            corpus_rank: u8,
            order_in_tradition: u32,
        }

        let sql = format!(
            r#"
            SELECT
                corpus_rank,
                order_in_tradition
            FROM ref_ordering
            WHERE
                textual_edition_slug = '{edition}'
                AND order_tradition_slug = '{order_tradition}'
                AND (
                    corpus_rank > {anchor_corpus_rank}
                    OR (
                        corpus_rank = {anchor_corpus_rank}
                        AND order_in_tradition > {anchor_order}
                    )
                )
            GROUP BY corpus_rank, order_in_tradition
            ORDER BY corpus_rank, order_in_tradition
            LIMIT 1
            "#,
            edition = escape_sql_string(edition),
            order_tradition = escape_sql_string(order_tradition),
            anchor_corpus_rank = anchor.corpus_rank,
            anchor_order = anchor.order_in_tradition,
        );

        let row: Option<SlotRow> = self.db.query_fetch_optional(&sql).await?;
        Ok(row.map(|row| OrderSlot {
            corpus_rank: row.corpus_rank,
            order_in_tradition: row.order_in_tradition,
        }))
    }

    async fn fetch_text_units(
        &self,
        editions: &[String],
        slugs: &[String],
    ) -> Result<Vec<TextUnitContentRow>, AppError> {
        if editions.is_empty() || slugs.is_empty() {
            return Ok(vec![]);
        }

        // One binary search and one contiguous read per (edition, slug), against
        // the same grouping the caller regroups into anyway.
        if let Some(hydrate) = self.artifacts.as_ref().map(|a| &a.hydrate) {
            let mut rows = Vec::new();
            for edition in editions {
                if !hydrate.has(edition) {
                    continue;
                }
                for slug in slugs {
                    for unit in hydrate.units_for(edition, slug) {
                        rows.push(TextUnitContentRow {
                            textual_edition_slug: edition.clone(),
                            text_unit_slug: slug.clone(),
                            kind: unit.kind.to_string(),
                            offset: unit.offset,
                            content_html: unit.content_html.map(str::to_string),
                            content_json: unit.content_json.map(str::to_string),
                        });
                    }
                }
            }
            return Ok(rows);
        }

        let edition_list = sql_string_list(editions);
        let slug_list = sql_string_list(slugs);
        let sql = format!(
            r#"
            SELECT
                textual_edition_slug,
                text_unit_slug,
                CAST(kind AS String) AS kind,
                offset,
                content_html,
                content_json
            FROM text_units
            WHERE textual_edition_slug IN ({edition_list})
              AND text_unit_slug IN ({slug_list})
            ORDER BY textual_edition_slug, text_unit_slug, offset
            "#,
            edition_list = edition_list,
            slug_list = slug_list
        );

        self.db.query_fetch_all(&sql).await.map_err(AppError::from)
    }

    /// Fetch ref_lookup rows for display editions that overlap with given text_unit_slugs.
    async fn fetch_display_refs_by_slugs(
        &self,
        editions: &[String],
        order_tradition: &str,
        slugs: &[String],
    ) -> Result<Vec<DisplayRefRow>, AppError> {
        if editions.is_empty() || slugs.is_empty() {
            return Ok(vec![]);
        }

        // The spine indexes slug -> positions, so "which verses of these editions
        // touch these slugs" is a lookup rather than a scan with a GROUP BY.
        if let Some(spine) = self.artifacts.as_ref().map(|a| &a.range) {
            if editions
                .iter()
                .all(|edition| spine.has_spine(edition, order_tradition))
            {
                let mut rows = Vec::new();
                for edition in editions {
                    let mut seen: Vec<(u32, Vec<String>)> = Vec::new();
                    for pos in spine.positions_for_slugs(edition, order_tradition, slugs) {
                        let Some(verse) = spine.verse_at(edition, order_tradition, pos) else {
                            continue;
                        };
                        // The SQL collapsed on (edition, verse_id, reference);
                        // one verse can occupy several positions.
                        if seen
                            .iter()
                            .any(|(id, r)| *id == verse.verse_id && *r == verse.verse_reference)
                        {
                            continue;
                        }
                        seen.push((verse.verse_id, verse.verse_reference.clone()));
                        rows.push(DisplayRefRow {
                            textual_edition_slug: edition.clone(),
                            verse_id: verse.verse_id,
                            verse_reference: verse.verse_reference,
                            text_unit_slugs: verse.text_unit_slugs,
                        });
                    }
                }
                rows.sort_by(|a, b| {
                    a.textual_edition_slug
                        .cmp(&b.textual_edition_slug)
                        .then(a.verse_id.cmp(&b.verse_id))
                });
                return Ok(rows);
            }
        }

        let edition_list = sql_string_list(editions);
        let slug_list = sql_string_list(slugs);
        let sql = format!(
            r#"
            SELECT
                textual_edition_slug,
                verse_id,
                verse_reference,
                any(text_unit_slugs) AS text_unit_slugs
            FROM ref_text_unit_lookup
            WHERE textual_edition_slug IN ({edition_list})
              AND order_tradition_slug = '{order_tradition}'
              AND text_unit_slug IN ({slug_list})
            GROUP BY
                textual_edition_slug,
                verse_id,
                verse_reference
            ORDER BY textual_edition_slug, verse_id
            "#,
            edition_list = edition_list,
            order_tradition = escape_sql_string(order_tradition),
            slug_list = slug_list,
        );

        self.db.query_fetch_all(&sql).await.map_err(AppError::from)
    }

    fn assemble_text_rows(
        &self,
        editions: &[String],
        driver_slot_groups: &[DriverSlotGroup],
        display_verses: &[OrderedVerse],
        text_units: &[TextUnitContentRow],
    ) -> Vec<Vec<EditionContent>> {
        let units_by_key = index_text_units(text_units);
        partition_display_verses_by_driver_groups(driver_slot_groups, display_verses)
            .into_iter()
            .map(|row_verses| expand_edition_content_from_map(editions, &row_verses, &units_by_key))
            .collect()
    }

    async fn calculate_navigation(
        &self,
        primary_edition: &str,
        order_tradition: &str,
        reference: &ParsedReference,
        driver_verses: &[OrderedVerse],
        delimiters: &[String],
    ) -> Result<NavigationInfo, AppError> {
        if driver_verses.is_empty() {
            return Ok(NavigationInfo {
                prev: None,
                next: None,
            });
        }

        match reference.granularity() {
            ReferenceGranularity::Chapter => {
                let sections = self
                    .fetch_sections_for_book(
                        primary_edition,
                        order_tradition,
                        &reference.book().reference_tokens,
                    )
                    .await?;
                let current_section = driver_verses
                    .first()
                    .and_then(|verse| verse.verse_reference.get(1).cloned())
                    .ok_or_else(|| AppError::Internal("Missing chapter reference".into()))?;

                let Some(index) = sections
                    .iter()
                    .position(|section| *section == current_section)
                else {
                    return Ok(NavigationInfo {
                        prev: None,
                        next: None,
                    });
                };

                let token = driver_verses
                    .first()
                    .and_then(|verse| verse.verse_reference.first().cloned())
                    .unwrap_or_else(|| reference.book().primary_reference_token().to_string());

                let prev = index.checked_sub(1).map(|prev_index| {
                    format_reference(
                        &vec![token.clone(), sections[prev_index].clone()],
                        delimiters,
                    )
                });
                let next = sections.get(index + 1).map(|section| {
                    format_reference(&vec![token.clone(), section.clone()], delimiters)
                });

                Ok(NavigationInfo { prev, next })
            }
            ReferenceGranularity::SingleVerse => {
                self.calculate_window_navigation(
                    primary_edition,
                    order_tradition,
                    driver_verses,
                    1,
                    delimiters,
                )
                .await
            }
            ReferenceGranularity::VerseRange => {
                self.calculate_window_navigation(
                    primary_edition,
                    order_tradition,
                    driver_verses,
                    driver_verses.len(),
                    delimiters,
                )
                .await
            }
        }
    }

    async fn fetch_sections_for_book(
        &self,
        edition: &str,
        _order_tradition: &str,
        book_tokens: &[String],
    ) -> Result<Vec<String>, AppError> {
        // The spine is already ordered, so "distinct labels by first appearance"
        // is one pass rather than a GROUP BY with a min().
        if let Some(spine) = self.artifacts.as_ref().map(|a| &a.range) {
            let tradition = Self::order_tradition_slug_for(edition);
            if spine.has_spine(edition, tradition) {
                return Ok(spine.chapter_labels_for_book(edition, tradition, book_tokens));
            }
        }

        let sql = format!(
            r#"
            SELECT
                verse_reference[2] AS section_label,
                min(verse_id) AS min_verse_id
            FROM ref_lookup
            WHERE textual_edition_slug = '{}'
              AND length(verse_reference) >= 2
              AND verse_reference[1] IN ({})
            GROUP BY section_label
            ORDER BY min_verse_id
            "#,
            escape_sql_string(edition),
            sql_string_list(book_tokens),
        );

        let rows: Vec<BookSectionRow> = self.db.query_fetch_all(&sql).await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let _ = row.min_verse_id;
                row.section_label
            })
            .collect())
    }

    async fn calculate_window_navigation(
        &self,
        primary_edition: &str,
        order_tradition: &str,
        driver_verses: &[OrderedVerse],
        window_size: usize,
        delimiters: &[String],
    ) -> Result<NavigationInfo, AppError> {
        let first = driver_verses.first().unwrap();
        let last = driver_verses.last().unwrap();

        let (previous_window, next_window) = tokio::try_join!(
            self.fetch_adjacent_window(primary_edition, order_tradition, first, window_size, true),
            self.fetch_adjacent_window(primary_edition, order_tradition, last, window_size, false),
        )?;

        Ok(NavigationInfo {
            prev: previous_window
                .as_ref()
                .map(|window| format_reference_window(window, delimiters)),
            next: next_window
                .as_ref()
                .map(|window| format_reference_window(window, delimiters)),
        })
    }

    async fn fetch_adjacent_window(
        &self,
        edition: &str,
        order_tradition: &str,
        anchor: &OrderedVerse,
        window_size: usize,
        backwards: bool,
    ) -> Result<Option<Vec<VerseReference>>, AppError> {
        if let Some(index) = self.spine_for(edition, order_tradition) {
            return Ok(index.adjacent_window(
                edition,
                order_tradition,
                anchor.corpus_rank,
                anchor.order_in_tradition,
                anchor.verse_id,
                window_size,
                backwards,
            ));
        }

        let comparator = if backwards { "<" } else { ">" };
        let sort_dir = if backwards { "DESC" } else { "ASC" };
        let sql = format!(
            r#"
            SELECT verse_reference
            FROM ref_ordering
            WHERE
                textual_edition_slug = '{edition}'
                AND order_tradition_slug = '{order_tradition}'
                AND (
                    corpus_rank {cmp} {anchor_corpus_rank}
                    OR (
                        corpus_rank = {anchor_corpus_rank}
                        AND order_in_tradition {cmp} {anchor_order}
                    )
                    OR (
                        corpus_rank = {anchor_corpus_rank}
                        AND order_in_tradition = {anchor_order}
                        AND verse_id {cmp} {anchor_verse_id}
                    )
                )
            ORDER BY corpus_rank {dir}, order_in_tradition {dir}, verse_id {dir}
            LIMIT {window_size}
            "#,
            edition = escape_sql_string(edition),
            order_tradition = escape_sql_string(order_tradition),
            cmp = comparator,
            dir = sort_dir,
            anchor_corpus_rank = anchor.corpus_rank,
            anchor_order = anchor.order_in_tradition,
            anchor_verse_id = anchor.verse_id,
            window_size = window_size
        );

        #[derive(Row, Deserialize)]
        struct NavRow {
            verse_reference: Vec<String>,
        }

        let mut rows: Vec<NavRow> = self.db.query_fetch_all(&sql).await?;
        if rows.is_empty() {
            return Ok(None);
        }

        if backwards {
            rows.reverse();
        }

        Ok(Some(
            rows.into_iter().map(|row| row.verse_reference).collect(),
        ))
    }

    fn ordered_verses_query(
        &self,
        order_tradition: &str,
        edition_condition: &str,
        extra_condition: &str,
    ) -> String {
        format!(
            r#"
            SELECT
                ro.textual_edition_slug,
                ro.order_tradition_slug,
                ro.verse_id,
                ro.verse_reference,
                ro.text_unit_slugs,
                ro.corpus,
                ro.corpus_rank,
                ro.order_in_tradition
            FROM ref_ordering ro
            WHERE {edition_condition}
              AND ro.order_tradition_slug = '{order_tradition}'
              AND {extra_condition}
            ORDER BY ro.corpus_rank, ro.order_in_tradition, ro.verse_id
            "#,
            order_tradition = escape_sql_string(order_tradition),
            edition_condition = edition_condition,
            extra_condition = extra_condition,
        )
    }
}

impl From<OrderedVerseRow> for OrderedVerse {
    fn from(row: OrderedVerseRow) -> Self {
        Self {
            textual_edition_slug: row.textual_edition_slug,
            order_tradition_slug: row.order_tradition_slug,
            verse_id: row.verse_id,
            verse_reference: row.verse_reference,
            text_unit_slugs: row.text_unit_slugs,
            corpus: row.corpus.clone(),
            corpus_rank: row.corpus_rank.min(corpus_rank(&row.corpus)),
            order_in_tradition: row.order_in_tradition,
        }
    }
}

fn exact_reference_condition(column: &str, candidates: &[VerseReference]) -> String {
    if candidates.is_empty() {
        return "0".into();
    }

    candidates
        .iter()
        .map(|reference| format!("{} = {}", column, sql_string_array(reference)))
        .collect::<Vec<_>>()
        .join(" OR ")
        .wrap_with_parens()
}

trait Parenthesize {
    fn wrap_with_parens(self) -> String;
}

impl Parenthesize for String {
    fn wrap_with_parens(self) -> String {
        format!("({})", self)
    }
}

fn sql_string_array(values: &[String]) -> String {
    format!(
        "[{}]",
        values
            .iter()
            .map(|value| format!("'{}'", escape_sql_string(value)))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn sql_string_list(values: &[String]) -> String {
    values
        .iter()
        .map(|value| format!("'{}'", escape_sql_string(value)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn unique_slugs<I>(values: I) -> Vec<String>
where
    I: IntoIterator<Item = String>,
{
    let mut set = BTreeSet::new();
    for value in values {
        set.insert(value);
    }
    set.into_iter().collect()
}

fn collect_driver_slot_groups(driver_verses: &[OrderedVerse]) -> Vec<DriverSlotGroup> {
    let mut groups: Vec<DriverSlotGroup> = Vec::new();

    for verse in driver_verses {
        let slot = verse.slot();
        match groups.last_mut() {
            Some(group) if group.slot == slot => {
                group.text_unit_slugs = unique_slugs(
                    group
                        .text_unit_slugs
                        .iter()
                        .cloned()
                        .chain(verse.text_unit_slugs.iter().cloned()),
                );
            }
            _ => groups.push(DriverSlotGroup {
                slot,
                text_unit_slugs: unique_slugs(verse.text_unit_slugs.iter().cloned()),
            }),
        }
    }

    groups
}

fn filter_slugs_for_group(verse: &OrderedVerse, group: &DriverSlotGroup) -> Vec<String> {
    let group_slugs: HashSet<&str> = group.text_unit_slugs.iter().map(String::as_str).collect();
    verse
        .text_unit_slugs
        .iter()
        .filter(|slug| group_slugs.contains(slug.as_str()))
        .cloned()
        .collect()
}

/// Drop display verses that sit after the driver's last slot unless they share
/// its chapter.
///
/// The display window runs to the driver's *next* slot so that material the
/// driver lacks -- an extra verse partway through the chapter -- still appears.
/// Past the driver's last slot that is too generous: whatever sits in the gap
/// belongs to no requested verse. bible.bhsa ends Psalms at 150:6 and the LXX
/// editions carry Psalm 151 in the gap before Proverbs, so PSA 150 returned all
/// seven verses of 151 attached to the last row; bible.brenton goes straight
/// from WIS 19:22 to SIR 1:1 while bible.rahlfs_lxx has the 36-verse prologue
/// to Sirach in between, so WIS 19 ended with the prologue glued to 19:22.
/// Keep only what the driver's last verse still names: LXX EST 10:3a-l stay on
/// EST 10:3 because they share its chapter, Psalm 151 and the prologue do not.
fn trim_beyond_driver_tail(
    display_verses: &mut Vec<OrderedVerse>,
    last_driver_slot: OrderSlot,
    last_driver_verse: &OrderedVerse,
) {
    let tail_chapter: Vec<String> = last_driver_verse
        .verse_reference
        .iter()
        .take(2)
        .cloned()
        .collect();
    display_verses.retain(|verse| {
        if verse.slot() <= last_driver_slot {
            return true;
        }
        verse.verse_reference.len() >= tail_chapter.len()
            && verse.verse_reference[..tail_chapter.len()] == tail_chapter[..]
    });
}

fn partition_display_verses_by_driver_groups(
    driver_slot_groups: &[DriverSlotGroup],
    display_verses: &[OrderedVerse],
) -> Vec<Vec<OrderedVerse>> {
    if driver_slot_groups.is_empty() {
        return vec![];
    }

    let mut rows = vec![Vec::new(); driver_slot_groups.len()];

    for verse in display_verses {
        let matching_rows: Vec<(usize, Vec<String>)> = driver_slot_groups
            .iter()
            .enumerate()
            .filter_map(|(index, group)| {
                let slugs = filter_slugs_for_group(verse, group);
                (!slugs.is_empty()).then_some((index, slugs))
            })
            .collect();

        if !matching_rows.is_empty() {
            for (index, slugs) in matching_rows {
                let mut split_verse = verse.clone();
                split_verse.text_unit_slugs = slugs;
                rows[index].push(split_verse);
            }
            continue;
        }

        let target_row = driver_slot_groups
            .iter()
            .enumerate()
            .find_map(|(index, group)| {
                let next_slot = driver_slot_groups.get(index + 1).map(|next| next.slot);
                let verse_slot = verse.slot();
                if verse_slot < group.slot {
                    return None;
                }
                match next_slot {
                    Some(next_slot) if verse_slot >= next_slot => None,
                    _ => Some(index),
                }
            });

        if let Some(index) = target_row {
            rows[index].push(verse.clone());
        }
    }

    rows
}

/// Build EditionContent entries from DisplayRefRow + text_unit lookup.
/// Groups by edition in the requested order, emits one EditionContent per text_unit.
///
/// `display_refs` holds every verse row fetched for the result set; only the
/// rows that touch `hit_slugs` produce content. The rest still take part in
/// the bookkeeping so that a slug shared by several verses (LXX PSA 144:13
/// and 144:13a) hands each verse its own text units, exactly as the text path
/// does, instead of stamping every unit with the first verse's reference.
fn build_edition_content_from_display_refs(
    editions: &[String],
    display_refs: &[DisplayRefRow],
    hit_slugs: &HashSet<&String>,
    units_by_key: &HashMap<(String, String), Vec<TextUnitContentRow>>,
) -> Vec<EditionContent> {
    let mut grouped: HashMap<&str, Vec<&DisplayRefRow>> = HashMap::new();
    for dr in display_refs {
        grouped
            .entry(dr.textual_edition_slug.as_str())
            .or_default()
            .push(dr);
    }

    let mut contents = Vec::new();
    for edition in editions {
        let Some(edition_refs) = grouped.get_mut(edition.as_str()) else {
            continue;
        };
        edition_refs.sort_by_key(|dr| dr.verse_id);

        let verses: Vec<VerseSlugs<'_>> = edition_refs
            .iter()
            .map(|dr| VerseSlugs {
                verse_reference: &dr.verse_reference,
                text_unit_slugs: &dr.text_unit_slugs,
                emit: dr
                    .text_unit_slugs
                    .iter()
                    .any(|slug| hit_slugs.contains(slug)),
            })
            .collect();
        if verses.iter().any(|verse| verse.emit) {
            push_edition_units(edition, &verses, units_by_key, &mut contents);
        }
    }

    contents
}

/// One verse's claim on an edition's text units, in reading order.
struct VerseSlugs<'a> {
    verse_reference: &'a [String],
    text_unit_slugs: &'a [String],
    /// Whether this verse's units are pushed. A verse with `emit == false`
    /// only advances the per-slug cursor so its neighbours land on the right
    /// units.
    emit: bool,
}

/// Push one EditionContent per text unit for `verses`, which must be sorted in
/// reading order. A slug referenced by several verses has its text units
/// divided evenly among them: LXX 1KI 2:46 has 12 sub-verses all pointing to
/// the same slug with 12 text_unit rows, and PSA 144:13 / 144:13a share one
/// slug with two rows.
fn push_edition_units(
    edition: &str,
    verses: &[VerseSlugs<'_>],
    units_by_key: &HashMap<(String, String), Vec<TextUnitContentRow>>,
    contents: &mut Vec<EditionContent>,
) {
    let mut slug_verse_count: HashMap<&str, usize> = HashMap::new();
    for verse in verses {
        for slug in verse.text_unit_slugs {
            *slug_verse_count.entry(slug.as_str()).or_insert(0) += 1;
        }
    }

    // Cursor per slug: tracks how many text_units have been consumed.
    let mut slug_cursor: HashMap<&str, usize> = HashMap::new();

    for verse in verses {
        for slug in verse.text_unit_slugs {
            let Some(text_units) = units_by_key.get(&(edition.to_string(), slug.clone())) else {
                continue;
            };
            let total = text_units.len();
            let num_verses = *slug_verse_count.get(slug.as_str()).unwrap_or(&1);
            let per_verse = if num_verses > 0 {
                (total + num_verses - 1) / num_verses // ceiling division
            } else {
                total
            };

            let cursor = slug_cursor.entry(slug.as_str()).or_insert(0);
            let start = *cursor;
            let end = (start + per_verse).min(total);
            *cursor = end;

            if !verse.emit {
                continue;
            }
            for text_unit in &text_units[start..end] {
                contents.push(EditionContent {
                    edition: edition.to_string(),
                    display_ref: verse.verse_reference.to_vec(),
                    content_type: text_unit.kind.clone(),
                    offset: text_unit.offset,
                    content_html: text_unit.content_html.clone(),
                    content_json: text_unit
                        .content_json
                        .as_ref()
                        .and_then(|value| raw_json(value)),
                });
            }
        }
    }
}

/// Build the books list from chapter rows sorted by edition, then book, then
/// the edition's own verse_id, with editions in the order their chapter order
/// should take precedence.
///
/// verse_id only orders labels within one edition, so the rows are never sorted
/// across editions. Each edition contributes its labels in its own order and
/// `merge_chapter_order` fits the ones the running list lacks in behind their
/// predecessor: bible.rahlfs_lxx puts Sirach's `prologue` before `1`, Psalm
/// `151` lands after `150`, and the Martyrdom of Polycarp's `epilogue` after
/// `22`.
fn build_books_from_chapter_rows(rows: Vec<BookChapterRow>) -> Vec<Book> {
    let mut books_by_id: BTreeMap<u32, Book> = BTreeMap::new();
    // (edition, book id) -> that edition's labels for the book, in its order.
    let mut edition_orders: Vec<((String, u32), Vec<String>)> = Vec::new();

    for row in rows {
        // The sort key has done its work by the time the rows arrive.
        let _ = row.min_verse_id;
        let Some(book) = lookup_book_by_reference_token(&row.book_token) else {
            continue;
        };
        books_by_id.entry(book.id).or_insert_with(|| Book {
            id: book.id,
            name: book.display_name,
            abbreviation: book.abbrev,
            chapters: Vec::new(),
        });
        let key = (row.textual_edition_slug.clone(), book.id);
        match edition_orders.last_mut() {
            Some((last_key, labels)) if *last_key == key => {
                if !labels.contains(&row.chapter_label) {
                    labels.push(row.chapter_label);
                }
            }
            _ => edition_orders.push((key, vec![row.chapter_label])),
        }
    }

    for ((_, book_id), labels) in edition_orders {
        if let Some(book) = books_by_id.get_mut(&book_id) {
            merge_chapter_order(&mut book.chapters, &labels);
        }
    }

    books_by_id.into_values().collect()
}

/// Fold one edition's ordered chapter labels into `base`. Labels already
/// present keep their place; a new label goes directly after the last-placed
/// label among those preceding it in `other` that `base` already holds, or at
/// the front when nothing precedes it.
fn merge_chapter_order(base: &mut Vec<String>, other: &[String]) {
    for (index, label) in other.iter().enumerate() {
        if base.contains(label) {
            continue;
        }
        let insert_at = other[..index]
            .iter()
            .filter_map(|previous| base.iter().position(|existing| existing == previous))
            .max()
            .map(|position| position + 1)
            .unwrap_or(0);
        base.insert(insert_at, label.clone());
    }
}

fn index_text_units(
    text_units: &[TextUnitContentRow],
) -> HashMap<(String, String), Vec<TextUnitContentRow>> {
    let mut map: HashMap<(String, String), Vec<TextUnitContentRow>> = HashMap::new();
    for unit in text_units {
        map.entry((
            unit.textual_edition_slug.clone(),
            unit.text_unit_slug.clone(),
        ))
        .or_default()
        .push(unit.clone());
    }
    map
}

/// Inject `"temp": "hot"` or `"temp": "warm"` into `content_json` token objects.
/// Keys are edition-qualified (`edition:token_id`) because token IDs are only
/// meaningful in their edition context.
fn inject_temp_markers(
    editions_content: &mut [EditionContent],
    hot_token_keys: &[String],
    warm_token_keys: &[String],
) {
    if hot_token_keys.is_empty() && warm_token_keys.is_empty() {
        return;
    }
    let hot_set: HashSet<&str> = hot_token_keys.iter().map(String::as_str).collect();
    let warm_set: HashSet<&str> = warm_token_keys.iter().map(String::as_str).collect();

    for ec in editions_content.iter_mut() {
        let Some(raw) = ec.content_json.as_ref() else {
            continue;
        };
        let Ok(mut json) = serde_json::from_str::<serde_json::Value>(raw.get()) else {
            continue;
        };
        let Some(arr) = json.as_array_mut() else {
            continue;
        };
        let mut touched = false;
        for token in arr {
            let Some(id) = token.get("id").and_then(|v| v.as_u64()) else {
                continue;
            };
            let key = format!("{}:{id}", ec.edition);
            let marker = if hot_set.contains(key.as_str()) {
                "hot"
            } else if warm_set.contains(key.as_str()) {
                "warm"
            } else {
                continue;
            };
            if let Some(obj) = token.as_object_mut() {
                obj.insert("temp".into(), serde_json::Value::String(marker.into()));
                touched = true;
            }
        }
        if touched {
            if let Ok(rendered) = serde_json::to_string(&json) {
                ec.content_json = raw_json(&rendered);
            }
        }
    }
}

/// Wrap an already-serialized JSON fragment without building a `Value` DOM.
/// Returns `None` if the fragment is not valid JSON.
fn raw_json(value: &str) -> Option<Box<serde_json::value::RawValue>> {
    serde_json::value::RawValue::from_string(value.to_string()).ok()
}

fn expand_edition_content_from_map(
    editions: &[String],
    verses: &[OrderedVerse],
    units_by_key: &HashMap<(String, String), Vec<TextUnitContentRow>>,
) -> Vec<EditionContent> {
    let mut grouped: HashMap<&str, Vec<&OrderedVerse>> = HashMap::new();
    for verse in verses {
        grouped
            .entry(verse.textual_edition_slug.as_str())
            .or_default()
            .push(verse);
    }

    let mut contents = Vec::new();
    for edition in editions {
        let Some(edition_verses) = grouped.get_mut(edition.as_str()) else {
            continue;
        };

        edition_verses
            .sort_by_key(|verse| (verse.corpus_rank, verse.order_in_tradition, verse.verse_id));

        let verses: Vec<VerseSlugs<'_>> = edition_verses
            .iter()
            .map(|verse| VerseSlugs {
                verse_reference: &verse.verse_reference,
                text_unit_slugs: &verse.text_unit_slugs,
                emit: true,
            })
            .collect();
        push_edition_units(edition, &verses, units_by_key, &mut contents);
    }

    contents
}

fn dedupe_verses_by_tradition(
    verses: impl IntoIterator<Item = OrderedVerse>,
    preferred_order_tradition: &str,
) -> Vec<OrderedVerse> {
    let mut deduped: BTreeMap<(String, u32), OrderedVerse> = BTreeMap::new();

    for verse in verses {
        let key = (verse.textual_edition_slug.clone(), verse.verse_id);
        // Each text unit now carries exactly one label, so collapsing on
        // (edition, verse_id) can no longer discard one.
        match deduped.get(&key) {
            Some(existing)
                if existing.order_tradition_slug == "default"
                    && verse.order_tradition_slug == preferred_order_tradition =>
            {
                deduped.insert(key, verse);
            }
            None => {
                deduped.insert(key, verse);
            }
            _ => {}
        }
    }

    deduped.into_values().collect()
}

fn format_reference_window(window: &[VerseReference], delimiters: &[String]) -> String {
    match (window.first(), window.last()) {
        (Some(first), Some(last)) => format_reference_range(first, last, delimiters),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AppError;
    use serde_json::json;

    fn ordered_verse(
        edition: &str,
        verse_id: u32,
        reference: &[&str],
        corpus_rank: u8,
        order_in_tradition: u32,
    ) -> OrderedVerse {
        OrderedVerse {
            textual_edition_slug: edition.into(),
            order_tradition_slug: "default".into(),
            verse_id,
            verse_reference: reference.iter().map(|part| (*part).into()).collect(),
            text_unit_slugs: vec![format!("slug.{verse_id}")],
            corpus: if corpus_rank == 2 { "nt" } else { "ot" }.into(),
            corpus_rank,
            order_in_tradition,
        }
    }

    fn verse_refs(rows: &[OrderedVerse]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|verse| verse.verse_reference.clone())
            .collect()
    }

    fn refs(values: &[&[&str]]) -> Vec<Vec<String>> {
        values
            .iter()
            .map(|parts| parts.iter().map(|part| (*part).into()).collect())
            .collect()
    }

    #[test]
    fn inject_temp_markers_uses_edition_qualified_token_keys() {
        let mut content = vec![
            EditionContent {
                edition: "bible.sblgnt".into(),
                display_ref: vec!["MAT".into(), "5".into(), "6".into()],
                content_type: "main".into(),
                offset: 0,
                content_html: None,
                content_json: raw_json(&json!([{ "id": 1 }, { "id": 2 }]).to_string()),
            },
            EditionContent {
                edition: "bible.rahlfs_lxx".into(),
                display_ref: vec!["PSA".into(), "36".into(), "19".into()],
                content_type: "main".into(),
                offset: 0,
                content_html: None,
                content_json: raw_json(&json!([{ "id": 1 }, { "id": 2 }]).to_string()),
            },
        ];

        inject_temp_markers(
            &mut content,
            &[
                "bible.sblgnt:1".to_string(),
                "bible.rahlfs_lxx:2".to_string(),
            ],
            &["bible.rahlfs_lxx:1".to_string()],
        );

        let parse = |ec: &EditionContent| -> Vec<serde_json::Value> {
            serde_json::from_str::<serde_json::Value>(ec.content_json.as_ref().unwrap().get())
                .unwrap()
                .as_array()
                .unwrap()
                .clone()
        };
        let sblgnt = parse(&content[0]);
        let lxx = parse(&content[1]);

        assert_eq!(sblgnt[0].get("temp"), Some(&json!("hot")));
        assert_eq!(sblgnt[1].get("temp"), None);
        assert_eq!(lxx[0].get("temp"), Some(&json!("warm")));
        assert_eq!(lxx[1].get("temp"), Some(&json!("hot")));
    }

    #[test]
    fn every_lxx_spine_edition_reads_in_lxx_order() {
        // textual_editions.spine_edition = 'LXX' for exactly these.
        for edition in [
            "bible.rahlfs_lxx",
            "bible.rahlfs_lxx.dan_og",
            "bible.rahlfs_lxx.jdg_a",
            "bible.rahlfs_lxx.jos_a",
            "bible.rahlfs_lxx.tob_s",
            "bible.brenton",
        ] {
            assert_eq!(
                TextService::order_tradition_slug_for(edition),
                "lxx",
                "{edition} carries LXX versification and must read in LXX order"
            );
        }
        // Non-LXX spines must not be swept up by the prefix match.
        for edition in ["bible.net", "bible.bsb", "bible.sblgnt", "af.grc", "bible.ust"] {
            assert_eq!(TextService::order_tradition_slug_for(edition), "default");
        }
        assert_eq!(TextService::order_tradition_slug_for("bible.bhsa"), "bhs");
        assert_eq!(TextService::order_tradition_slug_for("bible.jps"), "bhs");
    }

    #[test]
    fn order_tradition_mapping_matches_plan() {
        assert_eq!(TextService::order_tradition_slug_for("bible.bhsa"), "bhs");
        assert_eq!(TextService::order_tradition_slug_for("bible.jps"), "bhs");
        assert_eq!(
            TextService::order_tradition_slug_for("bible.rahlfs_lxx"),
            "lxx"
        );
        assert_eq!(
            TextService::order_tradition_slug_for("bible.rahlfs_lxx.dan_og"),
            "lxx"
        );
        assert_eq!(
            TextService::order_tradition_slug_for("bible.rahlfs_lxx.jdg_a"),
            "lxx"
        );
        assert_eq!(
            TextService::order_tradition_slug_for("bible.rahlfs_lxx.jos_a"),
            "lxx"
        );
        assert_eq!(TextService::order_tradition_slug_for("bible.en_lxx"), "lxx");
        assert_eq!(
            TextService::order_tradition_slug_for("bible.net"),
            "default"
        );
    }

    #[test]
    fn trim_beyond_driver_tail_drops_next_books_material_after_the_last_driver_verse() {
        // bible.brenton goes from WIS 19:22 (slot 1025) straight to SIR 1:1
        // (slot 1062); the LXX carries the Sirach prologue in between.
        let last = ordered_verse("bible.brenton", 24130, &["WIS", "19", "22"], 2, 1025);
        let mut display = vec![
            ordered_verse("bible.brenton", 24129, &["WIS", "19", "21"], 2, 1024),
            last.clone(),
            ordered_verse("bible.rahlfs_lxx", 24263, &["WIS", "19", "22"], 2, 1025),
            ordered_verse("bible.rahlfs_lxx", 24264, &["SIR", "prologue", "1"], 2, 1026),
            ordered_verse("bible.rahlfs_lxx", 24299, &["SIR", "prologue", "36"], 2, 1061),
        ];

        trim_beyond_driver_tail(&mut display, last.slot(), &last);

        assert_eq!(
            verse_refs(&display),
            refs(&[&["WIS", "19", "21"], &["WIS", "19", "22"], &["WIS", "19", "22"]])
        );
    }

    #[test]
    fn trim_beyond_driver_tail_drops_psalm_151_but_keeps_same_chapter_additions() {
        // bible.bhsa ends Psalms at 150:6; the LXX has Psalm 151 before Proverbs.
        let last = ordered_verse("bible.bhsa", 16680, &["PSA", "150", "6"], 0, 16680);
        let mut display = vec![
            last.clone(),
            ordered_verse("bible.rahlfs_lxx", 20000, &["PSA", "150", "6"], 0, 16680),
            ordered_verse("bible.rahlfs_lxx", 20001, &["PSA", "151", "1"], 0, 16681),
            ordered_verse("bible.rahlfs_lxx", 20007, &["PSA", "151", "7"], 0, 16687),
        ];
        trim_beyond_driver_tail(&mut display, last.slot(), &last);
        assert_eq!(
            verse_refs(&display),
            refs(&[&["PSA", "150", "6"], &["PSA", "150", "6"]])
        );

        // LXX EST 10:3a-l follow the NET's last verse but share its chapter.
        let last = ordered_verse("bible.net", 13000, &["EST", "10", "3"], 0, 13000);
        let mut display = vec![
            last.clone(),
            ordered_verse("bible.rahlfs_lxx", 15000, &["EST", "10", "3"], 0, 13000),
            ordered_verse("bible.rahlfs_lxx", 15001, &["EST", "10", "3", "a"], 0, 13001),
            ordered_verse("bible.rahlfs_lxx", 15002, &["EST", "10", "3", "b"], 0, 13002),
            ordered_verse("bible.rahlfs_lxx", 15013, &["JOB", "1", "1"], 0, 13013),
        ];
        trim_beyond_driver_tail(&mut display, last.slot(), &last);
        assert_eq!(
            verse_refs(&display),
            refs(&[
                &["EST", "10", "3"],
                &["EST", "10", "3"],
                &["EST", "10", "3", "a"],
                &["EST", "10", "3", "b"],
            ])
        );
    }

    #[test]
    fn partition_display_verses_attaches_intermediate_slots_to_previous_driver_row() {
        let driver_verses = vec![
            ordered_verse("bible.net", 1, &["1KI", "2", "45"], 1, 8853),
            ordered_verse("bible.net", 2, &["1KI", "2", "46"], 1, 8854),
        ];
        let display_verses = vec![
            ordered_verse("bible.net", 1, &["1KI", "2", "45"], 1, 8853),
            ordered_verse("bible.net", 2, &["1KI", "2", "46"], 1, 8854),
            ordered_verse("bible.rahlfs_lxx", 3, &["1KI", "2", "46"], 1, 8854),
            ordered_verse("bible.rahlfs_lxx", 4, &["1KI", "2", "46", "a"], 1, 8855),
            ordered_verse("bible.rahlfs_lxx", 5, &["1KI", "2", "46", "l"], 1, 8865),
        ];

        let rows = partition_display_verses_by_driver_groups(
            &collect_driver_slot_groups(&driver_verses),
            &display_verses,
        );

        assert_eq!(rows.len(), 2);
        assert_eq!(verse_refs(&rows[0]), refs(&[&["1KI", "2", "45"]]));
        assert_eq!(
            verse_refs(&rows[1]),
            refs(&[
                &["1KI", "2", "46"],
                &["1KI", "2", "46"],
                &["1KI", "2", "46", "a"],
                &["1KI", "2", "46", "l"],
            ])
        );
    }

    #[test]
    fn partition_display_verses_merges_shared_driver_slot_into_one_row() {
        let driver_verses = vec![
            ordered_verse("bible.rahlfs_lxx", 1, &["PSA", "144", "13"], 1, 200),
            ordered_verse("bible.rahlfs_lxx", 2, &["PSA", "144", "13", "a"], 1, 200),
            ordered_verse("bible.rahlfs_lxx", 3, &["PSA", "144", "14"], 1, 201),
        ];
        let display_verses = vec![
            ordered_verse("bible.rahlfs_lxx", 1, &["PSA", "144", "13"], 1, 200),
            ordered_verse("bible.rahlfs_lxx", 2, &["PSA", "144", "13", "a"], 1, 200),
            ordered_verse("bible.jps", 4, &["PSA", "145", "13"], 1, 200),
            ordered_verse("bible.rahlfs_lxx", 3, &["PSA", "144", "14"], 1, 201),
            ordered_verse("bible.jps", 5, &["PSA", "145", "14"], 1, 201),
        ];

        let rows = partition_display_verses_by_driver_groups(
            &collect_driver_slot_groups(&driver_verses),
            &display_verses,
        );

        assert_eq!(rows.len(), 2);
        assert_eq!(
            verse_refs(&rows[0]),
            refs(&[
                &["PSA", "144", "13"],
                &["PSA", "144", "13", "a"],
                &["PSA", "145", "13"],
            ])
        );
        assert_eq!(
            verse_refs(&rows[1]),
            refs(&[&["PSA", "144", "14"], &["PSA", "145", "14"]])
        );
    }

    #[test]
    fn partition_display_verses_prefers_shared_slug_alignment_before_slot_alignment() {
        let mut driver = ordered_verse("bible.net", 1, &["1KI", "2", "1"], 1, 100);
        driver.text_unit_slugs = vec!["shared.1".into()];

        let mut shifted_parallel = ordered_verse("bible.rahlfs_lxx", 2, &["1KI", "2", "1"], 1, 90);
        shifted_parallel.text_unit_slugs = vec!["shared.1".into()];

        let rows = partition_display_verses_by_driver_groups(
            &collect_driver_slot_groups(&[driver.clone()]),
            &[shifted_parallel, driver],
        );

        assert_eq!(rows.len(), 1);
        assert_eq!(
            verse_refs(&rows[0]),
            refs(&[&["1KI", "2", "1"], &["1KI", "2", "1"]])
        );
    }

    #[test]
    fn partition_display_verses_splits_multislug_parallel_verses_across_driver_rows() {
        let mut first_driver = ordered_verse("bible.bhsa", 1, &["PSA", "51", "1"], 1, 100);
        first_driver.text_unit_slugs = vec!["org.psa.51.1".into()];

        let mut second_driver = ordered_verse("bible.bhsa", 2, &["PSA", "51", "2"], 1, 101);
        second_driver.text_unit_slugs = vec!["org.psa.51.2".into()];

        let mut spanning_parallel = ordered_verse("bible.net", 3, &["PSA", "51"], 1, 100);
        spanning_parallel.text_unit_slugs = vec!["org.psa.51.1".into(), "org.psa.51.2".into()];

        let rows = partition_display_verses_by_driver_groups(
            &collect_driver_slot_groups(&[first_driver.clone(), second_driver.clone()]),
            &[first_driver, second_driver, spanning_parallel],
        );

        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0]
                .iter()
                .map(|verse| verse.text_unit_slugs.clone())
                .collect::<Vec<_>>(),
            vec![
                vec![String::from("org.psa.51.1")],
                vec![String::from("org.psa.51.1")],
            ]
        );
        assert_eq!(
            rows[1]
                .iter()
                .map(|verse| verse.text_unit_slugs.clone())
                .collect::<Vec<_>>(),
            vec![
                vec![String::from("org.psa.51.2")],
                vec![String::from("org.psa.51.2")],
            ]
        );
        assert_eq!(
            verse_refs(&rows[0]),
            refs(&[&["PSA", "51", "1"], &["PSA", "51"]])
        );
        assert_eq!(
            verse_refs(&rows[1]),
            refs(&[&["PSA", "51", "2"], &["PSA", "51"]])
        );
    }

    #[test]
    fn expand_edition_content_uses_split_parallel_slugs_per_row() {
        let verse = OrderedVerse {
            textual_edition_slug: "bible.net".into(),
            order_tradition_slug: "default".into(),
            verse_id: 1,
            verse_reference: vec!["PSA".into(), "51".into()],
            text_unit_slugs: vec!["org.psa.51.1".into()],
            corpus: "ot".into(),
            corpus_rank: 1,
            order_in_tradition: 100,
        };
        let units = index_text_units(&[
            TextUnitContentRow {
                textual_edition_slug: "bible.net".into(),
                text_unit_slug: "org.psa.51.1".into(),
                kind: "superscription".into(),
                offset: 0,
                content_html: Some("first".into()),
                content_json: None,
            },
            TextUnitContentRow {
                textual_edition_slug: "bible.net".into(),
                text_unit_slug: "org.psa.51.2".into(),
                kind: "superscription".into(),
                offset: 0,
                content_html: Some("second".into()),
                content_json: None,
            },
        ]);

        let first_row = expand_edition_content_from_map(&["bible.net".into()], &[verse], &units);

        assert_eq!(first_row.len(), 1);
        assert_eq!(first_row[0].content_html.as_deref(), Some("first"));
        assert_eq!(first_row[0].display_ref, vec!["PSA", "51"]);
    }

    fn lxx_unit(slug: &str, html: &str) -> TextUnitContentRow {
        TextUnitContentRow {
            textual_edition_slug: "bible.rahlfs_lxx".into(),
            text_unit_slug: slug.into(),
            kind: "verse".into(),
            offset: 0,
            content_html: Some(html.into()),
            content_json: None,
        }
    }

    fn lxx_ref(verse_id: u32, reference: &[&str], slugs: &[&str]) -> DisplayRefRow {
        DisplayRefRow {
            textual_edition_slug: "bible.rahlfs_lxx".into(),
            verse_id,
            verse_reference: reference.iter().map(|s| s.to_string()).collect(),
            text_unit_slugs: slugs.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn search_assembly_splits_shared_slug_units_across_sub_verses() {
        // LXX PSA 144:13 and 144:13a both draw from one slug that has two
        // text_units rows; each verse must be labelled with its own reference.
        let display_refs = vec![
            lxx_ref(1, &["PSA", "144", "13"], &["lxx.psa.144.13"]),
            lxx_ref(2, &["PSA", "144", "13", "a"], &["lxx.psa.144.13"]),
        ];
        let units = index_text_units(&[
            lxx_unit("lxx.psa.144.13", "εἰς πάσας τὰς γενεάς"),
            lxx_unit("lxx.psa.144.13", "πιστὸς κύριος ἐν τοῖς λόγοις αὐτοῦ"),
        ]);
        let hit_slug = String::from("lxx.psa.144.13");
        let hit_slugs: HashSet<&String> = [&hit_slug].into_iter().collect();

        let contents = build_edition_content_from_display_refs(
            &["bible.rahlfs_lxx".into()],
            &display_refs,
            &hit_slugs,
            &units,
        );

        assert_eq!(contents.len(), 2);
        assert_eq!(contents[0].display_ref, vec!["PSA", "144", "13"]);
        assert_eq!(
            contents[0].content_html.as_deref(),
            Some("εἰς πάσας τὰς γενεάς")
        );
        assert_eq!(contents[1].display_ref, vec!["PSA", "144", "13", "a"]);
        assert_eq!(
            contents[1].content_html.as_deref(),
            Some("πιστὸς κύριος ἐν τοῖς λόγοις αὐτοῦ")
        );
    }

    #[test]
    fn search_assembly_counts_slug_sharers_outside_the_hit() {
        // Verse 46 (slug A only) is the hit. Verse 46a also lists slug B,
        // which it shares with verse 46b. Only rows touching the hit are
        // emitted, but 46b still counts as a sharer of B, so 46a receives
        // the first of B's two units rather than both of them.
        let display_refs = vec![
            lxx_ref(1, &["1KI", "2", "46"], &["a"]),
            lxx_ref(2, &["1KI", "2", "46", "a"], &["a", "b"]),
            lxx_ref(3, &["1KI", "2", "46", "b"], &["b"]),
        ];
        let units = index_text_units(&[
            lxx_unit("a", "a-0"),
            lxx_unit("a", "a-1"),
            lxx_unit("b", "b-0"),
            lxx_unit("b", "b-1"),
        ]);
        let hit_slug = String::from("a");
        let hit_slugs: HashSet<&String> = [&hit_slug].into_iter().collect();

        let contents = build_edition_content_from_display_refs(
            &["bible.rahlfs_lxx".into()],
            &display_refs,
            &hit_slugs,
            &units,
        );

        let got: Vec<(Vec<String>, Option<String>)> = contents
            .into_iter()
            .map(|c| (c.display_ref, c.content_html))
            .collect();
        let expected: Vec<(Vec<String>, Option<String>)> = vec![
            (refs1(&["1KI", "2", "46"]), Some("a-0".into())),
            (refs1(&["1KI", "2", "46", "a"]), Some("a-1".into())),
            (refs1(&["1KI", "2", "46", "a"]), Some("b-0".into())),
        ];
        assert_eq!(got, expected);
    }

    fn refs1(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn choose_driver_context_skips_empty_and_not_found_editions() {
        let context = TextService::choose_driver_context(
            vec![
                ("bible.sblgnt".into(), "default", Ok(vec![])),
                (
                    "bible.bhsa".into(),
                    "bhs",
                    Err(AppError::NotFound("missing".into())),
                ),
                (
                    "af.grc".into(),
                    "default",
                    Ok(vec![OrderedVerse {
                        textual_edition_slug: "af.grc".into(),
                        order_tradition_slug: "default".into(),
                        verse_id: 1,
                        verse_reference: vec!["Didache".into(), "3".into(), "1".into()],
                        text_unit_slugs: vec!["did.3.1".into()],
                        corpus: "af".into(),
                        corpus_rank: 3,
                        order_in_tradition: 1,
                    }]),
                ),
            ],
            "Did 3",
        )
        .unwrap();

        assert_eq!(context.edition, "af.grc");
        assert_eq!(context.order_tradition, "default");
        assert_eq!(context.verses.len(), 1);
        assert_eq!(context.verses[0].verse_reference, vec!["Didache", "3", "1"]);
    }

    #[test]
    fn choose_driver_context_propagates_non_not_found_errors() {
        let err = TextService::choose_driver_context(
            vec![(
                "af.grc".into(),
                "default",
                Err(AppError::InvalidReference("bad range".into())),
            )],
            "Did 3-2",
        )
        .unwrap_err();

        match err {
            AppError::InvalidReference(message) => assert_eq!(message, "bad range"),
            other => panic!("unexpected error: {:?}", other),
        }
    }

    #[test]
    fn dedupe_verses_prefers_requested_order_tradition() {
        let deduped = dedupe_verses_by_tradition(
            vec![
                OrderedVerse {
                    textual_edition_slug: "bible.jps".into(),
                    order_tradition_slug: "default".into(),
                    verse_id: 1,
                    verse_reference: vec!["Gen".into(), "1".into(), "1".into()],
                    text_unit_slugs: vec!["gen.1.1".into()],
                    corpus: "ot".into(),
                    corpus_rank: 1,
                    order_in_tradition: 1,
                },
                OrderedVerse {
                    textual_edition_slug: "bible.jps".into(),
                    order_tradition_slug: "bhs".into(),
                    verse_id: 1,
                    verse_reference: vec!["Genesis".into(), "1".into(), "1".into()],
                    text_unit_slugs: vec!["gen.1.1".into()],
                    corpus: "ot".into(),
                    corpus_rank: 1,
                    order_in_tradition: 1,
                },
            ],
            "bhs",
        );

        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].order_tradition_slug, "bhs");
        assert_eq!(
            deduped[0].verse_reference,
            vec!["Genesis", "1", "1"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
    }

    fn chapter_row(edition: &str, book: &str, label: &str, min_verse_id: u32) -> BookChapterRow {
        BookChapterRow {
            textual_edition_slug: edition.into(),
            book_token: book.into(),
            chapter_label: label.into(),
            min_verse_id,
        }
    }

    #[test]
    fn build_books_places_sirach_prologue_before_chapter_one() {
        // bible.brenton has no prologue and lower verse ids; sorting labels by
        // verse_id across editions put `prologue` between 6 and 7.
        let mut rows = Vec::new();
        for (index, label) in ["1", "2", "3", "4", "5", "6", "7", "8"].iter().enumerate() {
            rows.push(chapter_row("bible.brenton", "SIR", label, 24131 + index as u32 * 20));
        }
        rows.push(chapter_row("bible.rahlfs_lxx", "SIR", "prologue", 24264));
        for (index, label) in ["1", "2", "3", "4", "5", "6", "7", "8"].iter().enumerate() {
            rows.push(chapter_row("bible.rahlfs_lxx", "SIR", label, 24300 + index as u32 * 20));
        }

        let books = build_books_from_chapter_rows(rows);

        assert_eq!(books.len(), 1);
        assert_eq!(
            books[0].chapters,
            vec!["prologue", "1", "2", "3", "4", "5", "6", "7", "8"]
        );
    }

    #[test]
    fn merge_chapter_order_slots_extra_labels_after_their_predecessor() {
        let mut base: Vec<String> = ["1", "2", "3"].iter().map(|s| s.to_string()).collect();
        let other: Vec<String> = ["a", "b", "1", "2", "2a", "3", "4"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        merge_chapter_order(&mut base, &other);
        assert_eq!(base, vec!["a", "b", "1", "2", "2a", "3", "4"]);

        // Labels the base already has keep the base's order.
        let mut base: Vec<String> = ["36", "37", "38"].iter().map(|s| s.to_string()).collect();
        let other: Vec<String> = ["38", "36", "37", "39"].iter().map(|s| s.to_string()).collect();
        merge_chapter_order(&mut base, &other);
        assert_eq!(base, vec!["36", "37", "38", "39"]);
    }

    #[test]
    fn build_books_from_chapter_rows_maps_af_alias_tokens() {
        let books = build_books_from_chapter_rows(vec![
            chapter_row("af.grc", "Barnabas", "1", 1),
            chapter_row("af.grc", "Ign.Eph", "1", 2),
        ]);

        assert_eq!(books.len(), 2);
        assert_eq!(books[0].name, "Ignatius to Ephesians");
        assert_eq!(books[1].name, "Epistle of Barnabas");
    }
}
