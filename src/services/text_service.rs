use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use clickhouse::Row;
use serde::Deserialize;
use tokio::sync::RwLock;

use crate::db::client::DbClient;
use crate::db::models::TextUnitContentRow;
use crate::error::AppError;
use crate::models::domain::{
    Book, EditionContent, NavigationInfo, RangeInfo, SearchResultRow, TextResponse,
};
use crate::models::reference::{
    corpus_rank, corpus_rank_sql, format_reference, format_reference_range,
    lookup_book_by_reference_token, ParsedReference, RangeClause, RangeFilter,
    ReferenceGranularity, ReferenceSelector, VerseReference,
};
use crate::models::search::SearchScope;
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

#[derive(Debug, Clone, Row, Deserialize)]
struct ScopedOrderedVerseRow {
    scope_id: String,
    textual_edition_slug: String,
    order_tradition_slug: String,
    verse_id: u32,
    verse_reference: Vec<String>,
    text_unit_slugs: Vec<String>,
    corpus: String,
    corpus_rank: u8,
    order_in_tradition: u32,
}

#[derive(Debug, Clone, Row, Deserialize)]
struct BookChapterRow {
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
    global_books_cache: RwLock<Option<Vec<Book>>>,
    edition_books_cache: RwLock<HashMap<String, Vec<Book>>>,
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
        Self {
            db,
            global_books_cache: RwLock::new(None),
            edition_books_cache: RwLock::new(HashMap::new()),
        }
    }

    // TODO: push tradition mapping into the data layer instead of hardcoding.
    pub fn order_tradition_slug_for(primary_edition: &str) -> &'static str {
        match primary_edition {
            "bible.bhsa" | "bible.jps" => "bhs",
            "bible.rahlfs_lxx"
            | "bible.rahlfs_lxx.dan_og"
            | "bible.rahlfs_lxx.jdg_a"
            | "bible.rahlfs_lxx.jos_a"
            | "bible.en_lxx" => "lxx",
            _ => "default",
        }
    }

    pub fn order_position_expr_for(primary_edition: &str, alias: &str) -> String {
        // TODO: move tradition-specific ordering rules into the data layer.
        match primary_edition {
            "bible.bhsa" | "bible.jps" => {
                format!("coalesce({alias}.position_in_bhs, {alias}.position_in_default)")
            }
            "bible.rahlfs_lxx"
            | "bible.rahlfs_lxx.dan_og"
            | "bible.rahlfs_lxx.jdg_a"
            | "bible.rahlfs_lxx.jos_a"
            | "bible.en_lxx" => {
                format!("coalesce({alias}.position_in_lxx, {alias}.position_in_default)")
            }
            _ => format!("{alias}.position_in_default"),
        }
    }

    pub async fn get_books_for_edition(&self, edition: &str) -> Result<Vec<Book>, AppError> {
        {
            let cache = self.edition_books_cache.read().await;
            if let Some(books) = cache.get(edition) {
                return Ok(books.clone());
            }
        }

        let sql = format!(
            r#"
            SELECT
                verse_reference[1] AS book_token,
                verse_reference[2] AS chapter_label,
                min(verse_id) AS min_verse_id
            FROM ref_lookup
            WHERE textual_edition_slug = '{}'
              AND length(verse_reference) >= 2
            GROUP BY book_token, chapter_label
            ORDER BY book_token, min_verse_id
            "#,
            escape_sql_string(edition)
        );

        let rows: Vec<BookChapterRow> = self.db.query_fetch_all(&sql).await?;
        let books = build_books_from_chapter_rows(rows);

        {
            let mut cache = self.edition_books_cache.write().await;
            cache.insert(edition.to_string(), books.clone());
        }

        Ok(books)
    }

    pub async fn get_books_for_editions(&self, editions: &[String]) -> Result<Vec<Book>, AppError> {
        if editions.is_empty() {
            return self.get_all_books_with_max_chapters().await;
        }

        let mut merged: HashMap<u32, Book> = HashMap::new();
        for edition in editions {
            for book in self.get_books_for_edition(edition).await? {
                merged
                    .entry(book.id)
                    .and_modify(|existing| {
                        for chapter in &book.chapters {
                            if !existing.chapters.contains(chapter) {
                                existing.chapters.push(chapter.clone());
                            }
                        }
                    })
                    .or_insert(book);
            }
        }

        let mut books = merged.into_values().collect::<Vec<_>>();
        books.sort_by_key(|book| book.id);
        Ok(books)
    }

    pub async fn get_all_books_with_max_chapters(&self) -> Result<Vec<Book>, AppError> {
        {
            let cache = self.global_books_cache.read().await;
            if let Some(books) = &*cache {
                return Ok(books.clone());
            }
        }

        let sql = r#"
            SELECT
                verse_reference[1] AS book_token,
                verse_reference[2] AS chapter_label,
                min(verse_id) AS min_verse_id
            FROM ref_lookup
            WHERE length(verse_reference) >= 2
            GROUP BY book_token, chapter_label
            ORDER BY book_token, min_verse_id
        "#;

        let rows: Vec<BookChapterRow> = self.db.query_fetch_all(sql).await?;
        let books = build_books_from_chapter_rows(rows);

        {
            let mut cache = self.global_books_cache.write().await;
            *cache = Some(books.clone());
        }

        Ok(books)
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
        let delimiters = self.get_ref_delimiters(&driver_context.edition).await?;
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
        let upper_bound = self
            .fetch_next_ordered_slot(&primary_edition, last_driver_slot)
            .await?;

        let mut display_verses = self
            .fetch_display_verses(
                editions,
                order_tradition,
                &primary_edition,
                first_driver_slot,
                upper_bound,
            )
            .await?;
        display_verses.extend(
            self.fetch_ordered_verses_for_slug_overlap(
                editions,
                order_tradition,
                &primary_edition,
                &driver_slug_set,
            )
            .await?,
        );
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
        let text_units = self.fetch_text_units(editions, &content_slugs).await?;
        let rows =
            self.assemble_text_rows(editions, &driver_slot_groups, &display_verses, &text_units);

        let navigation = self
            .calculate_navigation(
                &primary_edition,
                order_tradition,
                reference,
                &driver_verses,
                &delimiters,
            )
            .await?;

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
        let mut candidates = Vec::with_capacity(editions.len());

        for edition in editions {
            let order_tradition = Self::order_tradition_slug_for(edition);
            let resolution = self
                .resolve_reference(edition, order_tradition, reference)
                .await;
            candidates.push((edition.clone(), order_tradition, resolution));
        }

        Self::choose_driver_context(candidates, &reference.input)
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

        // Fetch ref_lookup rows for all display editions that overlap with hit slugs
        let display_refs = self
            .fetch_display_refs_by_slugs(editions, &all_hit_slugs)
            .await?;

        // Fetch text_unit content for all slugs across all display editions
        let all_display_slugs: Vec<String> = unique_slugs(
            display_refs
                .iter()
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

            let mut editions_content =
                build_edition_content_from_display_refs(editions, &hit_display_refs, &units_by_key);

            // Inject "temp" markers into content_json for the search edition
            inject_temp_markers(
                &mut editions_content,
                &hit.search_edition,
                &hit.hot_tokens,
                &hit.warm_tokens,
            );

            // display_ref comes directly from the search query (search edition's verse_reference)
            let display_ref = if hit.display_ref.is_empty() {
                // Fallback: try to derive from display refs
                hit_display_refs
                    .iter()
                    .find(|dr| dr.textual_edition_slug == primary_edition)
                    .map(|dr| dr.verse_reference.clone())
                    .unwrap_or_default()
            } else {
                hit.display_ref.clone()
            };

            rows.push(SearchResultRow {
                display_ref,
                search_edition: hit.search_edition.clone(),
                editions: editions_content,
            });
        }

        Ok(rows)
    }

    pub async fn range_filter_subquery(
        &self,
        primary_edition: &str,
        range_filter: &RangeFilter,
    ) -> Result<String, AppError> {
        let order_tradition = Self::order_tradition_slug_for(primary_edition);
        let mut subqueries = Vec::new();

        for clause in &range_filter.clauses {
            subqueries.push(self.range_clause_subquery(
                primary_edition,
                order_tradition,
                clause,
            )?);
        }

        Ok(subqueries.join(" UNION DISTINCT "))
    }

    async fn get_ref_delimiters(&self, edition: &str) -> Result<Vec<String>, AppError> {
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
        match &reference.selector {
            ReferenceSelector::Chapter { book, chapter } => {
                let book_tokens = sql_string_list(&book.reference_tokens);
                let condition = format!(
                    "length(rl.verse_reference) >= 2 AND rl.verse_reference[1] IN ({}) AND toUInt32OrZero(rl.verse_reference[2]) = {}",
                    book_tokens, chapter
                );
                self.fetch_ordered_verses_by_condition(
                    primary_edition,
                    order_tradition,
                    primary_edition,
                    &condition,
                )
                .await
            }
            ReferenceSelector::Exact { book, tail } if tail.len() == 1 => {
                let condition = format!(
                    "length(rl.verse_reference) >= 2 AND rl.verse_reference[1] IN ({}) AND rl.verse_reference[2] = '{}'",
                    sql_string_list(&book.reference_tokens),
                    escape_sql_string(&tail[0]),
                );
                self.fetch_ordered_verses_by_condition(
                    primary_edition,
                    order_tradition,
                    primary_edition,
                    &condition,
                )
                .await
            }
            ReferenceSelector::Exact { .. } => {
                let condition =
                    exact_reference_condition("rl.verse_reference", &reference.exact_references());
                self.fetch_ordered_verses_by_condition(
                    primary_edition,
                    order_tradition,
                    primary_edition,
                    &condition,
                )
                .await
            }
            ReferenceSelector::Range { .. } => {
                let (start_candidates, end_candidates) = reference
                    .range_reference_candidates()
                    .ok_or_else(|| AppError::Internal("Expected range reference".into()))?;
                let start = self
                    .fetch_exact_verse(primary_edition, order_tradition, &start_candidates)
                    .await?
                    .ok_or_else(|| {
                        AppError::NotFound(format!("Reference '{}' not found", reference.input))
                    })?;
                let end = self
                    .fetch_exact_verse(primary_edition, order_tradition, &end_candidates)
                    .await?
                    .ok_or_else(|| {
                        AppError::NotFound(format!("Reference '{}' not found", reference.input))
                    })?;

                if start.verse_id > end.verse_id {
                    return Err(AppError::InvalidReference(format!(
                        "Invalid range: {}",
                        reference.input
                    )));
                }

                let condition = format!(
                    "rl.verse_id BETWEEN {} AND {}",
                    start.verse_id, end.verse_id
                );
                self.fetch_ordered_verses_by_condition(
                    primary_edition,
                    order_tradition,
                    primary_edition,
                    &condition,
                )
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
        let condition = exact_reference_condition("rl.verse_reference", candidates);
        let rows = self
            .fetch_ordered_verses_by_condition(
                primary_edition,
                order_tradition,
                primary_edition,
                &condition,
            )
            .await?;
        Ok(rows.into_iter().next())
    }

    async fn fetch_ordered_verses_by_condition(
        &self,
        edition: &str,
        _order_tradition: &str,
        ordering_edition: &str,
        condition: &str,
    ) -> Result<Vec<OrderedVerse>, AppError> {
        let sql = self.ordered_verses_query(
            ordering_edition,
            &format!("rl.textual_edition_slug = '{}'", escape_sql_string(edition)),
            condition,
        );
        let rows: Vec<OrderedVerseRow> = self.db.query_fetch_all(&sql).await?;
        Ok(rows.into_iter().map(OrderedVerse::from).collect())
    }

    async fn fetch_ordered_verses_for_slug_overlap(
        &self,
        editions: &[String],
        order_tradition: &str,
        ordering_edition: &str,
        slugs: &[String],
    ) -> Result<Vec<OrderedVerse>, AppError> {
        if editions.is_empty() || slugs.is_empty() {
            return Ok(vec![]);
        }

        let edition_list = sql_string_list(editions);
        let slug_array = sql_string_array(slugs);
        let sql = self.ordered_verses_query(
            ordering_edition,
            &format!("rl.textual_edition_slug IN ({})", edition_list),
            &format!("hasAny(rl.text_unit_slugs, {})", slug_array),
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
        ordering_edition: &str,
        start_slot: OrderSlot,
        end_slot: Option<OrderSlot>,
    ) -> Result<Vec<OrderedVerse>, AppError> {
        if editions.is_empty() {
            return Ok(vec![]);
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
            WITH ordered AS (
                SELECT
                    rl.textual_edition_slug,
                    {tradition_slug_expr} AS order_tradition_slug,
                    rl.verse_id,
                    rl.verse_reference,
                    rl.text_unit_slugs,
                    any(toi.corpus) AS corpus,
                    min({corpus_rank_expr}) AS corpus_rank,
                    min(ifNull({order_position_expr}, toUInt32(4294967295))) AS order_in_tradition
                FROM ref_lookup rl
                ARRAY JOIN rl.text_unit_slugs AS joined_text_unit_slug
                LEFT JOIN tradition_ordering_index toi ON toi.text_unit_slug = joined_text_unit_slug
                WHERE rl.textual_edition_slug IN ({edition_list})
                GROUP BY
                    rl.textual_edition_slug,
                    rl.verse_id,
                    rl.verse_reference,
                    rl.text_unit_slugs
            )
            SELECT
                textual_edition_slug,
                order_tradition_slug,
                verse_id,
                verse_reference,
                text_unit_slugs,
                corpus,
                corpus_rank,
                order_in_tradition
            FROM ordered
            WHERE {lower_bound}{upper_bound}
            ORDER BY corpus_rank, order_in_tradition, textual_edition_slug, verse_id
            "#,
            tradition_slug_expr = tradition_slug_sql("rl"),
            corpus_rank_expr = corpus_rank_sql("toi.corpus"),
            order_position_expr = Self::order_position_expr_for(ordering_edition, "toi"),
            edition_list = edition_list,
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
        anchor: OrderSlot,
    ) -> Result<Option<OrderSlot>, AppError> {
        #[derive(Row, Deserialize)]
        struct SlotRow {
            corpus_rank: u8,
            order_in_tradition: u32,
        }

        let sql = format!(
            r#"
            WITH ordered AS (
                SELECT
                    min({corpus_rank_expr}) AS corpus_rank,
                    min(ifNull({order_position_expr}, toUInt32(4294967295))) AS order_in_tradition
                FROM ref_lookup rl
                ARRAY JOIN rl.text_unit_slugs AS joined_text_unit_slug
                LEFT JOIN tradition_ordering_index toi ON toi.text_unit_slug = joined_text_unit_slug
                WHERE rl.textual_edition_slug = '{edition}'
                GROUP BY rl.verse_id, rl.verse_reference
            )
            SELECT
                corpus_rank,
                order_in_tradition
            FROM ordered
            WHERE
                corpus_rank > {anchor_corpus_rank}
                OR (
                    corpus_rank = {anchor_corpus_rank}
                    AND order_in_tradition > {anchor_order}
                )
            GROUP BY corpus_rank, order_in_tradition
            ORDER BY corpus_rank, order_in_tradition
            LIMIT 1
            "#,
            corpus_rank_expr = corpus_rank_sql("toi.corpus"),
            order_position_expr = Self::order_position_expr_for(edition, "toi"),
            edition = escape_sql_string(edition),
            anchor_corpus_rank = anchor.corpus_rank,
            anchor_order = anchor.order_in_tradition,
        );

        let row: Option<SlotRow> = self.db.query_fetch_optional(&sql).await?;
        Ok(row.map(|row| OrderSlot {
            corpus_rank: row.corpus_rank,
            order_in_tradition: row.order_in_tradition,
        }))
    }

    async fn fetch_search_scope_refs(
        &self,
        editions: &[String],
        order_tradition: &str,
        ordering_edition: &str,
        scope: SearchScope,
        scope_ids: &[String],
    ) -> Result<HashMap<String, Vec<OrderedVerse>>, AppError> {
        if editions.is_empty() || scope_ids.is_empty() {
            return Ok(HashMap::new());
        }

        let edition_list = sql_string_list(editions);
        let scope_id_list = sql_string_list(scope_ids);
        let corpus_rank_expr = corpus_rank_sql("toi.corpus");
        let order_position_expr = Self::order_position_expr_for(ordering_edition, "toi");

        let sql = match scope {
            SearchScope::Verse => format!(
                r#"
                SELECT
                    toString(rl.verse_id) AS scope_id,
                    rl.textual_edition_slug,
                    {tradition_slug_expr} AS order_tradition_slug,
                    rl.verse_id,
                    rl.verse_reference,
                    rl.text_unit_slugs,
                    any(toi.corpus) AS corpus,
                    min({corpus_rank_expr}) AS corpus_rank,
                    min(ifNull({order_position_expr}, toUInt32(4294967295))) AS order_in_tradition
                FROM ref_lookup rl
                ARRAY JOIN rl.text_unit_slugs AS joined_text_unit_slug
                LEFT JOIN tradition_ordering_index toi ON toi.text_unit_slug = joined_text_unit_slug
                WHERE rl.textual_edition_slug IN ({edition_list})
                  AND toString(rl.verse_id) IN ({scope_id_list})
                GROUP BY
                    scope_id,
                    rl.textual_edition_slug,
                    rl.verse_id,
                    rl.verse_reference,
                    rl.text_unit_slugs
                ORDER BY scope_id, corpus_rank, order_in_tradition, rl.verse_id
                "#,
                tradition_slug_expr = tradition_slug_sql("rl"),
                corpus_rank_expr = corpus_rank_expr,
                order_position_expr = order_position_expr,
                edition_list = edition_list,
                scope_id_list = scope_id_list,
            ),
            SearchScope::Parallel => format!(
                r#"
                SELECT
                    joined_text_unit_slug AS scope_id,
                    rl.textual_edition_slug,
                    {tradition_slug_expr} AS order_tradition_slug,
                    rl.verse_id,
                    rl.verse_reference,
                    rl.text_unit_slugs,
                    any(toi.corpus) AS corpus,
                    min({corpus_rank_expr}) AS corpus_rank,
                    min(ifNull({order_position_expr}, toUInt32(4294967295))) AS order_in_tradition
                FROM ref_lookup rl
                ARRAY JOIN rl.text_unit_slugs AS joined_text_unit_slug
                LEFT JOIN tradition_ordering_index toi ON toi.text_unit_slug = joined_text_unit_slug
                WHERE rl.textual_edition_slug IN ({edition_list})
                  AND joined_text_unit_slug IN ({scope_id_list})
                GROUP BY
                    scope_id,
                    rl.textual_edition_slug,
                    rl.verse_id,
                    rl.verse_reference,
                    rl.text_unit_slugs
                ORDER BY scope_id, corpus_rank, order_in_tradition, rl.verse_id
                "#,
                tradition_slug_expr = tradition_slug_sql("rl"),
                corpus_rank_expr = corpus_rank_expr,
                order_position_expr = order_position_expr,
                edition_list = edition_list,
                scope_id_list = scope_id_list,
            ),
            SearchScope::Phrase | SearchScope::Clause | SearchScope::Sentence => {
                let scope_column = scope.group_column();
                format!(
                    r#"
                    WITH scoped AS (
                        SELECT
                            toString({scope_column}) AS scope_id,
                            textual_edition_slug,
                            verse_id
                        FROM tokens
                        WHERE textual_edition_slug IN ({edition_list})
                          AND toString({scope_column}) IN ({scope_id_list})
                          AND {scope_column} != 0
                        GROUP BY scope_id, textual_edition_slug, verse_id
                    )
                    SELECT
                        scoped.scope_id,
                        rl.textual_edition_slug,
                        {tradition_slug_expr} AS order_tradition_slug,
                        rl.verse_id,
                        rl.verse_reference,
                        rl.text_unit_slugs,
                        any(toi.corpus) AS corpus,
                        min({corpus_rank_expr}) AS corpus_rank,
                        min(ifNull({order_position_expr}, toUInt32(4294967295))) AS order_in_tradition
                    FROM scoped
                    INNER JOIN ref_lookup rl
                      ON rl.textual_edition_slug = scoped.textual_edition_slug
                     AND rl.verse_id = scoped.verse_id
                    ARRAY JOIN rl.text_unit_slugs AS joined_text_unit_slug
                    LEFT JOIN tradition_ordering_index toi ON toi.text_unit_slug = joined_text_unit_slug
                    GROUP BY
                        scoped.scope_id,
                        rl.textual_edition_slug,
                        rl.verse_id,
                        rl.verse_reference,
                        rl.text_unit_slugs
                    ORDER BY scoped.scope_id, corpus_rank, order_in_tradition, rl.verse_id
                    "#,
                    tradition_slug_expr = tradition_slug_sql("rl"),
                    scope_column = scope_column,
                    edition_list = edition_list,
                    scope_id_list = scope_id_list,
                    corpus_rank_expr = corpus_rank_expr,
                    order_position_expr = order_position_expr,
                )
            }
        };

        let rows: Vec<ScopedOrderedVerseRow> = self.db.query_fetch_all(&sql).await?;
        let mut refs_by_scope = HashMap::new();

        for row in rows {
            refs_by_scope
                .entry(row.scope_id.clone())
                .or_insert_with(Vec::new)
                .push(OrderedVerse::from(row));
        }

        for verses in refs_by_scope.values_mut() {
            *verses = dedupe_verses_by_tradition(std::mem::take(verses), order_tradition);
        }

        Ok(refs_by_scope)
    }

    async fn fetch_text_units(
        &self,
        editions: &[String],
        slugs: &[String],
    ) -> Result<Vec<TextUnitContentRow>, AppError> {
        if editions.is_empty() || slugs.is_empty() {
            return Ok(vec![]);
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
        slugs: &[String],
    ) -> Result<Vec<DisplayRefRow>, AppError> {
        if editions.is_empty() || slugs.is_empty() {
            return Ok(vec![]);
        }

        let edition_list = sql_string_list(editions);
        let slug_array = sql_string_array(slugs);
        let sql = format!(
            r#"
            SELECT
                textual_edition_slug,
                verse_id,
                verse_reference,
                text_unit_slugs
            FROM ref_lookup
            WHERE textual_edition_slug IN ({edition_list})
              AND hasAny(text_unit_slugs, {slug_array})
            ORDER BY textual_edition_slug, verse_id
            "#,
            edition_list = edition_list,
            slug_array = slug_array,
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

    fn expand_edition_content(
        &self,
        editions: &[String],
        display_verses: &[OrderedVerse],
        text_units: &[TextUnitContentRow],
    ) -> Vec<EditionContent> {
        let units_by_key = index_text_units(text_units);
        expand_edition_content_from_map(editions, display_verses, &units_by_key)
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

        let previous_window = self
            .fetch_adjacent_window(primary_edition, order_tradition, first, window_size, true)
            .await?;
        let next_window = self
            .fetch_adjacent_window(primary_edition, order_tradition, last, window_size, false)
            .await?;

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
        _order_tradition: &str,
        anchor: &OrderedVerse,
        window_size: usize,
        backwards: bool,
    ) -> Result<Option<Vec<VerseReference>>, AppError> {
        let comparator = if backwards { "<" } else { ">" };
        let sort_dir = if backwards { "DESC" } else { "ASC" };
        let sql = format!(
            r#"
            WITH ordered AS (
                SELECT
                    rl.verse_id,
                    rl.verse_reference,
                    min({corpus_rank_expr}) AS corpus_rank,
                    min(ifNull({order_position_expr}, toUInt32(4294967295))) AS order_in_tradition
                FROM ref_lookup rl
                ARRAY JOIN rl.text_unit_slugs AS joined_text_unit_slug
                LEFT JOIN tradition_ordering_index toi ON toi.text_unit_slug = joined_text_unit_slug
                WHERE rl.textual_edition_slug = '{edition}'
                GROUP BY rl.verse_id, rl.verse_reference
            )
            SELECT verse_reference
            FROM ordered
            WHERE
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
            ORDER BY corpus_rank {dir}, order_in_tradition {dir}, verse_id {dir}
            LIMIT {window_size}
            "#,
            corpus_rank_expr = corpus_rank_sql("toi.corpus"),
            order_position_expr = Self::order_position_expr_for(edition, "toi"),
            edition = escape_sql_string(edition),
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
        ordering_edition: &str,
        edition_condition: &str,
        extra_condition: &str,
    ) -> String {
        format!(
            r#"
            SELECT
                rl.textual_edition_slug,
                {tradition_slug_expr} AS order_tradition_slug,
                rl.verse_id,
                rl.verse_reference,
                rl.text_unit_slugs,
                any(toi.corpus) AS corpus,
                min({corpus_rank_expr}) AS corpus_rank,
                min(ifNull({order_position_expr}, toUInt32(4294967295))) AS order_in_tradition
            FROM ref_lookup rl
            ARRAY JOIN rl.text_unit_slugs AS joined_text_unit_slug
            LEFT JOIN tradition_ordering_index toi ON toi.text_unit_slug = joined_text_unit_slug
            WHERE {edition_condition}
              AND {extra_condition}
            GROUP BY
                rl.textual_edition_slug,
                rl.verse_id,
                rl.verse_reference,
                rl.text_unit_slugs
            ORDER BY corpus_rank, order_in_tradition, rl.verse_id
            "#,
            tradition_slug_expr = tradition_slug_sql("rl"),
            corpus_rank_expr = corpus_rank_sql("toi.corpus"),
            order_position_expr = Self::order_position_expr_for(ordering_edition, "toi"),
            edition_condition = edition_condition,
            extra_condition = extra_condition,
        )
    }

    fn range_clause_subquery(
        &self,
        primary_edition: &str,
        _order_tradition: &str,
        clause: &RangeClause,
    ) -> Result<String, AppError> {
        let primary_edition = escape_sql_string(primary_edition);

        let subquery = match clause {
            RangeClause::Corpus(corpus) => {
                let ids = corpus.corpus_ids();
                if ids.len() == 1 {
                    format!(
                        "SELECT text_unit_slug FROM tradition_ordering_index WHERE corpus = '{}'",
                        ids[0]
                    )
                } else {
                    let in_list = ids.iter().map(|id| format!("'{}'", id)).collect::<Vec<_>>().join(", ");
                    format!(
                        "SELECT text_unit_slug FROM tradition_ordering_index WHERE corpus IN ({})",
                        in_list
                    )
                }
            }
            RangeClause::Book { book } => format!(
                "SELECT DISTINCT arrayJoin(text_unit_slugs) AS text_unit_slug FROM ref_lookup WHERE textual_edition_slug = '{}' AND verse_reference[1] IN ({})",
                primary_edition,
                sql_string_list(&book.reference_tokens)
            ),
            RangeClause::BookRange { books, .. } => {
                let tokens = books
                    .iter()
                    .flat_map(|book| book.reference_tokens.clone())
                    .collect::<Vec<_>>();
                format!(
                    "SELECT DISTINCT arrayJoin(text_unit_slugs) AS text_unit_slug FROM ref_lookup WHERE textual_edition_slug = '{}' AND verse_reference[1] IN ({})",
                    primary_edition,
                    sql_string_list(&tokens)
                )
            }
            RangeClause::ChapterRange {
                book,
                start_chapter,
                end_chapter,
            } => format!(
                "SELECT DISTINCT arrayJoin(text_unit_slugs) AS text_unit_slug FROM ref_lookup WHERE textual_edition_slug = '{}' AND verse_reference[1] IN ({}) AND length(verse_reference) >= 2 AND toUInt32OrZero(verse_reference[2]) BETWEEN {} AND {}",
                primary_edition,
                sql_string_list(&book.reference_tokens),
                start_chapter,
                end_chapter
            ),
            RangeClause::Reference(reference) => match &reference.selector {
                ReferenceSelector::Chapter { book, chapter } => format!(
                    "SELECT DISTINCT arrayJoin(text_unit_slugs) AS text_unit_slug FROM ref_lookup WHERE textual_edition_slug = '{}' AND verse_reference[1] IN ({}) AND length(verse_reference) >= 2 AND toUInt32OrZero(verse_reference[2]) = {}",
                    primary_edition,
                    sql_string_list(&book.reference_tokens),
                    chapter
                ),
                ReferenceSelector::Exact { book, tail } if tail.len() == 1 => format!(
                    "SELECT DISTINCT arrayJoin(text_unit_slugs) AS text_unit_slug FROM ref_lookup WHERE textual_edition_slug = '{}' AND length(verse_reference) >= 2 AND verse_reference[1] IN ({}) AND verse_reference[2] = '{}'",
                    primary_edition,
                    sql_string_list(&book.reference_tokens),
                    escape_sql_string(&tail[0])
                ),
                ReferenceSelector::Exact { .. } => format!(
                    "SELECT DISTINCT arrayJoin(text_unit_slugs) AS text_unit_slug FROM ref_lookup WHERE textual_edition_slug = '{}' AND {}",
                    primary_edition,
                    exact_reference_condition("verse_reference", &reference.exact_references())
                ),
                ReferenceSelector::Range { .. } => {
                    let (start_candidates, end_candidates) = reference
                        .range_reference_candidates()
                        .ok_or_else(|| AppError::Internal("Expected range reference".into()))?;
                    let start_condition = exact_reference_condition("verse_reference", &start_candidates);
                    let end_condition = exact_reference_condition("verse_reference", &end_candidates);

                    format!(
                        "SELECT DISTINCT arrayJoin(text_unit_slugs) AS text_unit_slug FROM ref_lookup WHERE textual_edition_slug = '{}' AND verse_id BETWEEN (SELECT min(verse_id) FROM ref_lookup WHERE textual_edition_slug = '{}' AND {}) AND (SELECT min(verse_id) FROM ref_lookup WHERE textual_edition_slug = '{}' AND {})",
                        primary_edition,
                        primary_edition,
                        start_condition,
                        primary_edition,
                        end_condition
                    )
                }
            },
        };

        Ok(subquery)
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

impl From<ScopedOrderedVerseRow> for OrderedVerse {
    fn from(row: ScopedOrderedVerseRow) -> Self {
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

/// ClickHouse expression that derives order_tradition_slug from textual_edition_slug.
/// TODO: push tradition mapping into the data layer instead of hardcoding.
fn tradition_slug_sql(alias: &str) -> String {
    format!(
        "multiIf(\
            {alias}.textual_edition_slug IN (\
                'bible.bhsa', 'bible.jps'\
            ), 'bhs', \
            {alias}.textual_edition_slug IN (\
                'bible.rahlfs_lxx', 'bible.rahlfs_lxx.dan_og', \
                'bible.rahlfs_lxx.jdg_a', 'bible.rahlfs_lxx.jos_a', \
                'bible.en_lxx'\
            ), 'lxx', \
            'default')"
    )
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

fn collect_driver_slots(driver_verses: &[OrderedVerse]) -> Vec<OrderSlot> {
    collect_driver_slot_groups(driver_verses)
        .into_iter()
        .map(|group| group.slot)
        .collect()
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

        let target_row = driver_slot_groups.iter().enumerate().find_map(|(index, group)| {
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
fn build_edition_content_from_display_refs(
    editions: &[String],
    display_refs: &[&DisplayRefRow],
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

        // Deduplicate slugs across multiple overlapping ref_lookup rows
        let mut seen_slugs: HashSet<&str> = HashSet::new();
        for dr in edition_refs.iter() {
            for slug in &dr.text_unit_slugs {
                if !seen_slugs.insert(slug.as_str()) {
                    continue;
                }
                if let Some(text_units) =
                    units_by_key.get(&(dr.textual_edition_slug.clone(), slug.clone()))
                {
                    for text_unit in text_units {
                        contents.push(EditionContent {
                            edition: dr.textual_edition_slug.clone(),
                            display_ref: dr.verse_reference.clone(),
                            content_type: text_unit.kind.clone(),
                            offset: text_unit.offset,
                            content_html: text_unit.content_html.clone(),
                            content_json: text_unit
                                .content_json
                                .as_ref()
                                .and_then(|value| serde_json::from_str(value).ok()),
                        });
                    }
                }
            }
        }
    }

    contents
}

fn build_books_from_chapter_rows(rows: Vec<BookChapterRow>) -> Vec<Book> {
    let mut books_by_id: BTreeMap<u32, Book> = BTreeMap::new();

    for row in rows {
        let _ = row.min_verse_id;
        if let Some(book) = lookup_book_by_reference_token(&row.book_token) {
            books_by_id
                .entry(book.id)
                .and_modify(|existing| {
                    if !existing.chapters.contains(&row.chapter_label) {
                        existing.chapters.push(row.chapter_label.clone());
                    }
                })
                .or_insert_with(|| Book {
                    id: book.id,
                    name: book.display_name,
                    abbreviation: book.abbrev,
                    chapters: vec![row.chapter_label.clone()],
                });
        }
    }

    books_by_id.into_values().collect()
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

/// Inject `"temp": "hot"` or `"temp": "warm"` into `content_json` token objects
/// for the edition that produced the search match. Token objects have `"id"` fields
/// that correspond to `token_id` in the tokens table.
fn inject_temp_markers(
    editions_content: &mut [EditionContent],
    search_edition: &str,
    hot_tokens: &[u32],
    warm_tokens: &[u32],
) {
    if hot_tokens.is_empty() && warm_tokens.is_empty() {
        return;
    }
    let hot_set: HashSet<u32> = hot_tokens.iter().copied().collect();
    let warm_set: HashSet<u32> = warm_tokens.iter().copied().collect();

    for ec in editions_content.iter_mut() {
        if ec.edition != search_edition {
            continue;
        }
        if let Some(ref mut json) = ec.content_json {
            if let Some(arr) = json.as_array_mut() {
                for token in arr {
                    if let Some(id) = token.get("id").and_then(|v| v.as_u64()) {
                        let id = id as u32;
                        if hot_set.contains(&id) {
                            token.as_object_mut().map(|obj| {
                                obj.insert("temp".into(), serde_json::Value::String("hot".into()))
                            });
                        } else if warm_set.contains(&id) {
                            token.as_object_mut().map(|obj| {
                                obj.insert("temp".into(), serde_json::Value::String("warm".into()))
                            });
                        }
                    }
                }
            }
        }
    }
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

        // Count how many verses reference each slug so we can divide
        // text_units evenly. E.g. LXX 1KI 2:46 has 12 sub-verses all
        // pointing to the same slug with 12 text_unit rows.
        let mut slug_verse_count: HashMap<&str, usize> = HashMap::new();
        for verse in edition_verses.iter() {
            for slug in &verse.text_unit_slugs {
                *slug_verse_count.entry(slug.as_str()).or_insert(0) += 1;
            }
        }

        // Cursor per slug: tracks how many text_units have been consumed.
        let mut slug_cursor: HashMap<&str, usize> = HashMap::new();

        for verse in edition_verses.iter() {
            for slug in &verse.text_unit_slugs {
                if let Some(text_units) =
                    units_by_key.get(&(verse.textual_edition_slug.clone(), slug.clone()))
                {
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

                    for text_unit in &text_units[start..end] {
                        contents.push(EditionContent {
                            edition: verse.textual_edition_slug.clone(),
                            display_ref: verse.verse_reference.clone(),
                            content_type: text_unit.kind.clone(),
                            offset: text_unit.offset,
                            content_html: text_unit.content_html.clone(),
                            content_json: text_unit
                                .content_json
                                .as_ref()
                                .and_then(|value| serde_json::from_str(value).ok()),
                        });
                    }

                    *cursor = end;
                }
            }
        }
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

fn build_search_display_ref(
    editions: &[String],
    driver_verses: &[OrderedVerse],
    fallback_verses: &[OrderedVerse],
    resolved_scope_verses: &[OrderedVerse],
    delimiters: &[String],
) -> Vec<String> {
    let verses = if !driver_verses.is_empty() {
        driver_verses.to_vec()
    } else if let Some(verses) = select_preferred_edition_verses(editions, fallback_verses) {
        verses
    } else if let Some(verses) = select_preferred_edition_verses(editions, resolved_scope_verses) {
        verses
    } else {
        vec![]
    };

    if let (Some(first), Some(last)) = (verses.first(), verses.last()) {
        if first.verse_reference == last.verse_reference {
            first.verse_reference.clone()
        } else {
            vec![format_reference_range(
                &first.verse_reference,
                &last.verse_reference,
                &delimiters,
            )]
        }
    } else {
        vec![]
    }
}

fn select_preferred_edition_verses(
    editions: &[String],
    verses: &[OrderedVerse],
) -> Option<Vec<OrderedVerse>> {
    let mut grouped: HashMap<&str, Vec<OrderedVerse>> = HashMap::new();
    for verse in verses {
        grouped
            .entry(verse.textual_edition_slug.as_str())
            .or_default()
            .push(verse.clone());
    }

    for edition in editions {
        if let Some(mut edition_verses) = grouped.remove(edition.as_str()) {
            edition_verses
                .sort_by_key(|verse| (verse.corpus_rank, verse.order_in_tradition, verse.verse_id));
            return Some(edition_verses);
        }
    }

    let mut remaining = grouped.into_values().next()?;
    remaining.sort_by_key(|verse| (verse.corpus_rank, verse.order_in_tradition, verse.verse_id));
    Some(remaining)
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
    fn order_expression_uses_lxx_fallback() {
        let expr = TextService::order_position_expr_for("bible.en_lxx", "toi");
        assert!(expr.contains("position_in_lxx"));
        assert!(expr.contains("position_in_default"));
    }

    #[test]
    fn collect_driver_slots_collapses_shared_order_positions() {
        let slots = collect_driver_slots(&[
            ordered_verse("bible.rahlfs_lxx", 1, &["PSA", "144", "13"], 1, 100),
            ordered_verse("bible.rahlfs_lxx", 2, &["PSA", "144", "13", "a"], 1, 100),
            ordered_verse("bible.rahlfs_lxx", 3, &["PSA", "144", "14"], 1, 101),
        ]);

        assert_eq!(
            slots,
            vec![
                OrderSlot {
                    corpus_rank: 1,
                    order_in_tradition: 100,
                },
                OrderSlot {
                    corpus_rank: 1,
                    order_in_tradition: 101,
                },
            ]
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
        spanning_parallel.text_unit_slugs =
            vec!["org.psa.51.1".into(), "org.psa.51.2".into()];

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

    #[test]
    fn build_search_display_ref_prefers_driver_reference() {
        let display_ref = build_search_display_ref(
            &["bible.jps".into(), "bible.net".into()],
            &[OrderedVerse {
                textual_edition_slug: "bible.jps".into(),
                order_tradition_slug: "bhs".into(),
                verse_id: 1,
                verse_reference: vec!["Genesis".into(), "1".into(), "1".into()],
                text_unit_slugs: vec!["gen.1.1".into()],
                corpus: "ot".into(),
                corpus_rank: 1,
                order_in_tradition: 1,
            }],
            &[OrderedVerse {
                textual_edition_slug: "bible.net".into(),
                order_tradition_slug: "default".into(),
                verse_id: 1,
                verse_reference: vec!["Gen".into(), "1".into(), "1".into()],
                text_unit_slugs: vec!["gen.1.1".into()],
                corpus: "ot".into(),
                corpus_rank: 1,
                order_in_tradition: 1,
            }],
            &[],
            &[" ".into(), ":".into(), "-".into()],
        );

        assert_eq!(
            display_ref,
            vec!["Genesis", "1", "1"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn build_search_display_ref_uses_reference_fallback_before_scope_lookup() {
        let display_ref = build_search_display_ref(
            &["bible.net".into()],
            &[],
            &[OrderedVerse {
                textual_edition_slug: "bible.net".into(),
                order_tradition_slug: "default".into(),
                verse_id: 1,
                verse_reference: vec!["Gen".into(), "1".into(), "1".into()],
                text_unit_slugs: vec!["gen.1.1".into()],
                corpus: "ot".into(),
                corpus_rank: 1,
                order_in_tradition: 1,
            }],
            &[OrderedVerse {
                textual_edition_slug: "bible.sblgnt".into(),
                order_tradition_slug: "default".into(),
                verse_id: 1,
                verse_reference: vec!["Matt".into(), "1".into(), "1".into()],
                text_unit_slugs: vec!["mat.1.1".into()],
                corpus: "nt".into(),
                corpus_rank: 2,
                order_in_tradition: 1,
            }],
            &[" ".into(), ":".into(), "-".into()],
        );

        assert_eq!(
            display_ref,
            vec!["Gen", "1", "1"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn build_search_display_ref_uses_scope_lookup_when_other_sources_are_empty() {
        let display_ref = build_search_display_ref(
            &["bible.net".into(), "bible.sblgnt".into()],
            &[],
            &[],
            &[OrderedVerse {
                textual_edition_slug: "bible.sblgnt".into(),
                order_tradition_slug: "default".into(),
                verse_id: 1,
                verse_reference: vec!["Matt".into(), "1".into(), "1".into()],
                text_unit_slugs: vec!["mat.1.1".into()],
                corpus: "nt".into(),
                corpus_rank: 2,
                order_in_tradition: 1,
            }],
            &[" ".into(), ":".into(), "-".into()],
        );

        assert_eq!(
            display_ref,
            vec!["Matt", "1", "1"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn build_search_display_ref_returns_empty_when_unresolved() {
        let display_ref = build_search_display_ref(
            &["bible.net".into()],
            &[],
            &[],
            &[],
            &[" ".into(), ":".into(), "-".into()],
        );

        assert!(display_ref.is_empty());
    }

    #[test]
    fn build_books_from_chapter_rows_maps_af_alias_tokens() {
        let books = build_books_from_chapter_rows(vec![
            BookChapterRow {
                book_token: "Barnabas".into(),
                chapter_label: "1".into(),
                min_verse_id: 1,
            },
            BookChapterRow {
                book_token: "Ign.Eph".into(),
                chapter_label: "1".into(),
                min_verse_id: 2,
            },
        ]);

        assert_eq!(books.len(), 2);
        assert_eq!(books[0].name, "Ignatius to Ephesians");
        assert_eq!(books[1].name, "Epistle of Barnabas");
    }
}
