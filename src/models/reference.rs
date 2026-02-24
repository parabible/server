use once_cell::sync::Lazy;
use regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;

use crate::error::AppError;

/// The granularity level of a reference request
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceGranularity {
    /// Chapter only: "MAT 5"
    Chapter,
    /// Single verse: "MAT 5:3"
    SingleVerse,
    /// Verse range: "MAT 5:1-10" (includes count for sliding window)
    VerseRange { count: u32 },
}

// =============================================================================
// Corpus and Range Filter Types
// =============================================================================

/// Standard corpus definitions with book ID ranges
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corpus {
    OldTestament,      // IDs 1-39
    NewTestament,      // IDs 40-66
    Apocrypha,         // IDs 67-107
    ApostolicFathers,  // IDs 1001-1015
    Bible,             // OT + NT (1-66)
}

impl Corpus {
    /// Get the book ID bounds for this corpus as (start_inclusive, end_exclusive) pairs
    pub fn book_bounds(&self) -> Vec<(u32, u32)> {
        match self {
            Corpus::OldTestament => vec![(1, 40)],
            Corpus::NewTestament => vec![(40, 67)],
            Corpus::Apocrypha => vec![(67, 108)],
            Corpus::ApostolicFathers => vec![(1001, 1016)],
            Corpus::Bible => vec![(1, 67)],
        }
    }

    /// Parse corpus from string (case-insensitive)
    pub fn from_str(s: &str) -> Option<Corpus> {
        match s.to_lowercase().as_str() {
            "ot" | "oldtestament" | "old_testament" => Some(Corpus::OldTestament),
            "nt" | "newtestament" | "new_testament" => Some(Corpus::NewTestament),
            "dc" | "apoc" | "apocrypha" | "deuterocanonical" => Some(Corpus::Apocrypha),
            "af" | "apostolicfathers" | "apostolic_fathers" => Some(Corpus::ApostolicFathers),
            "bible" => Some(Corpus::Bible),
            _ => None,
        }
    }

    /// Human-readable label for this corpus
    pub fn label(&self) -> &'static str {
        match self {
            Corpus::OldTestament => "Old Testament",
            Corpus::NewTestament => "New Testament",
            Corpus::Apocrypha => "Apocrypha",
            Corpus::ApostolicFathers => "Apostolic Fathers",
            Corpus::Bible => "Bible",
        }
    }
}

/// A single contiguous range defined by ref_path bounds
#[derive(Debug, Clone)]
pub struct RefPathBound {
    /// Inclusive start bound: [book_id] or [book_id, chapter] or [book_id, chapter, verse]
    pub start: Vec<u32>,
    /// Exclusive end bound
    pub end: Vec<u32>,
    /// Human-readable label for this bound
    pub label: String,
}

impl RefPathBound {
    /// Generate SQL condition for this single bound
    pub fn to_sql_condition(&self, column: &str) -> String {
        let start = format_ref_path_array(&self.start);
        let end = format_ref_path_array(&self.end);
        format!("{} >= {} AND {} < {}", column, start, column, end)
    }
}

