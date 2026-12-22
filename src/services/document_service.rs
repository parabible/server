//! An edition read on its own: a passage of its document, served as a page (`/v1/page`).
//!
//! `/v1/text` lays editions side by side in rows of alignable units, and a
//! unit holds only what can stand in a row. This serves the edition itself,
//! as `data3` keeps it (`artifacts::documents`): USJ with its paragraphs,
//! poetry levels, headings and notes, every word carrying the id and
//! coordinates it has in the units, so a word here is the same word there.
//!
//! A page is nearly always one of the edition's chapters, passed through as
//! stored. A reference in another edition's numbering can name a passage
//! that is not: part of a chapter (Whiston's chapters of the Greek
//! Antiquities, whose document has a chapter per book), or several (his
//! chapters of the Life, where each of the Greek's sections is a chapter).
//! Then the page is that passage, cut from the document at verse markers.

use std::borrow::Cow;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::artifacts::documents::Chapter;
use crate::artifacts::Artifacts;
use crate::error::AppError;
use crate::models::domain::{NavigationInfo, PageResponse};
use crate::models::reference::{
    format_reference, ParsedReference, ReferenceGranularity, VerseReference,
};
use crate::services::TextService;

pub struct DocumentService {
    artifacts: Arc<Artifacts>,
}

impl DocumentService {
    pub fn new(artifacts: Arc<Artifacts>) -> Self {
        Self { artifacts }
    }

    /// The page of `edition` that `reference` asks for. The reference is
    /// read in the edition's own numbering, or in `scheme`'s, as `/v1/text`
    /// reads one. A chapter is answered with that chapter, and a reference
    /// to a verse or a range with the chapter its first verse is in, saying
    /// which verses of the edition's were meant: the chapter is the unit of
    /// reading. A chapter of another numbering is the edition's text of it,
    /// whole chapters or a part of one (`TextService::own_passage`).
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
        let passage = text
            .own_passage(edition, reference, scheme)
            .await?
            .ok_or_else(missing)?;
        // The verses meant, as the edition numbers them: what a reader is brought to.
        let verse_of = |own: &[String]| (own.len() > 2).then(|| own[2..].concat());
        let (first, last) = &passage.named;
        let (verse, through) = match reference.granularity() {
            _ if !passage.names_verses => (None, None),
            ReferenceGranularity::Chapter => (None, None),
            ReferenceGranularity::SingleVerse => (verse_of(first), None),
            ReferenceGranularity::VerseRange => (
                verse_of(first),
                verse_of(last).filter(|_| last[..2] == first[..2]),
            ),
        };
        let position_of = |own: &VerseReference| match &own[..] {
            [book, label, ..] => documents.position(edition, book, label),
            _ => None,
        };
        let start = position_of(&passage.first).ok_or_else(missing)?;
        // A passage whose end the document has elsewhere, or not at all, is
        // read to the end of its first chapter.
        let end = position_of(&passage.last).filter(|end| *end >= start);
        let ends_before = end.and(passage.ends_before.as_ref());
        let end = end.unwrap_or(start);
        let chapter = documents.chapter(edition, start).ok_or_else(missing)?;
        // The chapter the verse meant is in, where the page begins in an earlier one.
        let verse_chapter = verse
            .as_ref()
            .and_then(|_| first.get(1))
            .filter(|label| **label != chapter.chapter)
            .cloned();

        let delimiters = text.get_ref_delimiters(edition).await?;
        let name = |chapter: &Chapter| {
            format_reference(
                &[chapter.book.clone(), chapter.chapter.clone()],
                &delimiters,
            )
        };

