use std::collections::HashMap;
use tokio::sync::RwLock;

use crate::db::client::DbClient;
use crate::db::models::TextUnitRow;
use crate::error::AppError;
use crate::models::domain::{Book, NavigationInfo};
use crate::models::reference::{format_nav_reference, get_book_info, ParsedReference, ReferenceGranularity};
use crate::validation::escape_sql_string;

pub struct TextService {
    db: DbClient,
    global_books_cache: RwLock<Option<Vec<Book>>>,
    edition_books_cache: RwLock<HashMap<String, Vec<Book>>>,
}

impl TextService {
    pub fn new(db: DbClient) -> Self {
        Self {
            db,
            global_books_cache: RwLock::new(None),
            edition_books_cache: RwLock::new(HashMap::new()),
        }
    }

    /// Get all books and their maximum chapter counts for a specific edition
    pub async fn get_books_for_edition(&self, edition: &str) -> Result<Vec<Book>, AppError> {
        // Check cache first
        {
            let cache = self.edition_books_cache.read().await;
            if let Some(books) = cache.get(edition) {
                return Ok(books.clone());
            }
        }

        let sql = format!(
            r#"
            SELECT
                ref_path[1] AS book_id,
                max(ref_path[2]) AS max_chapter
            FROM text_units
            WHERE edition_slug = '{}'
              AND segment_type = 'content'
            GROUP BY book_id
            ORDER BY book_id
            "#,
            escape_sql_string(edition)
        );

        #[derive(clickhouse::Row, serde::Deserialize)]
        struct BookRow {
            book_id: u32,
            max_chapter: u32,
        }

        let rows: Vec<BookRow> = self.db.query_fetch_all(&sql).await?;

        let mut books = Vec::new();
        for row in rows {
            if let Some(info) = get_book_info(row.book_id) {
                books.push(Book {
                    id: row.book_id,
                    name: info.display_name.clone(),
                    abbreviation: info.abbrev.clone(),
                    chapters: row.max_chapter,
                });
            }
        }

        // Populate cache
        {
            let mut cache = self.edition_books_cache.write().await;
            cache.insert(edition.to_string(), books.clone());
        }

        Ok(books)
    }

    /// Get union of books for multiple editions
    pub async fn get_books_for_editions(&self, editions: &[String]) -> Result<Vec<Book>, AppError> {
        if editions.is_empty() {
            return self.get_all_books_with_max_chapters().await;
        }

        if editions.len() == 1 {
            return self.get_books_for_edition(&editions[0]).await;
        }

        // For multiple editions, we merge the individual cached results.
        // This is efficient and avoids caching every combination.
        let mut all_books: HashMap<u32, Book> = HashMap::new();
        for edition in editions {
            let books = self.get_books_for_edition(edition).await?;
            for book in books {
                all_books
                    .entry(book.id)
                    .and_modify(|b| b.chapters = b.chapters.max(book.chapters))
                    .or_insert(book);
            }
        }

        let mut result: Vec<Book> = all_books.into_values().collect();
        result.sort_by_key(|b| b.id);
        Ok(result)
    }

    /// Get all books across all editions with their global maximum chapter counts
    pub async fn get_all_books_with_max_chapters(&self) -> Result<Vec<Book>, AppError> {
        // Check cache first
        {
            let cache = self.global_books_cache.read().await;
            if let Some(ref books) = *cache {
                return Ok(books.clone());
            }
        }

        let sql = r#"
            SELECT
                ref_path[1] AS book_id,
                max(ref_path[2]) AS max_chapter
            FROM text_units
            WHERE segment_type = 'content'
            GROUP BY book_id
            ORDER BY book_id
        "#;

        #[derive(clickhouse::Row, serde::Deserialize)]
        struct BookRow {
            book_id: u32,
            max_chapter: u32,
        }

        let rows: Vec<BookRow> = self.db.query_fetch_all(sql).await?;

        let mut books = Vec::new();
        for row in rows {
            if let Some(info) = get_book_info(row.book_id) {
                books.push(Book {
                    id: row.book_id,
                    name: info.display_name.clone(),
                    abbreviation: info.abbrev.clone(),
                    chapters: row.max_chapter,
                });
            }
        }

        // Populate cache
        {
            let mut cache = self.global_books_cache.write().await;
            *cache = Some(books.clone());
        }

        Ok(books)
    }