/// Format a Vec<u32> as a ClickHouse array literal
fn format_ref_path_array(path: &[u32]) -> String {
    format!(
        "[{}]",
        path.iter()
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// A complete range filter that may contain multiple disjoint ranges
#[derive(Debug, Clone)]
pub struct RangeFilter {
    /// List of individual bounds (combined with OR in SQL)
    pub bounds: Vec<RefPathBound>,
}

impl RangeFilter {
    /// Generate SQL WHERE clause for this range filter
    pub fn to_sql_condition(&self, column: &str) -> String {
        if self.bounds.is_empty() {
            return "1=1".to_string();
        }

        if self.bounds.len() == 1 {
            return self.bounds[0].to_sql_condition(column);
        }

        // Multiple bounds: combine with OR
        let conditions: Vec<String> = self
            .bounds
            .iter()
            .map(|b| format!("({})", b.to_sql_condition(column)))
            .collect();

        format!("({})", conditions.join(" OR "))
    }
}

/// Intermediate representation of a parsed range specification
#[derive(Debug, Clone)]
pub enum RangeSpec {
    /// Corpus abbreviation: ot, nt, apoc, af, bible
    Corpus(Corpus),
    /// Single book: "Matt" or "Genesis"
    Book { book_id: u32, book_name: String },
    /// Book range: "Matt-Rev" or "Gen-Mal"
    BookRange {
        start_book_id: u32,
        end_book_id: u32,
        label: String,
    },
    /// Chapter range within a book: "Matt 5-7"
    ChapterRange {
        book_id: u32,
        book_name: String,
        start_chapter: u32,
        end_chapter: u32,
    },
    /// Verse-level reference (existing ParsedReference functionality)
    Reference(ParsedReference),
}

impl RangeSpec {
    /// Convert this range specification to RefPathBound(s)
    pub fn to_bounds(&self) -> Vec<RefPathBound> {
        match self {
            RangeSpec::Corpus(corpus) => corpus
                .book_bounds()
                .into_iter()
                .map(|(start, end)| RefPathBound {
                    start: vec![start],
                    end: vec![end],
                    label: corpus.label().to_string(),
                })
                .collect(),

            RangeSpec::Book { book_id, book_name } => {
                vec![RefPathBound {
                    start: vec![*book_id],
                    end: vec![book_id + 1],
                    label: book_name.clone(),
                }]
            }

            RangeSpec::BookRange {
                start_book_id,
                end_book_id,
                label,
            } => {
                vec![RefPathBound {
                    start: vec![*start_book_id],
                    end: vec![end_book_id + 1],
                    label: label.clone(),
                }]
            }

            RangeSpec::ChapterRange {
                book_id,
                book_name,
                start_chapter,
                end_chapter,
            } => {
                vec![RefPathBound {
                    start: vec![*book_id, *start_chapter],
                    end: vec![*book_id, end_chapter + 1],
                    label: format!("{} {}-{}", book_name, start_chapter, end_chapter),
                }]
            }

            RangeSpec::Reference(parsed) => {
                vec![RefPathBound {
                    start: parsed.start_ref_path_vec(),
                    end: parsed.end_ref_path_vec(),
                    label: format!("{} to {}", parsed.format_start(), parsed.format_end()),
                }]
            }
        }
    }
}

/// Parsed reference with book ID and chapter/verse bounds
#[derive(Debug, Clone)]
pub struct ParsedReference {
    pub book_id: u32,
    pub book_name: String,
    pub start_chapter: u32,
    pub start_verse: Option<u32>,
    pub end_chapter: u32,
    pub end_verse: Option<u32>,
}

impl ParsedReference {
    /// Generate SQL WHERE clause for ref_path array comparison
    pub fn to_ref_path_condition(&self, column: &str) -> String {
        let start = self.start_ref_path();
        let end = self.end_ref_path();
        format!("{} >= {} AND {} < {}", column, start, column, end)
    }

    fn start_ref_path(&self) -> String {
        match self.start_verse {
            Some(v) => format!("[{}, {}, {}]", self.book_id, self.start_chapter, v),
            None => format!("[{}, {}]", self.book_id, self.start_chapter),
        }
    }

    fn end_ref_path(&self) -> String {
        match self.end_verse {
            Some(v) => format!("[{}, {}, {}]", self.book_id, self.end_chapter, v + 1),
            None => format!("[{}, {}]", self.book_id, self.end_chapter + 1),
        }
    }

    /// Format as display string
    pub fn format_start(&self) -> String {
        match self.start_verse {
            Some(v) => format!("{} {}:{}", self.book_name, self.start_chapter, v),
            None => format!("{} {}", self.book_name, self.start_chapter),
        }
    }

    pub fn format_end(&self) -> String {
        match self.end_verse {
            Some(v) => format!("{} {}:{}", self.book_name, self.end_chapter, v),
            None => format!("{} {}", self.book_name, self.end_chapter),
        }
    }

    /// Determine the granularity of this reference
    pub fn granularity(&self) -> ReferenceGranularity {
        match (self.start_verse, self.end_verse) {
            // No verses specified = chapter level
            (None, None) => ReferenceGranularity::Chapter,
            // Same verse = single verse
            (Some(sv), Some(ev))
                if sv == ev && self.start_chapter == self.end_chapter =>
            {
                ReferenceGranularity::SingleVerse
            }
            // Verse range (same chapter)
            (Some(sv), Some(ev)) if self.start_chapter == self.end_chapter => {
                ReferenceGranularity::VerseRange {
                    count: ev - sv + 1,
                }
            }
            // Cross-chapter range - count will need DB lookup, use 0 as marker
            (Some(_), Some(_)) => ReferenceGranularity::VerseRange { count: 0 },
            // Fallback
            _ => ReferenceGranularity::Chapter,
        }
    }

    /// Get the book abbreviation for this reference
    pub fn book_abbrev(&self) -> &'static str {
        BOOK_ID_TO_ABBREV
            .get(&self.book_id)
            .copied()
            .unwrap_or("???")
    }

    /// Get start ref_path as Vec<u32> for RefPathBound
    pub fn start_ref_path_vec(&self) -> Vec<u32> {
        match self.start_verse {
            Some(v) => vec![self.book_id, self.start_chapter, v],
            None => vec![self.book_id, self.start_chapter],
        }
    }

    /// Get end ref_path as Vec<u32> (exclusive) for RefPathBound
    pub fn end_ref_path_vec(&self) -> Vec<u32> {
        match self.end_verse {
            Some(v) => vec![self.book_id, self.end_chapter, v + 1],
            None => vec![self.book_id, self.end_chapter + 1],
        }
    }
}

/// Book data structures for JSON deserialization
#[derive(Debug, Deserialize)]
pub struct BookEntry {
    pub id: u32,
    pub display_name: String,
    pub abbrev: String,
    pub aliases: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct BookData {
    books: Vec<BookEntry>,
}

/// Load embedded book data from JSON
static BOOK_DATA: Lazy<BookData> = Lazy::new(|| {
    serde_json::from_str(include_str!("../data/books.json"))
        .expect("Failed to parse embedded books.json")
});

/// Get all book entries
pub fn get_all_book_entries() -> &'static [BookEntry] {
    &BOOK_DATA.books
}

/// Get book info by ID
pub fn get_book_info(id: u32) -> Option<&'static BookEntry> {
    BOOK_DATA.books.iter().find(|b| b.id == id)
}