        let whole = start == end && passage.begins_at.is_none() && ends_before.is_none();
        // Whether the page was cut inside its first chapter, and its last.
        let (mut cut_first, mut cut_last) = (false, false);
        let (document, chapters, from_verse, to_verse) = if whole {
            // One whole chapter, as stored: nothing is parsed.
            let front = documents
                .front_matter(edition, start)
                .map(|front| documents.content(front));
            (
                usj(front.into_iter().chain([documents.content(chapter)])),
                None,
                None,
                None,
            )
        } else {
            let from = passage.begins_at.as_deref().and_then(verse_of);
            let until = ends_before.map(|own| own.as_slice()).and_then(verse_of);
            let mut parts: Vec<Cow<str>> = Vec::new();
            let (mut from_verse, mut to_verse) = (None, None);
            let mut chapters = Vec::new();
            for position in start..=end {
                let Some(chapter) = documents.chapter(edition, position) else {
                    continue;
                };
                if !chapter.chapter.is_empty() {
                    chapters.push(name(chapter));
                }
                let content = documents.content(chapter);
                let from = from.as_deref().filter(|_| position == start);
                let until = until.as_deref().filter(|_| position == end);
                if from.is_none() && until.is_none() {
                    parts.push(content.into());
                    continue;
                }
                // A cut that cannot be made where the passage says loses no
                // text: the chapter is served whole.
                match cut(content, from, until) {
                    Some(part) => {
                        cut_first |= from.is_some();
                        cut_last |= until.is_some();
                        from_verse = from_verse.or(from.map(str::to_string));
                        to_verse = to_verse.or(until.and_then(|_| verse_of(&passage.last)));
                        parts.push(part.into());
                    }
                    None => {
                        tracing::warn!(
                            edition,
                            reference = %reference.input,
                            chapter = %name(chapter),
                            ?from,
                            ?until,
                            "a passage could not be cut from its chapter; serving the chapter whole"
                        );
                        parts.push(content.into());
                    }
                }
            }
            if (passage.begins_at.is_some() && from.is_none())
                || (ends_before.is_some() && until.is_none())
            {
                tracing::warn!(
                    edition,
                    reference = %reference.input,
                    begins_at = ?passage.begins_at,
                    ends_before = ?ends_before,
                    "a passage begins or ends at a verse without a marker; serving its chapter whole there"
                );
            }
            // A book's titles precede only a page that begins the book.
            if !cut_first {
                if let Some(front) = documents.front_matter(edition, start) {
                    parts.insert(0, documents.content(front).into());
                }
            }
            (
                usj(parts.iter().map(|part| part.as_ref())),
                (chapters.len() > 1).then_some(chapters),
                from_verse,
                to_verse,
            )
        };
        let last_chapter = documents.chapter(edition, end).unwrap_or(chapter);

        Ok(PageResponse {
            edition: edition.to_string(),
            reference: name(chapter),
            book: chapter.book.clone(),
            chapter: chapter.chapter.clone(),
            verse,
            verse_chapter,
            through,
            chapters,
            from_verse,
            to_verse,
            // What is read just before and after the page: the rest of its
            // own chapter, when it is a part of one.
            navigation: NavigationInfo {
                prev: if cut_first {
                    Some(name(chapter))
                } else {
                    documents.neighbour(edition, start, true).map(name)
                },
                next: if cut_last {
                    Some(name(last_chapter))
                } else {
                    documents.neighbour(edition, end, false).map(name)
                },
            },
            document: RawValue::from_string(document).map_err(|err| {
                AppError::Internal(format!(
                    "{edition} {}: stored document is not JSON: {err}",
                    reference.input
                ))
            })?,
        })
    }
}

/// A USJ document over content nodes, which arrive as JSON arrays (a book's
/// front matter, chapters, the parts of chapters) and are joined as text.
fn usj<'a>(arrays: impl IntoIterator<Item = &'a str>) -> String {
    let inner = |array: &'a str| {
        let array = array.trim();
        array
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .unwrap_or(array)
            .trim()
    };
    let parts: Vec<&str> = arrays
        .into_iter()
        .map(inner)
        .filter(|part| !part.is_empty())
        .collect();
    format!(
        r#"{{"type":"USJ","version":"3.1","content":[{}]}}"#,
        parts.join(",")
    )
}

