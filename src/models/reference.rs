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
}

// Book data structures for JSON deserialization
#[derive(Debug, Deserialize)]
struct BookData {
    books: Vec<BookEntry>,
}

#[derive(Debug, Deserialize)]
struct BookEntry {
    id: u32,
    display_name: String,
    abbrev: String,
    aliases: Vec<String>,
}

/// Load embedded book data from JSON
static BOOK_DATA: Lazy<BookData> = Lazy::new(|| {
    serde_json::from_str(include_str!("../data/books.json"))
        .expect("Failed to parse embedded books.json")
});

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
}