/// Book name to ID mapping (built from embedded JSON)
static BOOK_MAP: Lazy<HashMap<String, (u32, &'static str)>> = Lazy::new(|| {
    let mut m = HashMap::new();
    for book in &BOOK_DATA.books {
        // Leak the display_name to get &'static str (lives for program lifetime)
        let display: &'static str = Box::leak(book.display_name.clone().into_boxed_str());
        for alias in &book.aliases {
            m.insert(alias.clone(), (book.id, display));
        }
    }
    m
});

/// Book ID to abbreviation mapping (built from embedded JSON)
static BOOK_ID_TO_ABBREV: Lazy<HashMap<u32, &'static str>> = Lazy::new(|| {
    let mut m = HashMap::new();
    for book in &BOOK_DATA.books {
        let abbrev: &'static str = Box::leak(book.abbrev.clone().into_boxed_str());
        m.insert(book.id, abbrev);
    }
    m
});

/// Format a reference string for navigation (e.g., "MAT 5" or "MAT 5:1-10")
pub fn format_nav_reference(book_id: u32, start_ch: u32, start_v: Option<u32>, end_ch: u32, end_v: Option<u32>) -> String {
    let abbrev = BOOK_ID_TO_ABBREV
        .get(&book_id)
        .copied()
        .unwrap_or("???");

    match (start_v, end_v) {
        // Chapter only
        (None, None) => {
            if start_ch == end_ch {
                format!("{} {}", abbrev, start_ch)
            } else {
                format!("{} {}-{}", abbrev, start_ch, end_ch)
            }
        }
        // Single verse
        (Some(sv), Some(ev)) if start_ch == end_ch && sv == ev => {
            format!("{} {}:{}", abbrev, start_ch, sv)
        }
        // Verse range (same chapter)
        (Some(sv), Some(ev)) if start_ch == end_ch => {
            format!("{} {}:{}-{}", abbrev, start_ch, sv, ev)
        }
        // Cross-chapter verse range
        (Some(sv), Some(ev)) => {
            format!("{} {}:{}-{}:{}", abbrev, start_ch, sv, end_ch, ev)
        }
        // Fallback
        _ => format!("{} {}", abbrev, start_ch),
    }
}