/// What a cut needs to know of a node; the rest of it is passed through as
/// written.
#[derive(Deserialize)]
struct Node<'a> {
    #[serde(rename = "type", borrow, default)]
    kind: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    marker: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    number: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    content: Option<&'a RawValue>,
}

impl Node<'_> {
    fn of(raw: &RawValue) -> Option<Node<'_>> {
        raw.get()
            .starts_with('{')
            .then(|| serde_json::from_str(raw.get()).ok())
            .flatten()
    }

    fn is(&self, kind: &str) -> bool {
        self.kind.as_deref() == Some(kind)
    }

    /// Whether this is the marker of `verse`, or of a span of verses that
    /// begins with it (`29-30`).
    fn marks(&self, verse: &str) -> bool {
        self.is("verse")
            && self.number.as_deref().is_some_and(|number| {
                number == verse
                    || number
                        .split_once('-')
                        .is_some_and(|(first, _)| first == verse)
            })
    }

    /// A paragraph that heads what follows it: a heading, a psalm's title, a
    /// speaker, an acrostic letter, a parallel reference, a blank line.
    fn heads(&self) -> bool {
        const HEADINGS: &[&str] = &[
            "s", "s1", "s2", "s3", "s4", "ms", "ms1", "ms2", "ms3", "mr", "sr", "r", "sp", "qa",
            "d", "cl", "b",
        ];
        self.is("para")
            && self
                .marker
                .as_deref()
                .is_some_and(|marker| HEADINGS.contains(&marker))
    }
}

/// A place in a chapter's content: before child `child` of top-level node
/// `node`, where child 0 is before the node itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    node: usize,
    child: usize,
}

/// Where `text` lies in `within`, which it is a slice of.
fn span(within: &str, text: &str) -> Option<std::ops::Range<usize>> {
    let start = (text.as_ptr() as usize).checked_sub(within.as_ptr() as usize)?;
    (start + text.len() <= within.len()).then_some(start..start + text.len())
}

