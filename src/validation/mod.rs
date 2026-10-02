use once_cell::sync::Lazy;
use regex::Regex;

use crate::error::AppError;

/// Editions displayed side by side: the text endpoints draw a column for each.
const MAX_DISPLAY_EDITIONS: usize = 10;
/// Editions a search or profile reads without drawing them (`searchEditions`,
/// `witnesses`). "all" already reads every word-level edition, so a named list
/// costs no more; the cap only bounds the request.
const MAX_FILTER_EDITIONS: usize = 200;

/// Validate and parse comma-separated edition list
pub fn validate_editions(input: &str) -> Result<Vec<String>, AppError> {
    parse_editions(input, MAX_DISPLAY_EDITIONS)
}

/// Validate a list of editions read as a filter (searched or counted, not displayed).
pub fn validate_edition_filter(input: &str) -> Result<Vec<String>, AppError> {
    parse_editions(input, MAX_FILTER_EDITIONS)
}

fn parse_editions(input: &str, max: usize) -> Result<Vec<String>, AppError> {
    static EDITION_REGEX: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[a-zA-Z0-9._-]+$").unwrap());

    let editions: Vec<String> = input
        .split(',')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    if editions.is_empty() {
        return Err(AppError::BadRequest("No editions specified".into()));
    }

    if editions.len() > max {
        return Err(AppError::BadRequest(format!("Too many editions (max {max})")));
    }

    for edition in &editions {
        if !EDITION_REGEX.is_match(edition) {
            return Err(AppError::BadRequest(format!(
                "Invalid edition format: {}",
                edition
            )));
        }
        if edition.len() > 50 {
            return Err(AppError::BadRequest(format!(
                "Edition name too long: {}",
                edition
            )));
        }
    }

    Ok(editions)
}

/// Escape a string for safe SQL interpolation (single quotes)
pub fn escape_sql_string(input: &str) -> String {
    input.replace('\'', "''").replace('\\', "\\\\")
}

/// Validate a feature field name (for search queries)
pub fn validate_field_name(input: &str) -> Result<&str, AppError> {
    static FIELD_REGEX: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^[a-zA-Z_][a-zA-Z0-9_]*$").unwrap());

    if !FIELD_REGEX.is_match(input) {
        return Err(AppError::BadRequest(format!(
            "Invalid field name: {}",
            input
        )));
    }

    if input.len() > 50 {
        return Err(AppError::BadRequest(format!(
            "Field name too long: {}",
            input
        )));
    }

    // Blocklist internal columns that shouldn't be searchable
    const BLOCKED: &[&str] = &[
        "textual_edition_slug",
        "token_uuid",
        "token_id",
        "verse_id",
        "text_unit_slug",
    ];

    if BLOCKED.contains(&input) {
        return Err(AppError::BadRequest(format!(
            "Cannot search on internal field: {}",
            input
        )));
    }

    Ok(input)
}

/// Validate pagination parameters
pub fn validate_pagination(page: u32, page_size: u32) -> Result<(u32, u32), AppError> {
    let page_size = page_size.clamp(1, 100);
    let page = page.min(10000);
    Ok((page, page_size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_editions_single() {
        let result = validate_editions("sblgnt").unwrap();
        assert_eq!(result, vec!["sblgnt"]);
    }

    #[test]
    fn test_validate_editions_multiple() {
        let result = validate_editions("sblgnt, net, niv").unwrap();
        assert_eq!(result, vec!["sblgnt", "net", "niv"]);
    }

    #[test]
    fn test_validate_editions_with_dots() {
        let result = validate_editions("bible.sblgnt").unwrap();
        assert_eq!(result, vec!["bible.sblgnt"]);
    }

    #[test]
    fn test_edition_filter_takes_more_than_display() {
        let many: Vec<String> = (0..45).map(|i| format!("dss.scroll{i}")).collect();
        assert!(validate_editions(&many.join(",")).is_err());
        assert_eq!(validate_edition_filter(&many.join(",")).unwrap().len(), 45);
    }

    #[test]
    fn test_validate_editions_empty() {
        let result = validate_editions("");
        assert!(result.is_err());
    }

    #[test]
    fn test_escape_sql_string() {
        assert_eq!(escape_sql_string("test"), "test");
        assert_eq!(escape_sql_string("test'quote"), "test''quote");
        assert_eq!(escape_sql_string("test\\slash"), "test\\\\slash");
    }

    #[test]
    fn test_validate_field_name_valid() {
        assert!(validate_field_name("part_of_speech").is_ok());
        assert!(validate_field_name("case_").is_ok());
        assert!(validate_field_name("lexeme").is_ok());
    }

    #[test]
    fn test_validate_field_name_blocked() {
        assert!(validate_field_name("textual_edition_slug").is_err());
        assert!(validate_field_name("token_id").is_err());
    }

    #[test]
    fn test_validate_field_name_invalid() {
        assert!(validate_field_name("123invalid").is_err());
        assert!(validate_field_name("field-name").is_err());
    }
}