/// Convert a ref_path [book_id, chapter, verse, ...] to a display reference
pub fn ref_path_to_display(ref_path: &[u32]) -> Vec<String> {
    if ref_path.is_empty() {
        return vec![];
    }

    let book_abbrev = BOOK_ID_TO_ABBREV
        .get(&ref_path[0])
        .map(|s| s.to_string())
        .unwrap_or_else(|| ref_path[0].to_string());

    let mut result = vec![book_abbrev];
    for &num in ref_path.iter().skip(1) {
        result.push(num.to_string());
    }
    result
}

/// Parse a reference string like "MAT 5" or "MAT 5:1-10" or "MAT 5:1-6:13"
pub fn parse_reference(input: &str) -> Result<ParsedReference, AppError> {
    static REF_REGEX: Lazy<Regex> = Lazy::new(|| {
        // Matches: BOOK CHAPTER[:VERSE[-[CHAPTER:]VERSE]]
        Regex::new(r"^([A-Za-z0-9]+)\s+(\d+)(?::(\d+)(?:-(?:(\d+):)?(\d+))?)?$").unwrap()
    });

    let input = input.trim();
    let caps = REF_REGEX
        .captures(input)
        .ok_or_else(|| AppError::InvalidReference(format!("Invalid format: {}", input)))?;

    let book_str = caps.get(1).unwrap().as_str().to_lowercase();
    let (book_id, book_name) = BOOK_MAP
        .get(&book_str)
        .ok_or_else(|| AppError::InvalidReference(format!("Unknown book: {}", book_str)))?;

    let start_chapter: u32 = caps.get(2).unwrap().as_str().parse().unwrap();
    let start_verse: Option<u32> = caps.get(3).map(|m| m.as_str().parse().unwrap());

    // If there's a second chapter number (e.g., "5:1-6:13"), use it
    let end_chapter: u32 = caps
        .get(4)
        .map(|m| m.as_str().parse().unwrap())
        .unwrap_or(start_chapter);

    // End verse comes from either the range end or equals start verse
    let end_verse: Option<u32> = caps
        .get(5)
        .map(|m| m.as_str().parse().unwrap())
        .or(start_verse);

    Ok(ParsedReference {
        book_id: *book_id,
        book_name: book_name.to_string(),
        start_chapter,
        start_verse,
        end_chapter,
        end_verse,
    })
}

// =============================================================================
// Range Filter Parsing
// =============================================================================

/// Parse a range filter string that may contain multiple comma-separated ranges
///
/// Examples:
/// - "ot" -> Old Testament
/// - "Matt-Rev" -> Book range
/// - "Matt 5-7" -> Chapter range
/// - "Matt 5:1-7:29" -> Verse range (existing)
/// - "ot,Matt 5-7,Luke 1" -> Composite
pub fn parse_range_filter(input: &str) -> Result<RangeFilter, AppError> {
    let parts: Vec<&str> = input
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();

    if parts.is_empty() {
        return Err(AppError::InvalidReference("Empty range filter".into()));
    }

    let mut bounds = Vec::new();
    for part in parts {
        let spec = parse_single_range(part)?;
        bounds.extend(spec.to_bounds());
    }

    Ok(RangeFilter { bounds })
}

