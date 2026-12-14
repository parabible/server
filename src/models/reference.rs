use once_cell::sync::Lazy;
use regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;

use crate::error::AppError;

pub type VerseReference = Vec<String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceGranularity {
    Chapter,
    SingleVerse,
    VerseRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corpus {
    OldTestament,
    NewTestament,
    Apocrypha,
    ApostolicFathers,
    Philo,
    Josephus,
    Bible,
}

impl Corpus {
    pub fn book_bounds(&self) -> Vec<(u32, u32)> {
        match self {
            Corpus::OldTestament => vec![(1, 40)],
            Corpus::NewTestament => vec![(40, 67)],
            Corpus::Apocrypha => vec![(67, 108)],
            Corpus::ApostolicFathers => vec![(1001, 1016)],
            Corpus::Philo => vec![(3001, 3032)],
            Corpus::Josephus => vec![(4001, 4005)],
            Corpus::Bible => vec![(1, 67)],
        }
    }

    pub fn from_str(s: &str) -> Option<Corpus> {
        match s.to_lowercase().as_str() {
            "ot" | "oldtestament" | "old_testament" => Some(Corpus::OldTestament),
            "nt" | "newtestament" | "new_testament" => Some(Corpus::NewTestament),
            "dc" | "apoc" | "apocrypha" | "deuterocanonical" => Some(Corpus::Apocrypha),
            "af" | "apostolicfathers" | "apostolic_fathers" => Some(Corpus::ApostolicFathers),
            "philo" => Some(Corpus::Philo),
            "josephus" => Some(Corpus::Josephus),
            "bible" => Some(Corpus::Bible),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Corpus::OldTestament => "ot",
            Corpus::NewTestament => "nt",
            Corpus::Apocrypha => "dc",
            Corpus::ApostolicFathers => "af",
            Corpus::Philo => "philo",
            Corpus::Josephus => "josephus",
            Corpus::Bible => "bible",
        }
    }

    /// Database-level corpus identifiers used in `tradition_ordering_index`.
    /// Compound corpora like Bible expand to their constituents.
    pub fn corpus_ids(self) -> Vec<&'static str> {
        match self {
            Corpus::OldTestament => vec!["ot"],
            Corpus::NewTestament => vec!["nt"],
            Corpus::Apocrypha => vec!["dc"],
            Corpus::ApostolicFathers => vec!["af"],
            Corpus::Philo => vec!["philo"],
            Corpus::Josephus => vec!["josephus"],
            Corpus::Bible => vec!["ot", "nt"],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Corpus::OldTestament => "Old Testament",
            Corpus::NewTestament => "New Testament",
            Corpus::Apocrypha => "Apocrypha",
            Corpus::ApostolicFathers => "Apostolic Fathers",
            Corpus::Philo => "Philo of Alexandria",
            Corpus::Josephus => "Josephus",
            Corpus::Bible => "Bible",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct BookEntry {
    pub id: u32,
    pub display_name: String,
    pub abbrev: String,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookSpec {
    pub id: u32,
    pub display_name: String,
    pub abbrev: String,
    pub reference_tokens: Vec<String>,
}

impl BookSpec {
    pub fn primary_reference_token(&self) -> &str {
        self.reference_tokens
            .first()
            .map(String::as_str)
            .unwrap_or(self.abbrev.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReferenceSelector {
    Chapter {
        book: BookSpec,
        chapter: u32,
    },
    Exact {
        book: BookSpec,
        tail: Vec<String>,
    },
    Range {
        book: BookSpec,
        start_tail: Vec<String>,
        end_tail: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedReference {
    pub input: String,
    pub selector: ReferenceSelector,
}

impl ParsedReference {
    pub fn granularity(&self) -> ReferenceGranularity {
        match &self.selector {
            ReferenceSelector::Chapter { .. } => ReferenceGranularity::Chapter,
            ReferenceSelector::Exact { tail, .. } if tail.len() >= 2 => {
                ReferenceGranularity::SingleVerse
            }
            ReferenceSelector::Exact { .. } => ReferenceGranularity::Chapter,
            ReferenceSelector::Range { .. } => ReferenceGranularity::VerseRange,
        }
    }

    pub fn book(&self) -> &BookSpec {
        match &self.selector {
            ReferenceSelector::Chapter { book, .. }
            | ReferenceSelector::Exact { book, .. }
            | ReferenceSelector::Range { book, .. } => book,
        }
    }

    pub fn chapter(&self) -> Option<u32> {
        match &self.selector {
            ReferenceSelector::Chapter { chapter, .. } => Some(*chapter),
            _ => None,
        }
    }

    pub fn exact_references(&self) -> Vec<VerseReference> {
        match &self.selector {
            ReferenceSelector::Exact { book, tail } => book
                .reference_tokens
                .iter()
                .map(|token| {
                    let mut reference = vec![token.clone()];
                    reference.extend(tail.clone());
                    reference
                })
                .collect(),
            _ => vec![],
        }
    }

    pub fn range_reference_candidates(&self) -> Option<(Vec<VerseReference>, Vec<VerseReference>)> {
        match &self.selector {
            ReferenceSelector::Range {
                book,
                start_tail,
                end_tail,
            } => Some((
                book.reference_tokens
                    .iter()
                    .map(|token| {
                        let mut reference = vec![token.clone()];
                        reference.extend(start_tail.clone());
                        reference
                    })
                    .collect(),
                book.reference_tokens
                    .iter()
                    .map(|token| {
                        let mut reference = vec![token.clone()];
                        reference.extend(end_tail.clone());
                        reference
                    })
                    .collect(),
            )),
            _ => None,
        }
    }

    pub fn chapter_book_tokens(&self) -> &[String] {
        &self.book().reference_tokens
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeClause {
    Corpus(Corpus),
    Book {
        book: BookSpec,
    },
    BookRange {
        start_book_id: u32,
        end_book_id: u32,
        books: Vec<BookSpec>,
        label: String,
    },
    ChapterRange {
        book: BookSpec,
        start_chapter: u32,
        end_chapter: u32,
    },
    Reference(ParsedReference),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeFilter {
    pub clauses: Vec<RangeClause>,
}

#[derive(Debug, Deserialize)]
struct BookData {
    books: Vec<BookEntry>,
}

static BOOK_DATA: Lazy<BookData> = Lazy::new(|| {
    serde_json::from_str(include_str!("../data/books.json"))
        .expect("Failed to parse embedded books.json")
});

pub fn get_all_book_entries() -> &'static [BookEntry] {
    &BOOK_DATA.books
}

pub fn get_book_info(id: u32) -> Option<&'static BookEntry> {
    BOOK_DATA.books.iter().find(|book| book.id == id)
}

static BOOK_ID_TO_ABBREV: Lazy<HashMap<u32, &'static str>> = Lazy::new(|| {
    let mut map = HashMap::new();
    for book in &BOOK_DATA.books {
        let abbrev: &'static str = Box::leak(book.abbrev.clone().into_boxed_str());
        map.insert(book.id, abbrev);
    }
    map
});

static BOOK_MAP: Lazy<HashMap<String, BookSpec>> = Lazy::new(|| {
    let mut map = HashMap::new();
    for book in &BOOK_DATA.books {
        let spec = book_entry_to_spec(book);

        for token in &spec.reference_tokens {
            map.insert(token.to_lowercase(), spec.clone());
        }
    }
    map
});

static REFERENCE_TOKEN_MAP: Lazy<HashMap<String, BookSpec>> = Lazy::new(|| {
    let mut map = HashMap::new();
    for book in &BOOK_DATA.books {
        let spec = book_entry_to_spec(book);
        for token in &spec.reference_tokens {
            map.insert(token.to_lowercase(), spec.clone());
        }
    }
    map
});

pub fn corpus_rank(corpus: &str) -> u8 {
    // TODO: Consider whether alternative corpus sequences would actually be useful before
    // adding a parameter/config for them. For now we hard-code ot < nt < dc < af, but if the
    // feature proves beneficial we could support alternatives such as ot < dc < nt < af.
    match corpus {
        "ot" => 0,
        "nt" => 1,
        "dc" => 2,
        "af" => 3,
        "philo" => 4,
        "josephus" => 5,
        _ => 255,
    }
}

pub fn format_reference(reference: &[String], delimiters: &[String]) -> String {
    if reference.is_empty() {
        return String::new();
    }

    let d0 = delimiters.first().map(String::as_str).unwrap_or(" ");
    let d1 = delimiters.get(1).map(String::as_str).unwrap_or(":");
    let d2 = delimiters.get(2).map(String::as_str).unwrap_or(":");

    let mut formatted = reference[0].clone();
    if reference.len() > 1 {
        formatted.push_str(d0);
        formatted.push_str(&reference[1]);
    }
    if reference.len() > 2 {
        formatted.push_str(d1);
        formatted.push_str(&reference[2]);
    }
    for part in reference.iter().skip(3) {
        formatted.push_str(d2);
        formatted.push_str(part);
    }
    formatted
}

pub fn format_reference_range(start: &[String], end: &[String], delimiters: &[String]) -> String {
    if start == end {
        return format_reference(start, delimiters);
    }

    let d0 = delimiters.first().map(String::as_str).unwrap_or(" ");
    let d1 = delimiters.get(1).map(String::as_str).unwrap_or(":");
    let d2 = delimiters.get(2).map(String::as_str).unwrap_or(":");

    if start.first() == end.first() && !start.is_empty() && !end.is_empty() {
        let start_tail = format_tail(&start[1..], d1, d2);
        let end_tail = format_tail(&end[1..], d1, d2);
        return format!("{}{}{}-{}", start[0], d0, start_tail, end_tail);
    }

    format!(
        "{}-{}",
        format_reference(start, delimiters),
        format_reference(end, delimiters)
    )
}

fn format_tail(parts: &[String], d1: &str, d2: &str) -> String {
    if parts.is_empty() {
        return String::new();
    }
    let mut formatted = parts[0].clone();
    if parts.len() > 1 {
        formatted.push_str(d1);
        formatted.push_str(&parts[1]);
    }
    for part in parts.iter().skip(2) {
        formatted.push_str(d2);
        formatted.push_str(part);
    }
    formatted
}

pub fn parse_reference(input: &str) -> Result<ParsedReference, AppError> {
    static BIBLE_REF_REGEX: Lazy<Regex> = Lazy::new(|| {
        // The book may be a code (`MAT`), an SBL abbreviation with periods
        // (`Ant.`, `Ag. Ap.`) or a spaced name (`Against Apion`, `1 Cor`); it
        // is matched lazily so the chapter is the first number after it.
        Regex::new(r"^([A-Za-z0-9][A-Za-z0-9. ]*?)\s+(\d+)(?::(\d+[A-Za-z]?)(?:-(?:(\d+):)?(\d+[A-Za-z]?))?)?$")
            .unwrap()
    });

    let input = input.trim();
    if input.is_empty() {
        return Err(AppError::InvalidReference("Empty reference".into()));
    }

    // A spaced book that is not a known name (`Didache prologue 1`) is a book
    // followed by a named chapter, handled below.
    let bible_caps = BIBLE_REF_REGEX.captures(input).filter(|caps| {
        let book = caps.get(1).unwrap().as_str();
        lookup_book_optional(book).is_some() || !book.contains(' ')
    });
    if let Some(caps) = bible_caps {
        let book = lookup_book(caps.get(1).unwrap().as_str())?;
        let chapter: u32 = caps.get(2).unwrap().as_str().parse().unwrap();

        if caps.get(3).is_none() {
            return Ok(ParsedReference {
                input: input.to_string(),
                selector: ReferenceSelector::Chapter { book, chapter },
            });
        }

        let mut start_tail = vec![chapter.to_string()];
        start_tail.extend(split_verse_token(caps.get(3).unwrap().as_str()));

        if let Some(end_match) = caps.get(5) {
            let end_chapter = caps
                .get(4)
                .map(|m| m.as_str().parse().unwrap())
                .unwrap_or(chapter);
            let mut end_tail = vec![end_chapter.to_string()];
            end_tail.extend(split_verse_token(end_match.as_str()));

            if start_tail == end_tail {
                return Ok(ParsedReference {
                    input: input.to_string(),
                    selector: ReferenceSelector::Exact {
                        book,
                        tail: start_tail,
                    },
                });
            }

            return Ok(ParsedReference {
                input: input.to_string(),
                selector: ReferenceSelector::Range {
                    book,
                    start_tail,
                    end_tail,
                },
            });
        }

        return Ok(ParsedReference {
            input: input.to_string(),
            selector: ReferenceSelector::Exact {
                book,
                tail: start_tail,
            },
        });
    }

    // A named chapter -- Sirach's `prologue`, the Apostolic Fathers' `prologue`
    // and `epilogue` -- followed by a verse or verse range: `SIR prologue:1-3`,
    // `Didache prologue 1`. The numeric regex above cannot see these, and the
    // fallback below treats the whole tail as one exact reference, so a range
    // inside a named chapter came back not found.
    static NAMED_CHAPTER_REF_REGEX: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^([A-Za-z0-9]+)\s+([A-Za-z]+)(?:\s+|:)(\d+[A-Za-z]?)(?:-(\d+[A-Za-z]?))?$")
            .unwrap()
    });

    if let Some(caps) = NAMED_CHAPTER_REF_REGEX.captures(input) {
        let book = lookup_book(caps.get(1).unwrap().as_str())?;
        let chapter = caps.get(2).unwrap().as_str().to_string();

        let mut start_tail = vec![chapter.clone()];
        start_tail.extend(split_verse_token(caps.get(3).unwrap().as_str()));

        if let Some(end_match) = caps.get(4) {
            let mut end_tail = vec![chapter];
            end_tail.extend(split_verse_token(end_match.as_str()));
            if start_tail != end_tail {
                return Ok(ParsedReference {
                    input: input.to_string(),
                    selector: ReferenceSelector::Range {
                        book,
                        start_tail,
                        end_tail,
                    },
                });
            }
        }

        return Ok(ParsedReference {
            input: input.to_string(),
            selector: ReferenceSelector::Exact {
                book,
                tail: start_tail,
            },
        });
    }

    let tokens: Vec<&str> = input.split_whitespace().collect();
    if tokens.len() < 2 {
        return Err(AppError::InvalidReference(format!(
            "Invalid format: {}",
            input
        )));
    }

    // The book may span several tokens (`Ag. Ap. 2.5`, `1 Cor 1.1`): take the
    // longest known name that still leaves a reference behind it.
    let (book, rest) = (1..tokens.len())
        .rev()
        .find_map(|k| lookup_book_optional(&tokens[..k].join(" ")).map(|book| (book, &tokens[k..])))
        .ok_or_else(|| AppError::InvalidReference(format!("Unknown book: {}", tokens[0])))?;
    let tail = split_fallback_tail(&book, rest);

    Ok(ParsedReference {
        input: input.to_string(),
        selector: ReferenceSelector::Exact { book, tail },
    })
}

pub fn parse_range_filter(input: &str) -> Result<RangeFilter, AppError> {
    let parts: Vec<&str> = input
        .split(',')
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .collect();

    if parts.is_empty() {
        return Err(AppError::InvalidReference("Empty range filter".into()));
    }

    let mut clauses = Vec::new();
    for part in parts {
        clauses.push(parse_single_range(part)?);
    }

    Ok(RangeFilter { clauses })
}

fn parse_single_range(input: &str) -> Result<RangeClause, AppError> {
    if let Some(corpus) = Corpus::from_str(input) {
        return Ok(RangeClause::Corpus(corpus));
    }

    if let Some(clause) = try_parse_chapter_range(input)? {
        return Ok(clause);
    }

    if let Some(clause) = try_parse_book_range(input)? {
        return Ok(clause);
    }

    if let Some(clause) = try_parse_single_book(input)? {
        return Ok(clause);
    }

    Ok(RangeClause::Reference(parse_reference(input)?))
}

fn try_parse_single_book(input: &str) -> Result<Option<RangeClause>, AppError> {
    match lookup_book_optional(input) {
        Some(book) => Ok(Some(RangeClause::Book { book })),
        None => Ok(None),
    }
}

fn try_parse_book_range(input: &str) -> Result<Option<RangeClause>, AppError> {
    static BOOK_RANGE_REGEX: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^([A-Za-z0-9]+)\s*-\s*([A-Za-z0-9]+)$").unwrap());

    let Some(caps) = BOOK_RANGE_REGEX.captures(input) else {
        return Ok(None);
    };

    let start_book = lookup_book(caps.get(1).unwrap().as_str())?;
    let end_book = lookup_book(caps.get(2).unwrap().as_str())?;

    if start_book.id > end_book.id {
        return Err(AppError::InvalidReference(format!(
            "Invalid book range: {}",
            input
        )));
    }

    let books = get_all_book_entries()
        .iter()
        .filter(|book| book.id >= start_book.id && book.id <= end_book.id)
        .map(book_entry_to_spec)
        .collect::<Vec<_>>();

    Ok(Some(RangeClause::BookRange {
        start_book_id: start_book.id,
        end_book_id: end_book.id,
        books,
        label: format!("{}-{}", start_book.display_name, end_book.display_name),
    }))
}

fn try_parse_chapter_range(input: &str) -> Result<Option<RangeClause>, AppError> {
    static CHAPTER_RANGE_REGEX: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^([A-Za-z0-9]+)\s+(\d+)\s*-\s*(\d+)$").unwrap());

    let Some(caps) = CHAPTER_RANGE_REGEX.captures(input) else {
        return Ok(None);
    };

    let book = lookup_book(caps.get(1).unwrap().as_str())?;
    let start_chapter: u32 = caps.get(2).unwrap().as_str().parse().unwrap();
    let end_chapter: u32 = caps.get(3).unwrap().as_str().parse().unwrap();

    if start_chapter > end_chapter {
        return Err(AppError::InvalidReference(format!(
            "Invalid chapter range: {}",
            input
        )));
    }

    Ok(Some(RangeClause::ChapterRange {
        book,
        start_chapter,
        end_chapter,
    }))
}

fn split_verse_token(token: &str) -> Vec<String> {
    static SUFFIX_REGEX: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(\d+)([A-Za-z]+)?$").unwrap());

    if let Some(caps) = SUFFIX_REGEX.captures(token) {
        let mut parts = vec![caps.get(1).unwrap().as_str().to_string()];
        if let Some(suffix) = caps.get(2) {
            parts.push(suffix.as_str().to_string());
        }
        return parts;
    }

    vec![token.to_string()]
}

fn split_fallback_tail(book: &BookSpec, tokens: &[&str]) -> Vec<String> {
    if !is_dotted_reference_book(book) {
        return tokens.iter().map(|token| token.to_string()).collect();
    }

    tokens
        .iter()
        .flat_map(|token| token.split('.').filter(|part| !part.is_empty()))
        .map(|part| part.to_string())
        .collect()
}

/// Works cited with dotted references (1Clem 5.2, Opif 12, Ant 1.12) rather
/// than chapter:verse: everything outside the biblical id range.
fn is_dotted_reference_book(book: &BookSpec) -> bool {
    book.id >= 1001
}

fn lookup_book_optional(input: &str) -> Option<BookSpec> {
    BOOK_MAP.get(&input.to_lowercase()).cloned()
}

pub fn lookup_book_by_reference_token(input: &str) -> Option<BookSpec> {
    REFERENCE_TOKEN_MAP.get(&input.to_lowercase()).cloned()
}

fn lookup_book(input: &str) -> Result<BookSpec, AppError> {
    lookup_book_optional(input)
        .ok_or_else(|| AppError::InvalidReference(format!("Unknown book: {}", input)))
}

fn book_entry_to_spec(book: &BookEntry) -> BookSpec {
    let mut reference_tokens = vec![book.abbrev.clone(), book.display_name.clone()];
    for alias in &book.aliases {
        if !reference_tokens.contains(alias) {
            reference_tokens.push(alias.clone());
        }
    }

    BookSpec {
        id: book.id,
        display_name: book.display_name.clone(),
        abbrev: book.abbrev.clone(),
        reference_tokens,
    }
}

pub fn book_abbrev(book_id: u32) -> Option<&'static str> {
    BOOK_ID_TO_ABBREV.get(&book_id).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chapter_reference() {
        let parsed = parse_reference("MAT 5").unwrap();
        match parsed.selector {
            ReferenceSelector::Chapter { book, chapter } => {
                assert_eq!(book.abbrev, "MAT");
                assert_eq!(chapter, 5);
            }
            other => panic!("unexpected selector: {:?}", other),
        }
    }

    #[test]
    fn parses_suffixed_verse_reference() {
        let parsed = parse_reference("GEN 31:50a").unwrap();
        match parsed.selector {
            ReferenceSelector::Exact { book, tail } => {
                assert_eq!(book.abbrev, "GEN");
                assert_eq!(tail, vec!["31", "50", "a"]);
            }
            other => panic!("unexpected selector: {:?}", other),
        }
    }

    #[test]
    fn parses_sbl_abbreviations_with_periods_and_spaces() {
        let ant = parse_reference("Ant. 18:62").unwrap();
        match ant.selector {
            ReferenceSelector::Exact { book, tail } => {
                assert_eq!(book.abbrev, "Ant");
                assert_eq!(tail, vec!["18", "62"]);
            }
            other => panic!("unexpected selector: {:?}", other),
        }
        let apion = parse_reference("Ag. Ap. 2:52-53").unwrap();
        match apion.selector {
            ReferenceSelector::Range { book, start_tail, end_tail } => {
                assert_eq!(book.abbrev, "AgAp");
                assert_eq!(start_tail, vec!["2", "52"]);
                assert_eq!(end_tail, vec!["2", "53"]);
            }
            other => panic!("unexpected selector: {:?}", other),
        }
        let dotted = parse_reference("Ag. Ap. 2.52").unwrap();
        match dotted.selector {
            ReferenceSelector::Exact { book, tail } => {
                assert_eq!(book.abbrev, "AgAp");
                assert_eq!(tail, vec!["2", "52"]);
            }
            other => panic!("unexpected selector: {:?}", other),
        }
        let spaced = parse_reference("Against Apion 2").unwrap();
        match spaced.selector {
            ReferenceSelector::Chapter { book, chapter } => {
                assert_eq!(book.abbrev, "AgAp");
                assert_eq!(chapter, 2);
            }
            other => panic!("unexpected selector: {:?}", other),
        }
    }

    #[test]
    fn parses_mixed_string_reference() {
        let parsed = parse_reference("Didache prologue 1").unwrap();
        match parsed.selector {
            ReferenceSelector::Exact { book, tail } => {
                assert_eq!(book.display_name, "Didache");
                assert_eq!(tail, vec!["prologue", "1"]);
            }
            other => panic!("unexpected selector: {:?}", other),
        }
    }

    #[test]
    fn parses_named_chapter_verse_range() {
        let parsed = parse_reference("SIR prologue:1-3").unwrap();
        match parsed.selector {
            ReferenceSelector::Range {
                book,
                start_tail,
                end_tail,
            } => {
                assert_eq!(book.abbrev, "SIR");
                assert_eq!(start_tail, vec!["prologue", "1"]);
                assert_eq!(end_tail, vec!["prologue", "3"]);
            }
            other => panic!("unexpected selector: {:?}", other),
        }

        let spaced = parse_reference("Didache prologue 1-3").unwrap();
        assert!(matches!(spaced.selector, ReferenceSelector::Range { .. }));

        // A degenerate range is the single verse.
        let single = parse_reference("SIR prologue:2-2").unwrap();
        match single.selector {
            ReferenceSelector::Exact { tail, .. } => assert_eq!(tail, vec!["prologue", "2"]),
            other => panic!("unexpected selector: {:?}", other),
        }

        // The bare chapter still resolves as a prefix.
        let chapter = parse_reference("SIR prologue").unwrap();
        match chapter.selector {
            ReferenceSelector::Exact { tail, .. } => assert_eq!(tail, vec!["prologue"]),
            other => panic!("unexpected selector: {:?}", other),
        }
    }

    #[test]
    fn parses_dotted_af_references() {
        let herm = parse_reference("Herm 1.1.1").unwrap();
        match herm.selector {
            ReferenceSelector::Exact { book, tail } => {
                assert_eq!(book.abbrev, "Herm");
                assert_eq!(tail, vec!["1", "1", "1"]);
            }
            other => panic!("unexpected selector: {:?}", other),
        }

        // What a book went by before it took its SBL abbreviation is still read.
        let hermas = parse_reference("Hermas 1.1.1").unwrap();
        match hermas.selector {
            ReferenceSelector::Exact { book, tail } => {
                assert_eq!(book.abbrev, "Herm");
                assert_eq!(tail, vec!["1", "1", "1"]);
            }
            other => panic!("unexpected selector: {:?}", other),
        }

        // A former name with a period in it, before a reference divided by periods.
        let ignatius = parse_reference("Ign.Eph 1.1").unwrap();
        match ignatius.selector {
            ReferenceSelector::Exact { book, tail } => {
                assert_eq!(book.abbrev, "IgnEph");
                assert_eq!(tail, vec!["1", "1"]);
            }
            other => panic!("unexpected selector: {:?}", other),
        }
    }

    #[test]
    fn parses_range_filter() {
        let filter = parse_range_filter("ot,Matt 5-7,Didache prologue 1").unwrap();
        assert_eq!(filter.clauses.len(), 3);
    }

    #[test]
    fn parses_bible_range_filter() {
        let filter = parse_range_filter("bible").unwrap();
        assert_eq!(filter.clauses.len(), 1);
        match &filter.clauses[0] {
            RangeClause::Corpus(corpus) => {
                assert_eq!(corpus.corpus_ids(), vec!["ot", "nt"]);
            }
            other => panic!("expected Corpus, got {:?}", other),
        }
    }

    #[test]
    fn formats_suffixed_reference() {
        let delimiters = vec![" ".to_string(), ":".to_string(), "".to_string()];
        assert_eq!(
            format_reference(
                &["GEN".into(), "31".into(), "50".into(), "a".into()],
                &delimiters
            ),
            "GEN 31:50a"
        );
    }

    #[test]
    fn formats_range_reference() {
        let delimiters = vec![" ".to_string(), ":".to_string(), "".to_string()];
        assert_eq!(
            format_reference_range(
                &["GEN".into(), "1".into(), "1".into()],
                &["GEN".into(), "2".into(), "3".into()],
                &delimiters
            ),
            "GEN 1:1-2:3"
        );
    }

    #[test]
    fn josephus_goes_by_his_sbl_abbreviations_and_still_by_the_latin() {
        for (name, abbrev) in [
            ("Ant", "Ant"),
            ("AJ", "Ant"),
            ("JW", "JW"),
            ("BJ", "JW"),
            ("AgAp", "AgAp"),
            ("CAp", "AgAp"),
            ("Life", "Life"),
            ("Vita", "Life"),
        ] {
            assert_eq!(lookup_book_by_reference_token(name).unwrap().abbrev, abbrev, "{name}");
        }
        // Artifacts built before the renaming are still asked under the old token.
        let war = parse_reference("JW 1.1").unwrap();
        let candidates = war.exact_references();
        assert!(candidates.contains(&vec!["JW".into(), "1".into(), "1".into()]));
        assert!(candidates.contains(&vec!["BJ".into(), "1".into(), "1".into()]));
    }

    #[test]
    fn resolves_af_database_reference_tokens() {
        // Every name each of the Apostolic Fathers has gone by names the same book: the
        // SBL abbreviation, the data's token until November 2026, and the abbreviations
        // this table once had of its own.
        for (name, abbrev) in [
            ("IgnEph", "IgnEph"),
            ("Ign.Eph", "IgnEph"),
            ("IgnMagn", "IgnMagn"),
            ("Ign.Magn", "IgnMagn"),
            ("IgnMag", "IgnMagn"),
            ("Ign.Poly", "IgnPol"),
            ("Pol.Phil", "PolPhil"),
            ("Didache", "Did"),
            ("Barnabas", "Barn"),
            ("Mart.Pol", "MartPol"),
            ("Diognetus", "Diogn"),
            ("Diog", "Diogn"),
        ] {
            assert_eq!(lookup_book_by_reference_token(name).unwrap().abbrev, abbrev, "{name}");
        }

        // A reference is looked for under each of them, so artifacts built before the
        // renaming still answer.
        let barnabas = parse_reference("Barn 1:1").unwrap();
        let candidates = barnabas.exact_references();
        assert!(candidates.contains(&vec!["Barn".into(), "1".into(), "1".into()]));
        assert!(candidates.contains(&vec!["Barnabas".into(), "1".into(), "1".into()]));
    }
}