    /// Fetch text using skeleton/driver pattern for parallel alignment
    /// Finds the first edition (in user's requested order) that has content for the range,
    /// uses it as the driver for ordering, and returns content from all editions
    pub async fn get_text(
        &self,
        editions: &[String],
        reference: &ParsedReference,
    ) -> Result<Vec<TextUnitRow>, AppError> {
        if editions.is_empty() {
            return Err(AppError::BadRequest("No editions specified".into()));
        }

        // Generate ref_path condition for CTE contexts.
        // CTEs use unqualified "ref_path" since they query text_units directly.
        let ref_condition = reference.to_ref_path_condition("ref_path");

        // Build edition list for SQL IN clause
        let edition_list = editions
            .iter()
            .map(|e| format!("'{}'", escape_sql_string(e)))
            .collect::<Vec<_>>()
            .join(", ");

        // Build edition array for priority lookup
        let edition_array = format!(
            "[{}]",
            editions
                .iter()
                .map(|e| format!("'{}'", escape_sql_string(e)))
                .collect::<Vec<_>>()
                .join(", ")
        );

        let sql = format!(
            r#"
-- Step 1: Find the "driver" edition - the first edition (in user's requested order)
-- that has content for this reference range. This edition determines sort order.
WITH driver_edition AS (
    SELECT edition_slug
    FROM text_units
    WHERE edition_slug IN ({edition_list})
      AND {ref_condition}
    GROUP BY edition_slug
    ORDER BY indexOf({edition_array}, edition_slug)
    LIMIT 1
),
-- Step 2: Build a "skeleton" of master_ref_start values from the driver edition.
-- master_ref_start is shared across editions for parallel alignment (e.g., same verse
-- in different translations). We use MIN(local_sequence) to establish sort order.
base_skeleton AS (
    SELECT master_ref_start, MIN(local_sequence) AS sort_order
    FROM text_units
    JOIN driver_edition ON text_units.edition_slug = driver_edition.edition_slug
    WHERE {ref_condition}
    GROUP BY master_ref_start
)
-- Step 3: Join all requested editions against the skeleton to get aligned parallel text.
-- The join on master_ref_start handles cross-edition alignment correctly, including
-- versification differences (e.g., Hebrew EXO 7:26 = English EXO 8:1).
-- master_ref_start includes the book ID, so cross-book collisions cannot occur.
SELECT
    CAST(t.edition_slug AS String) AS edition_slug,
    arrayStringConcat(t.ref_display_label, ' ') AS ref_display_label,
    t.master_ref_start,
    t.content_html,
    t.content_json,
    CAST(t.segment_type AS String) AS segment_type,
    t.local_sequence,
    b.sort_order,
    [] AS ref_path
FROM text_units t
JOIN base_skeleton b ON t.master_ref_start = b.master_ref_start
WHERE t.edition_slug IN ({edition_list})
ORDER BY b.sort_order, t.edition_slug
            "#,
            ref_condition = ref_condition,
            edition_list = edition_list,
            edition_array = edition_array
        );

        tracing::debug!("Text query: {}", sql);

        let rows: Vec<TextUnitRow> = self.db.query_fetch_all(&sql).await?;
        Ok(rows)
    }

    /// Fetch text for specific master_ref_start values (used by search results)
    /// Uses master_ref_start for parallel alignment across editions with different versification.
    ///
    /// VERSIFICATION NOTE: Each ref_path must be paired with its source_edition because the same
    /// ref_path can map to different master_ref_start values in different editions. For example:
    /// - LXX ref_path=[26,21,17] → master_ref_start=[26,21,17,0]
    /// - English ref_path=[26,21,17] → master_ref_start=[26,21,22,0] (different content!)
    ///
    /// By using (ref_path, source_edition) pairs, we ensure we use the correct master_ref_start
    /// from the edition where the search match was found, then find parallel content in all
    /// requested display editions via that master_ref_start.
    pub async fn get_text_by_master_refs(
        &self,
        display_editions: &[String],
        ref_paths_with_source: &[(Vec<u32>, String)],
    ) -> Result<Vec<TextUnitRow>, AppError> {
        if display_editions.is_empty() || ref_paths_with_source.is_empty() {
            return Ok(vec![]);
        }

        let edition_list = display_editions
            .iter()
            .map(|e| format!("'{}'", escape_sql_string(e)))
            .collect::<Vec<_>>()
            .join(", ");

        // Convert (ref_path, source_edition) pairs to SQL tuple literals.
        // This ensures we look up master_ref_start using the correct edition's versification.
        let ref_path_edition_tuples = ref_paths_with_source
            .iter()
            .map(|(rp, edition)| {
                format!(
                    "([{}], '{}')",
                    rp.iter()
                        .map(|n| n.to_string())
                        .collect::<Vec<_>>()
                        .join(", "),
                    escape_sql_string(edition)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");

        let sql = format!(
            r#"
-- Step 1: Map each (ref_path, source_edition) pair to its master_ref_start value.
-- CRITICAL: We must filter by source_edition because different editions have different
-- versification schemes. The same ref_path (e.g., [26,21,17]) can represent:
-- - LXX EZK 21:17 (master_ref_start=[26,21,17,0])
-- - English EZK 21:17 (master_ref_start=[26,21,22,0]) - different verse content!
-- By using the source_edition from the search result, we get the correct alignment.
WITH ref_mapping AS (
    SELECT DISTINCT ref_path, master_ref_start
    FROM text_units
    WHERE (ref_path, edition_slug) IN ({ref_path_edition_tuples})
)
-- Step 2: Join all requested display editions against the mapping to get parallel text.
-- The join on master_ref_start correctly aligns verses across editions:
-- e.g., LXX EZK 21:17 and BSB EZK 21:12 both have master_ref_start=[26,21,17,0]
SELECT
    CAST(t.edition_slug AS String) AS edition_slug,
    arrayStringConcat(t.ref_display_label, ' ') AS ref_display_label,
    t.master_ref_start,
    t.content_html,
    t.content_json,
    CAST(t.segment_type AS String) AS segment_type,
    t.local_sequence,
    toUInt64(0) AS sort_order,
    r.ref_path
FROM text_units t
JOIN ref_mapping r ON t.master_ref_start = r.master_ref_start
WHERE t.edition_slug IN ({edition_list})
  AND t.segment_type != 'heading'
ORDER BY r.ref_path, t.edition_slug
            "#,
            edition_list = edition_list,
            ref_path_edition_tuples = ref_path_edition_tuples
        );

        let rows: Vec<TextUnitRow> = self.db.query_fetch_all(&sql).await?;
        Ok(rows)
    }

    /// Get min and max chapter for a book in this edition (min could be 0 for prologues)
    pub async fn get_chapter_bounds(
        &self,
        edition: &str,
        book_id: u32,
    ) -> Result<(u32, u32), AppError> {
        // Find chapter range for a book. ref_path[1] is book_id, ref_path[2] is chapter.
        // Min chapter may be 0 for prologues (e.g., Sirach prologue).
        let sql = format!(
            r#"
            SELECT
                min(ref_path[2]) AS min_chapter,
                max(ref_path[2]) AS max_chapter
            FROM text_units
            WHERE edition_slug = '{}'
              AND ref_path[1] = {}
              AND segment_type = 'content'
            "#,
            escape_sql_string(edition),
            book_id
        );

        #[derive(clickhouse::Row, serde::Deserialize)]
        struct BoundsRow {
            min_chapter: u32,
            max_chapter: u32,
        }

        let row: Option<BoundsRow> = self.db.query_fetch_one(&sql).await.ok();
        match row {
            Some(r) => Ok((r.min_chapter, r.max_chapter)),
            None => Err(AppError::NotFound("No content found for book".into())),
        }
    }

    /// Get min and max verse for a chapter in this edition
    pub async fn get_verse_bounds(
        &self,
        edition: &str,
        book_id: u32,
        chapter: u32,
    ) -> Result<(u32, u32), AppError> {
        let sql = format!(
            r#"
            SELECT
                min(ref_path[3]) AS min_verse,
                max(ref_path[3]) AS max_verse
            FROM text_units
            WHERE edition_slug = '{}'
              AND ref_path[1] = {}
              AND ref_path[2] = {}
              AND segment_type = 'content'
            "#,
            escape_sql_string(edition),
            book_id,
            chapter
        );

        #[derive(clickhouse::Row, serde::Deserialize)]
        struct BoundsRow {
            min_verse: u32,
            max_verse: u32,
        }

        let row: Option<BoundsRow> = self.db.query_fetch_one(&sql).await.ok();
        match row {
            Some(r) => Ok((r.min_verse, r.max_verse)),
            None => Err(AppError::NotFound("No content found for chapter".into())),
        }
    }

    /// Calculate navigation (prev/next) for a reference
    pub async fn calculate_navigation(
        &self,
        reference: &ParsedReference,
        driver_edition: &str,
    ) -> Result<NavigationInfo, AppError> {
        let granularity = reference.granularity();
        let book_id = reference.book_id;

        match granularity {
            ReferenceGranularity::Chapter => {
                self.chapter_navigation(driver_edition, book_id, reference.start_chapter)
                    .await
            }
            ReferenceGranularity::SingleVerse => {
                self.verse_navigation(
                    driver_edition,
                    book_id,
                    reference.start_chapter,
                    reference.start_verse.unwrap(),
                )
                .await
            }
            ReferenceGranularity::VerseRange { count } => {
                self.range_navigation(
                    driver_edition,
                    book_id,
                    reference.start_chapter,
                    reference.start_verse.unwrap(),
                    reference.end_chapter,
                    reference.end_verse.unwrap(),
                    count,
                )
                .await
            }
        }
    }

    async fn chapter_navigation(
        &self,
        edition: &str,
        book_id: u32,
        chapter: u32,
    ) -> Result<NavigationInfo, AppError> {
        let (min_ch, max_ch) = self.get_chapter_bounds(edition, book_id).await?;

        let prev = if chapter > min_ch {
            Some(format_nav_reference(
                book_id,
                chapter - 1,
                None,
                chapter - 1,
                None,
            ))
        } else {
            None
        };

        let next = if chapter < max_ch {
            Some(format_nav_reference(
                book_id,
                chapter + 1,
                None,
                chapter + 1,
                None,
            ))
        } else {
            None
        };

        Ok(NavigationInfo { prev, next })
    }

    async fn verse_navigation(
        &self,
        edition: &str,
        book_id: u32,
        chapter: u32,
        verse: u32,
    ) -> Result<NavigationInfo, AppError> {
        let (min_ch, max_ch) = self.get_chapter_bounds(edition, book_id).await?;
        let (min_v, max_v) = self.get_verse_bounds(edition, book_id, chapter).await?;

        // Previous verse
        let prev = if verse > min_v {
            Some(format_nav_reference(
                book_id,
                chapter,
                Some(verse - 1),
                chapter,
                Some(verse - 1),
            ))
        } else if chapter > min_ch {
            // Go to last verse of previous chapter
            let (_, prev_max_v) = self
                .get_verse_bounds(edition, book_id, chapter - 1)
                .await?;
            Some(format_nav_reference(
                book_id,
                chapter - 1,
                Some(prev_max_v),
                chapter - 1,
                Some(prev_max_v),
            ))
        } else {
            None
        };

        // Next verse
        let next = if verse < max_v {
            Some(format_nav_reference(
                book_id,
                chapter,
                Some(verse + 1),
                chapter,
                Some(verse + 1),
            ))
        } else if chapter < max_ch {
            // Go to first verse of next chapter
            let (next_min_v, _) = self
                .get_verse_bounds(edition, book_id, chapter + 1)
                .await?;
            Some(format_nav_reference(
                book_id,
                chapter + 1,
                Some(next_min_v),
                chapter + 1,
                Some(next_min_v),
            ))
        } else {
            None
        };

        Ok(NavigationInfo { prev, next })
    }

    async fn range_navigation(
        &self,
        edition: &str,
        book_id: u32,
        start_ch: u32,
        start_v: u32,
        end_ch: u32,
        end_v: u32,
        mut window_size: u32,
    ) -> Result<NavigationInfo, AppError> {
        let (min_ch, max_ch) = self.get_chapter_bounds(edition, book_id).await?;

        // For cross-chapter ranges, calculate actual window size
        if window_size == 0 {
            window_size = self
                .count_verses_in_range(edition, book_id, start_ch, start_v, end_ch, end_v)
                .await?;
        }

        // Calculate previous window
        let prev = self
            .slide_window_backward(edition, book_id, start_ch, start_v, window_size, min_ch)
            .await?;

        // Calculate next window
        let next = self
            .slide_window_forward(edition, book_id, end_ch, end_v, window_size, max_ch)
            .await?;

        Ok(NavigationInfo { prev, next })
    }

    async fn count_verses_in_range(
        &self,
        edition: &str,
        book_id: u32,
        start_ch: u32,
        start_v: u32,
        end_ch: u32,
        end_v: u32,
    ) -> Result<u32, AppError> {
        let sql = format!(
            r#"
            SELECT count(DISTINCT ref_path) AS cnt
            FROM text_units
            WHERE edition_slug = '{}'
              AND ref_path >= [{}, {}, {}]
              AND ref_path <= [{}, {}, {}]
              AND segment_type = 'content'
            "#,
            escape_sql_string(edition),
            book_id,
            start_ch,
            start_v,
            book_id,
            end_ch,
            end_v
        );

        #[derive(clickhouse::Row, serde::Deserialize)]
        struct CountRow {
            cnt: u64,
        }

        let row: CountRow = self.db.query_fetch_one(&sql).await?;
        Ok(row.cnt as u32)
    }

    async fn slide_window_backward(
        &self,
        edition: &str,
        book_id: u32,
        start_ch: u32,
        start_v: u32,
        window_size: u32,
        min_ch: u32,
    ) -> Result<Option<String>, AppError> {
        let (min_v, _) = self.get_verse_bounds(edition, book_id, start_ch).await?;

        // If we're at the very start of the book, no previous
        if start_ch == min_ch && start_v == min_v {
            return Ok(None);
        }

        // Find the end position of previous window (one verse before current start)
        let (prev_end_ch, prev_end_v) = if start_v > min_v {
            (start_ch, start_v - 1)
        } else if start_ch > min_ch {
            let (_, prev_max_v) = self
                .get_verse_bounds(edition, book_id, start_ch - 1)
                .await?;
            (start_ch - 1, prev_max_v)
        } else {
            return Ok(None);
        };

        // Now find window_size verses backward from prev_end
        let (prev_start_ch, prev_start_v) = self
            .find_verse_offset_backward(
                edition,
                book_id,
                prev_end_ch,
                prev_end_v,
                window_size - 1,
                min_ch,
            )
            .await?;

        Ok(Some(format_nav_reference(
            book_id,
            prev_start_ch,
            Some(prev_start_v),
            prev_end_ch,
            Some(prev_end_v),
        )))
    }

    async fn slide_window_forward(
        &self,
        edition: &str,
        book_id: u32,
        end_ch: u32,
        end_v: u32,
        window_size: u32,
        max_ch: u32,
    ) -> Result<Option<String>, AppError> {
        let (_, max_v) = self.get_verse_bounds(edition, book_id, end_ch).await?;

        // If we're at the very end of the book, no next
        if end_ch == max_ch && end_v == max_v {
            return Ok(None);
        }

        // Find the start position of next window (one verse after current end)
        let (next_start_ch, next_start_v) = if end_v < max_v {
            (end_ch, end_v + 1)
        } else if end_ch < max_ch {
            let (next_min_v, _) = self
                .get_verse_bounds(edition, book_id, end_ch + 1)
                .await?;
            (end_ch + 1, next_min_v)
        } else {
            return Ok(None);
        };

        // Now find window_size verses forward from next_start
        let result = self
            .find_verse_offset_forward(
                edition,
                book_id,
                next_start_ch,
                next_start_v,
                window_size - 1,
                max_ch,
            )
            .await;

        match result {
            Ok((next_end_ch, next_end_v)) => Ok(Some(format_nav_reference(
                book_id,
                next_start_ch,
                Some(next_start_v),
                next_end_ch,
                Some(next_end_v),
            ))),
            Err(_) => Ok(None), // Can't fit full window, return None
        }
    }

    async fn find_verse_offset_forward(
        &self,
        edition: &str,
        book_id: u32,
        start_ch: u32,
        start_v: u32,
        offset: u32,
        max_ch: u32,
    ) -> Result<(u32, u32), AppError> {
        let mut ch = start_ch;
        let mut v = start_v;
        let mut remaining = offset;

        while remaining > 0 {
            let (_, max_v) = self.get_verse_bounds(edition, book_id, ch).await?;
            let available = max_v - v;

            if available >= remaining {
                v += remaining;
                remaining = 0;
            } else {
                remaining -= available;
                ch += 1;
                if ch > max_ch {
                    return Err(AppError::NotFound("Exceeded book bounds".into()));
                }
                let (min_v, _) = self.get_verse_bounds(edition, book_id, ch).await?;
                v = min_v;
                remaining -= 1; // Account for moving to next chapter's first verse
            }
        }

        Ok((ch, v))
    }

    async fn find_verse_offset_backward(
        &self,
        edition: &str,
        book_id: u32,
        start_ch: u32,
        start_v: u32,
        offset: u32,
        min_ch: u32,
    ) -> Result<(u32, u32), AppError> {
        let mut ch = start_ch;
        let mut v = start_v;
        let mut remaining = offset;

        while remaining > 0 {
            let (min_v, _) = self.get_verse_bounds(edition, book_id, ch).await?;
            let available = v - min_v;

            if available >= remaining {
                v -= remaining;
                remaining = 0;
            } else {
                remaining -= available;
                if ch <= min_ch {
                    // Clamp to start of book
                    return Ok((min_ch, min_v));
                }
                ch -= 1;
                let (_, max_v) = self.get_verse_bounds(edition, book_id, ch).await?;
                v = max_v;
                remaining -= 1; // Account for moving to prev chapter's last verse
            }
        }

        Ok((ch, v))
    }
}