/// Parse a single range specification
fn parse_single_range(input: &str) -> Result<RangeSpec, AppError> {
    let input = input.trim();

    // 1. Try corpus abbreviation first
    if let Some(corpus) = Corpus::from_str(input) {
        return Ok(RangeSpec::Corpus(corpus));
    }

    // 2. Try chapter range: "Matt 5-7" (book name, space, chapter-chapter)
    // Must check before book range to avoid "Matt 5-7" being parsed as books "Matt 5" to "7"
    if let Some(spec) = try_parse_chapter_range(input)? {
        return Ok(spec);
    }

    // 3. Try book range: "Matt-Rev" (no spaces around hyphen, or no digits after the hyphen)
    if let Some(spec) = try_parse_book_range(input)? {
        return Ok(spec);
    }

    // 4. Try single book: "Matt" or "Genesis"
    if let Some(spec) = try_parse_single_book(input)? {
        return Ok(spec);
    }

    // 5. Fall back to existing verse-level reference parser
    let parsed = parse_reference(input)?;
    Ok(RangeSpec::Reference(parsed))
}

/// Try to parse "Matt-Rev" style book range (book to book)
fn try_parse_book_range(input: &str) -> Result<Option<RangeSpec>, AppError> {
    // Pattern: BOOK-BOOK where neither part contains spaces or colons
    static BOOK_RANGE_REGEX: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^([A-Za-z0-9]+)\s*-\s*([A-Za-z0-9]+)$").unwrap());

    // If it contains a colon, it's likely a verse reference, not a book range
    if input.contains(':') {
        return Ok(None);
    }

    // If it has a space before any hyphen and digits, it's likely a chapter range like "Matt 5-7"
    // which is handled by try_parse_chapter_range
    if let Some(space_pos) = input.find(' ') {
        let after_space = &input[space_pos..];
        if after_space.chars().any(|c| c.is_ascii_digit()) {
            return Ok(None);
        }
    }

    if let Some(caps) = BOOK_RANGE_REGEX.captures(input) {
        let start_book = caps.get(1).unwrap().as_str().to_lowercase();
        let end_book = caps.get(2).unwrap().as_str().to_lowercase();

        let (start_id, start_name) = BOOK_MAP
            .get(&start_book)
            .ok_or_else(|| AppError::InvalidReference(format!("Unknown book: {}", start_book)))?;
        let (end_id, end_name) = BOOK_MAP
            .get(&end_book)
            .ok_or_else(|| AppError::InvalidReference(format!("Unknown book: {}", end_book)))?;

        if end_id < start_id {
            return Err(AppError::InvalidReference(format!(
                "Invalid book range: {} comes after {}",
                end_name, start_name
            )));
        }

        return Ok(Some(RangeSpec::BookRange {
            start_book_id: *start_id,
            end_book_id: *end_id,
            label: format!("{}-{}", start_name, end_name),
        }));
    }

    Ok(None)
}

/// Try to parse "Matt 5-7" style chapter range
fn try_parse_chapter_range(input: &str) -> Result<Option<RangeSpec>, AppError> {
    // Pattern: BOOK CHAPTER-CHAPTER (no colons)
    static CHAPTER_RANGE_REGEX: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^([A-Za-z0-9]+)\s+(\d+)\s*-\s*(\d+)$").unwrap());

    // If it contains a colon, it's a verse reference
    if input.contains(':') {
        return Ok(None);
    }

    if let Some(caps) = CHAPTER_RANGE_REGEX.captures(input) {
        let book_str = caps.get(1).unwrap().as_str().to_lowercase();
        let start_ch: u32 = caps.get(2).unwrap().as_str().parse().unwrap();
        let end_ch: u32 = caps.get(3).unwrap().as_str().parse().unwrap();

        let (book_id, book_name) = BOOK_MAP
            .get(&book_str)
            .ok_or_else(|| AppError::InvalidReference(format!("Unknown book: {}", book_str)))?;

        if end_ch < start_ch {
            return Err(AppError::InvalidReference(format!(
                "Invalid chapter range: {} {}-{}",
                book_name, start_ch, end_ch
            )));
        }

        return Ok(Some(RangeSpec::ChapterRange {
            book_id: *book_id,
            book_name: book_name.to_string(),
            start_chapter: start_ch,
            end_chapter: end_ch,
        }));
    }

    Ok(None)
}