/// The part of a chapter (its content nodes, a JSON array) that begins at
/// the marker of verse `from` and ends before the marker of verse `until`;
/// a verse not given is the chapter's own start or end. `None` when a verse
/// has no marker where a cut can be made: at the top level or directly in a
/// top-level paragraph (not in a table's cell), or when the two are out of
/// order.
///
/// What is cut keeps the document's own bytes. A paragraph partly inside is
/// kept with the part inside; the chapter node is kept; headings standing
/// just before a verse that begins a paragraph go with that verse. A verse
/// marker never falls inside an alignable unit (`zunit-s`...`zunit-e`) in
/// the documents `data3` builds, so a cut divides no unit.
fn cut(chapter: &str, from: Option<&str>, until: Option<&str>) -> Option<String> {
    let nodes: Vec<&RawValue> = serde_json::from_str(chapter).ok()?;
    let parsed: Vec<Option<Node>> = nodes.iter().map(|node| Node::of(node)).collect();
    let children = |node: usize| -> Option<Vec<&RawValue>> {
        serde_json::from_str(parsed[node].as_ref()?.content?.get()).ok()
    };
    let find = |verse: &str| -> Option<Place> {
        let mut place = parsed.iter().enumerate().find_map(|(at, node)| {
            let node = node.as_ref()?;
            if node.marks(verse) {
                return Some(Place { node: at, child: 0 });
            }
            if !node.is("para") {
                return None;
            }
            let children = children(at)?;
            let child = children.iter().position(|child| {
                child.get().contains("\"verse\"") && Node::of(child).is_some_and(|c| c.marks(verse))
            })?;
            // A verse that begins its paragraph begins it.
            let leads = children[..child]
                .iter()
                .all(|before| before.get().trim_matches(['"', ' ']).is_empty());
            Some(Place {
                node: at,
                child: if leads { 0 } else { child },
            })
        })?;
        while place.child == 0
            && place.node > 0
            && parsed[place.node - 1].as_ref().is_some_and(Node::heads)
        {
            place.node -= 1;
        }
        Some(place)
    };
    let begin = match from {
        Some(verse) => find(verse)?,
        None => Place { node: 0, child: 0 },
    };
    let end = match until {
        Some(verse) => find(verse)?,
        None => Place {
            node: nodes.len(),
            child: 0,
        },
    };
    if begin >= end {
        return None;
    }

    let mut kept: Vec<Cow<str>> = Vec::new();
    if from.is_some() {
        kept.extend(
            parsed[..begin.node]
                .iter()
                .zip(&nodes)
                .filter(|(node, _)| node.as_ref().is_some_and(|node| node.is("chapter")))
                .map(|(_, raw)| Cow::Borrowed(raw.get())),
        );
    }
    for at in begin.node..end.node.saturating_add(1).min(nodes.len()) {
        let first = if at == begin.node { begin.child } else { 0 };
        let last = (at == end.node).then_some(end.child);
        if last == Some(0) {
            break;
        }
        if first == 0 && last.is_none() {
            kept.push(Cow::Borrowed(nodes[at].get()));
            continue;
        }
        // Part of a paragraph: its own text up to its content's `[`, the
        // children kept, and its text from the content's `]`.
        let node = nodes[at].get();
        let content = span(node, parsed[at].as_ref()?.content?.get())?;
        let children = children(at)?;
        let last = last.unwrap_or(children.len());
        let (Some(head), Some(tail)) = (children.get(first), children.get(last.checked_sub(1)?))
        else {
            continue;
        };
        let inside = span(node, head.get())?.start..span(node, tail.get())?.end;
        kept.push(Cow::Owned(format!(
            "{}{}{}",
            &node[..content.start + 1],
            &node[inside],
            &node[content.end - 1..]
        )));
    }
    Some(format!("[{}]", kept.join(",")))
}

#[cfg(test)]
mod tests {
    use super::{cut, usj};

