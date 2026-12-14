//! An edition read on its own: one chapter of its document, served as a page (`/v1/page`).
//!
//! `/v1/text` lays editions side by side in rows of alignable units, and a
//! unit holds only what can stand in a row. This serves the edition itself,
//! as `data3` keeps it (`artifacts::documents`): a chapter of USJ with its
//! paragraphs, poetry levels, headings and notes, every word carrying the id
//! and coordinates it has in the units, so a word here is the same word there.

use std::sync::Arc;

use crate::artifacts::documents::Chapter;
use crate::artifacts::Artifacts;
use crate::error::AppError;
use crate::models::domain::{NavigationInfo, PageResponse};
use crate::models::reference::{format_reference, ParsedReference, ReferenceGranularity};
use crate::services::TextService;

pub struct DocumentService {
    artifacts: Arc<Artifacts>,
}

impl DocumentService {
    pub fn new(artifacts: Arc<Artifacts>) -> Self {
        Self { artifacts }
    }

    /// The chapter of `edition` that `reference` falls in. The reference is
    /// read in the edition's own numbering, or in `scheme`'s, as `/v1/text`
    /// reads one; a reference to a verse or a range answers with the chapter
    /// its first verse is in, and says which verses of the edition's were
    /// meant: the chapter is the unit of reading.
    pub async fn chapter(
        &self,
        text: &TextService,
        edition: &str,
        reference: &ParsedReference,
        scheme: Option<&str>,
    ) -> Result<PageResponse, AppError> {
        let documents = &self.artifacts.documents;
        if !documents.has(edition) {
            return Err(AppError::NotFound(format!(
                "{edition} cannot be read as a page yet; `has_page` in /v1/editions marks the editions that can"
            )));
        }
        let missing = || {
            AppError::NotFound(format!(
                "No content found for reference '{}'",
                reference.input
            ))
        };
        let (first, last) = text
            .own_references(edition, reference, scheme)
            .await?
            .ok_or_else(missing)?;
        // The verses meant, as the edition numbers them: what a reader is brought to.
        let verse_of = |own: &[String]| (own.len() > 2).then(|| own[2..].concat());
        let (verse, through) = match reference.granularity() {
            ReferenceGranularity::Chapter => (None, None),
            ReferenceGranularity::SingleVerse => (verse_of(&first), None),
            ReferenceGranularity::VerseRange => (
                verse_of(&first),
                verse_of(&last).filter(|_| last[..2] == first[..2]),
            ),
        };
        let (Some(book), Some(label)) = (first.first(), first.get(1)) else {
            return Err(missing());
        };
        let position = documents
            .position(edition, book, label)
            .ok_or_else(missing)?;
        let chapter = documents.chapter(edition, position).ok_or_else(missing)?;

        let delimiters = text.get_ref_delimiters(edition).await?;
        let name = |chapter: &Chapter| {
            format_reference(
                &[chapter.book.clone(), chapter.chapter.clone()],
                &delimiters,
            )
        };
        let front = documents
            .front_matter(edition, position)
            .map(|front| documents.content(front));
        let document = usj(front, documents.content(chapter));

        Ok(PageResponse {
            edition: edition.to_string(),
            reference: name(chapter),
            book: chapter.book.clone(),
            chapter: chapter.chapter.clone(),
            verse,
            through,
            navigation: NavigationInfo {
                prev: documents.neighbour(edition, position, true).map(name),
                next: documents.neighbour(edition, position, false).map(name),
            },
            document: serde_json::value::RawValue::from_string(document).map_err(|err| {
                AppError::Internal(format!(
                    "{edition} {book} {label}: stored document is not JSON: {err}"
                ))
            })?,
        })
    }
}

/// A USJ document over a chapter's content nodes, preceded by the book's
/// front matter when there is any. Both arrive as JSON arrays and are joined
/// as text.
fn usj(front: Option<&str>, chapter: &str) -> String {
    let inner = |array: &str| {
        let array = array.trim();
        array
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .unwrap_or(array)
            .trim()
            .to_string()
    };
    let parts: Vec<String> = front
        .into_iter()
        .chain([chapter])
        .map(inner)
        .filter(|part| !part.is_empty())
        .collect();
    format!(
        r#"{{"type":"USJ","version":"3.1","content":[{}]}}"#,
        parts.join(",")
    )
}

#[cfg(test)]
mod tests {
    use super::usj;

    #[test]
    fn a_chapter_is_wrapped_as_a_usj_document() {
        assert_eq!(
            usj(
                None,
                r#"[{"type":"chapter","number":"2"},{"type":"para","marker":"p"}]"#
            ),
            r#"{"type":"USJ","version":"3.1","content":[{"type":"chapter","number":"2"},{"type":"para","marker":"p"}]}"#
        );
    }

    #[test]
    fn front_matter_precedes_the_first_chapter() {
        assert_eq!(
            usj(
                Some(r#"[{"type":"book","code":"GEN"}]"#),
                r#"[{"type":"chapter","number":"1"}]"#
            ),
            r#"{"type":"USJ","version":"3.1","content":[{"type":"book","code":"GEN"},{"type":"chapter","number":"1"}]}"#
        );
        assert_eq!(
            usj(Some("[]"), "[]"),
            r#"{"type":"USJ","version":"3.1","content":[]}"#
        );
    }

    #[test]
    fn nested_arrays_keep_their_brackets() {
        assert_eq!(
            usj(None, r#"[{"content":["a",["b"]]}]"#),
            r#"{"type":"USJ","version":"3.1","content":[{"content":["a",["b"]]}]}"#
        );
    }
}