/// Try to parse single book name like "Matt" or "Genesis"
fn try_parse_single_book(input: &str) -> Result<Option<RangeSpec>, AppError> {
    // Only matches if no spaces, colons, or hyphens (those indicate other formats)
    if input.contains(' ') || input.contains(':') || input.contains('-') {
        return Ok(None);
    }

    let book_str = input.to_lowercase();
    if let Some((book_id, book_name)) = BOOK_MAP.get(&book_str) {
        return Ok(Some(RangeSpec::Book {
            book_id: *book_id,
            book_name: book_name.to_string(),
        }));
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_chapter_only() {
        let r = parse_reference("MAT 5").unwrap();
        assert_eq!(r.book_id, 40);
        assert_eq!(r.book_name, "Matthew");
        assert_eq!(r.start_chapter, 5);
        assert_eq!(r.start_verse, None);
        assert_eq!(r.end_chapter, 5);
        assert_eq!(r.end_verse, None);
    }

    #[test]
    fn test_parse_single_verse() {
        let r = parse_reference("MAT 5:3").unwrap();
        assert_eq!(r.start_chapter, 5);
        assert_eq!(r.start_verse, Some(3));
        assert_eq!(r.end_verse, Some(3));
    }

    #[test]
    fn test_parse_verse_range() {
        let r = parse_reference("MAT 5:1-10").unwrap();
        assert_eq!(r.start_verse, Some(1));
        assert_eq!(r.end_verse, Some(10));
        assert_eq!(r.start_chapter, 5);
        assert_eq!(r.end_chapter, 5);
    }

    #[test]
    fn test_parse_cross_chapter_range() {
        let r = parse_reference("MAT 5:1-6:13").unwrap();
        assert_eq!(r.start_chapter, 5);
        assert_eq!(r.start_verse, Some(1));
        assert_eq!(r.end_chapter, 6);
        assert_eq!(r.end_verse, Some(13));
    }

    #[test]
    fn test_ref_path_condition_chapter() {
        let r = parse_reference("MAT 5").unwrap();
        let cond = r.to_ref_path_condition("ref_path");
        assert_eq!(cond, "ref_path >= [40, 5] AND ref_path < [40, 6]");
    }

    #[test]
    fn test_ref_path_condition_verses() {
        let r = parse_reference("MAT 5:1-10").unwrap();
        let cond = r.to_ref_path_condition("ref_path");
        assert_eq!(cond, "ref_path >= [40, 5, 1] AND ref_path < [40, 5, 11]");
    }

    #[test]
    fn test_unknown_book() {
        let result = parse_reference("UNKNOWN 1:1");
        assert!(result.is_err());
    }

    // ==========================================================================
    // Range Filter Tests
    // ==========================================================================

    #[test]
    fn test_corpus_bounds() {
        assert_eq!(Corpus::OldTestament.book_bounds(), vec![(1, 40)]);
        assert_eq!(Corpus::NewTestament.book_bounds(), vec![(40, 67)]);
        assert_eq!(Corpus::Apocrypha.book_bounds(), vec![(67, 108)]);
        assert_eq!(Corpus::ApostolicFathers.book_bounds(), vec![(1001, 1016)]);
        assert_eq!(Corpus::Bible.book_bounds(), vec![(1, 67)]);
    }

    #[test]
    fn test_corpus_from_str() {
        assert_eq!(Corpus::from_str("ot"), Some(Corpus::OldTestament));
        assert_eq!(Corpus::from_str("OT"), Some(Corpus::OldTestament));
        assert_eq!(Corpus::from_str("nt"), Some(Corpus::NewTestament));
        assert_eq!(Corpus::from_str("apoc"), Some(Corpus::Apocrypha));
        assert_eq!(Corpus::from_str("af"), Some(Corpus::ApostolicFathers));
        assert_eq!(Corpus::from_str("bible"), Some(Corpus::Bible));
        assert_eq!(Corpus::from_str("unknown"), None);
    }

    #[test]
    fn test_parse_corpus_filter() {
        let filter = parse_range_filter("ot").unwrap();
        assert_eq!(filter.bounds.len(), 1);
        assert_eq!(filter.bounds[0].start, vec![1]);
        assert_eq!(filter.bounds[0].end, vec![40]);
    }

    #[test]
    fn test_parse_book_range() {
        let filter = parse_range_filter("Matt-Rev").unwrap();
        assert_eq!(filter.bounds.len(), 1);
        assert_eq!(filter.bounds[0].start, vec![40]); // Matthew
        assert_eq!(filter.bounds[0].end, vec![67]); // Rev + 1
    }

    #[test]
    fn test_parse_chapter_range() {
        let filter = parse_range_filter("Matt 5-7").unwrap();
        assert_eq!(filter.bounds.len(), 1);
        assert_eq!(filter.bounds[0].start, vec![40, 5]);
        assert_eq!(filter.bounds[0].end, vec![40, 8]);
    }

    #[test]
    fn test_parse_single_book() {
        let filter = parse_range_filter("Matt").unwrap();
        assert_eq!(filter.bounds.len(), 1);
        assert_eq!(filter.bounds[0].start, vec![40]);
        assert_eq!(filter.bounds[0].end, vec![41]);
    }

    #[test]
    fn test_parse_verse_range_via_filter() {
        // Verse ranges should fall through to parse_reference
        let filter = parse_range_filter("Matt 5:1-10").unwrap();
        assert_eq!(filter.bounds.len(), 1);
        assert_eq!(filter.bounds[0].start, vec![40, 5, 1]);
        assert_eq!(filter.bounds[0].end, vec![40, 5, 11]);
    }

    #[test]
    fn test_parse_composite_filter() {
        let filter = parse_range_filter("ot,Matt 5-7").unwrap();
        assert_eq!(filter.bounds.len(), 2);
        // OT
        assert_eq!(filter.bounds[0].start, vec![1]);
        assert_eq!(filter.bounds[0].end, vec![40]);
        // Matt 5-7
        assert_eq!(filter.bounds[1].start, vec![40, 5]);
        assert_eq!(filter.bounds[1].end, vec![40, 8]);
    }

    #[test]
    fn test_range_filter_sql_single() {
        let filter = parse_range_filter("nt").unwrap();
        let sql = filter.to_sql_condition("ref_path");
        assert_eq!(sql, "ref_path >= [40] AND ref_path < [67]");
    }

    #[test]
    fn test_range_filter_sql_composite() {
        let filter = parse_range_filter("ot,nt").unwrap();
        let sql = filter.to_sql_condition("ref_path");
        assert_eq!(
            sql,
            "((ref_path >= [1] AND ref_path < [40]) OR (ref_path >= [40] AND ref_path < [67]))"
        );
    }

    #[test]
    fn test_invalid_book_range_reversed() {
        let result = parse_range_filter("Rev-Matt");
        assert!(result.is_err());
    }

    #[test]
    fn test_invalid_chapter_range_reversed() {
        let result = parse_range_filter("Matt 7-5");
        assert!(result.is_err());
    }

    #[test]
    fn test_empty_range_filter() {
        let result = parse_range_filter("");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_gen_rev() {
        let filter = parse_range_filter("Gen-Rev").unwrap();
        assert_eq!(filter.bounds.len(), 1);
        assert_eq!(filter.bounds[0].start, vec![1]); // Genesis
        assert_eq!(filter.bounds[0].end, vec![67]); // Rev + 1
    }

    #[test]
    fn test_parse_apostolic_fathers_book() {
        let filter = parse_range_filter("1Clem").unwrap();
        assert_eq!(filter.bounds.len(), 1);
        assert_eq!(filter.bounds[0].start, vec![1001]);
        assert_eq!(filter.bounds[0].end, vec![1002]);
    }
}