    #[test]
    fn a_chapter_is_wrapped_as_a_usj_document() {
        assert_eq!(
            usj([r#"[{"type":"chapter","number":"2"},{"type":"para","marker":"p"}]"#]),
            r#"{"type":"USJ","version":"3.1","content":[{"type":"chapter","number":"2"},{"type":"para","marker":"p"}]}"#
        );
    }

    #[test]
    fn front_matter_precedes_the_first_chapter() {
        assert_eq!(
            usj([
                r#"[{"type":"book","code":"GEN"}]"#,
                r#"[{"type":"chapter","number":"1"}]"#
            ]),
            r#"{"type":"USJ","version":"3.1","content":[{"type":"book","code":"GEN"},{"type":"chapter","number":"1"}]}"#
        );
        assert_eq!(
            usj(["[]", "[]"]),
            r#"{"type":"USJ","version":"3.1","content":[]}"#
        );
    }

    #[test]
    fn nested_arrays_keep_their_brackets() {
        assert_eq!(
            usj([r#"[{"content":["a",["b"]]}]"#]),
            r#"{"type":"USJ","version":"3.1","content":[{"content":["a",["b"]]}]}"#
        );
    }

    fn verse(number: &str) -> String {
        format!(r#"{{"type":"verse","marker":"v","number":"{number}"}}"#)
    }

    fn word(id: u32, text: &str) -> String {
        format!(r#"{{"type":"char","marker":"w","x-w":"{id}","content":["{text}"]}}"#)
    }

    /// A book of the Antiquities as the Greek has it: one paragraph, its
    /// sections marked inside it, each a unit.
    fn one_paragraph() -> String {
        let mut content = Vec::new();
        for (n, section) in ["arg", "1", "2", "3", "4"].iter().enumerate() {
            content.push(verse(section));
            content.push(format!(
                r#"{{"type":"ms","marker":"zunit-s","sid":"ant.18.{section}"}}"#
            ));
            content.push(word(n as u32, "λόγος"));
            content.push(r#"" ""#.to_string());
            content.push(format!(
                r#"{{"type":"ms","marker":"zunit-e","eid":"ant.18.{section}"}}"#
            ));
        }
        format!(
            r#"[{{"type":"chapter","marker":"c","number":"18"}},{{"type":"para","marker":"p","content":[{}],"x-z":"kept"}}]"#,
            content.join(",")
        )
    }

    fn sections(chapter: &str) -> Vec<String> {
        let nodes: serde_json::Value = serde_json::from_str(chapter).unwrap();
        let mut out = Vec::new();
        fn walk(node: &serde_json::Value, out: &mut Vec<String>) {
            if node["type"] == "verse" {
                out.push(node["number"].as_str().unwrap().to_string());
            }
            if node["type"] == "chapter" {
                out.push(format!("c{}", node["number"].as_str().unwrap()));
            }
            for child in node["content"].as_array().into_iter().flatten() {
                walk(child, out);
            }
        }
        for node in nodes.as_array().unwrap() {
            walk(node, &mut out);
        }
        out
    }

    #[test]
    fn a_part_of_a_paragraph_is_cut_at_its_verse_markers() {
        let chapter = one_paragraph();
        let part = cut(&chapter, Some("2"), Some("4")).unwrap();
        assert_eq!(sections(&part), ["c18", "2", "3"]);
        // The paragraph keeps its own fields, in its own order, and the
        // children kept are the document's bytes.
        assert!(part.starts_with(
            r#"[{"type":"chapter","marker":"c","number":"18"},{"type":"para","marker":"p","content":[{"type":"verse","marker":"v","number":"2"},"#
        ));
        assert!(
            part.ends_with(r#"{"type":"ms","marker":"zunit-e","eid":"ant.18.3"}],"x-z":"kept"}]"#)
        );
        assert!(chapter
            .contains(&part[part.find(r#"{"type":"verse""#).unwrap()..part.rfind("],").unwrap()]));
    }

    #[test]
    fn the_parts_of_a_chapter_put_together_are_the_chapter() {
        let chapter = one_paragraph();
        let parts = [
            cut(&chapter, None, Some("1")).unwrap(),
            cut(&chapter, Some("1"), Some("3")).unwrap(),
            cut(&chapter, Some("3"), None).unwrap(),
        ];
        assert_eq!(sections(&parts[0]), ["c18", "arg"]);
        assert_eq!(sections(&parts[1]), ["c18", "1", "2"]);
        assert_eq!(sections(&parts[2]), ["c18", "3", "4"]);
        let words = |part: &str| part.matches(r#""x-w""#).count();
        assert_eq!(
            parts.iter().map(|part| words(part)).sum::<usize>(),
            words(&chapter)
        );
        // Everything from the start, or to the end, is the chapter itself.
        assert_eq!(cut(&chapter, None, None).unwrap(), chapter);
    }

    #[test]
    fn headings_go_with_the_verse_whose_paragraph_they_head() {
        let chapter = format!(
            r#"[{{"type":"chapter","marker":"c","number":"3"}},{{"type":"para","marker":"s1","content":["Before"]}},{{"type":"para","marker":"p","content":[{},{}," ",{},{}]}},{{"type":"para","marker":"s1","content":["A heading"]}},{{"type":"para","marker":"r","content":["(Ps 1)"]}},{{"type":"para","marker":"q1","content":[{},{}]}},{{"type":"para","marker":"q2","content":[{}]}}]"#,
            verse("1"),
            word(1, "a"),
            verse("2"),
            word(2, "b"),
            verse("3"),
            word(3, "c"),
            word(4, "d"),
        );
        let after = cut(&chapter, Some("3"), None).unwrap();
        assert!(after.contains("A heading") && after.contains("(Ps 1)"));
        assert!(!after.contains("Before"));
        assert_eq!(sections(&after), ["c3", "3"]);
        let before = cut(&chapter, None, Some("3")).unwrap();
        assert!(!before.contains("A heading") && before.contains("Before"));
        assert_eq!(sections(&before), ["c3", "1", "2"]);
        // A verse inside a paragraph splits it; the paragraph is in both parts.
        let second = cut(&chapter, Some("2"), Some("3")).unwrap();
        assert_eq!(
            second,
            format!(
                r#"[{{"type":"chapter","marker":"c","number":"3"}},{{"type":"para","marker":"p","content":[{},{}]}}]"#,
                verse("2"),
                word(2, "b")
            )
        );
    }

    #[test]
    fn a_span_of_verses_is_found_by_its_first_and_not_divided() {
        let chapter = format!(
            r#"[{{"type":"chapter","marker":"c","number":"1"}},{{"type":"para","marker":"p","content":[{},{},{},{},{},{}]}}]"#,
            verse("28"),
            word(1, "a"),
            verse("29-30"),
            word(2, "b"),
            verse("31"),
            word(3, "c"),
        );
        assert_eq!(
            sections(&cut(&chapter, Some("29"), None).unwrap()),
            ["c1", "29-30", "31"]
        );
        assert_eq!(
            sections(&cut(&chapter, None, Some("29")).unwrap()),
            ["c1", "28"]
        );
        assert!(cut(&chapter, None, Some("30")).is_none());
        assert!(cut(&chapter, Some("30"), None).is_none());
    }

    #[test]
    fn lettered_verses_are_verses() {
        let chapter = format!(
            r#"[{{"type":"chapter","marker":"c","number":"1"}},{{"type":"para","marker":"p","content":[{},{},{},{},{},{}]}}]"#,
            verse("1"),
            word(1, "a"),
            verse("1a"),
            word(2, "b"),
            verse("1b"),
            word(3, "c"),
        );
        assert_eq!(
            sections(&cut(&chapter, Some("1a"), Some("1b")).unwrap()),
            ["c1", "1a"]
        );
    }

    #[test]
    fn what_cannot_be_cut_soundly_is_not_cut() {
        let chapter = one_paragraph();
        // No such verse; the two out of order, or the same.
        assert!(cut(&chapter, Some("9"), None).is_none());
        assert!(cut(&chapter, None, Some("9")).is_none());
        assert!(cut(&chapter, Some("3"), Some("2")).is_none());
        assert!(cut(&chapter, Some("3"), Some("3")).is_none());
        // A verse in a table's cell.
        let table = format!(
            r#"[{{"type":"chapter","marker":"c","number":"7"}},{{"type":"para","marker":"p","content":[{},{}]}},{{"type":"table","content":[{{"type":"table:row","marker":"tr","content":[{{"type":"table:cell","marker":"tc1","content":[{},{}]}}]}}]}}]"#,
            verse("1"),
            word(1, "a"),
            verse("2"),
            word(2, "b"),
        );
        assert!(cut(&table, Some("2"), None).is_none());
        assert!(cut(&table, None, Some("2")).is_none());
        assert!(cut("not json", Some("1"), None).is_none());
    }

    #[test]
    fn text_is_kept_as_written() {
        let chapter = format!(
            r#"[{{"type":"chapter","marker":"c","number":"1"}},{{"type":"para","marker":"p","content":[{},"\"quoted\" é ",{},"tail"]}}]"#,
            verse("1"),
            verse("2"),
        );
        assert_eq!(
            cut(&chapter, None, Some("2")).unwrap(),
            format!(
                r#"[{{"type":"chapter","marker":"c","number":"1"}},{{"type":"para","marker":"p","content":[{},"\"quoted\" é "]}}]"#,
                verse("1")
            )
        );
    }
}
