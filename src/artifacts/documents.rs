//! Documents, mapped: an edition as its own text, by chapter.
//!
//! The parallel view is built from alignable units, which are cut wherever any
//! edition divides its text. A reader of one edition wants that edition as it
//! is: its paragraphs and poetry, its headings, its notes. `data3` keeps each
//! edition as a USJ document (the JSON form of USFM) and stores it by chapter;
//! serving a chapter is one map probe and one contiguous read, handed through
//! without parsing.
//!
//! Layout is written by `data3/compile/src/documents.rs`; this only has to
//! agree. `documents.tsv` lists the chapters in reading order within each
//! edition, `edition \t book \t chapter \t offset \t len`, and a line with an
//! empty chapter is what precedes a book's first chapter.

use std::fs::File;
use std::path::Path;

use memmap2::Mmap;

use crate::collections::HashMap;
use crate::error::AppError;

#[derive(Debug, Clone)]
pub struct Chapter {
    pub book: String,
    /// The chapter's label; empty for what precedes a book's first chapter.
    pub chapter: String,
    offset: usize,
    len: usize,
}

#[derive(Default)]
pub struct DocumentIndex {
    /// Absent when no edition has a document: an empty file cannot be mapped.
    blob: Option<Mmap>,
    /// edition -> its chapters, in reading order.
    editions: HashMap<String, Vec<Chapter>>,
    /// (edition, book, chapter) -> position among the edition's chapters.
    positions: HashMap<(String, String, String), usize>,
}

impl DocumentIndex {
    pub fn open(dir: &Path) -> Result<Self, AppError> {
        let unreadable = |path: &Path, err: std::io::Error| {
            AppError::Internal(format!("artifact {} unreadable: {err}", path.display()))
        };
        let index_path = dir.join("documents.tsv");
        let listing =
            std::fs::read_to_string(&index_path).map_err(|err| unreadable(&index_path, err))?;
        let blob_path = dir.join("documents.bin");
        let blob_file = File::open(&blob_path).map_err(|err| unreadable(&blob_path, err))?;
        let blob_len = blob_file
            .metadata()
            .map_err(|err| unreadable(&blob_path, err))?
            .len() as usize;
        // Safety: artifacts are immutable once published; deploys swap the directory.
        let blob = (blob_len > 0)
            .then(|| unsafe { Mmap::map(&blob_file) })
            .transpose()
            .map_err(|err| {
                AppError::Internal(format!("mmap {} failed: {err}", blob_path.display()))
            })?;

        let mut index = Self {
            blob,
            ..Self::default()
        };
        for (number, line) in listing.lines().enumerate() {
            let malformed =
                || AppError::Internal(format!("documents.tsv line {} is malformed", number + 1));
            let fields: Vec<&str> = line.split('\t').collect();
            let [edition, book, chapter, offset, len] = fields[..] else {
                return Err(malformed());
            };
            let offset: usize = offset.parse().map_err(|_| malformed())?;
            let len: usize = len.parse().map_err(|_| malformed())?;
            if offset + len > blob_len {
                return Err(AppError::Internal(format!(
                    "documents.tsv line {} points past the end of documents.bin",
                    number + 1
                )));
            }
            let chapters = index.editions.entry(edition.to_string()).or_default();
            index.positions.insert(
                (edition.to_string(), book.to_string(), chapter.to_string()),
                chapters.len(),
            );
            chapters.push(Chapter {
                book: book.to_string(),
                chapter: chapter.to_string(),
                offset,
                len,
            });
        }
        Ok(index)
    }

    /// Whether an edition can be read as a document.
    pub fn has(&self, edition: &str) -> bool {
        self.editions.contains_key(edition)
    }

    pub fn chapter_count(&self) -> usize {
        self.positions.len()
    }

    /// Where a chapter sits among its edition's.
    pub fn position(&self, edition: &str, book: &str, chapter: &str) -> Option<usize> {
        self.positions
            .get(&(edition.to_string(), book.to_string(), chapter.to_string()))
            .copied()
    }

    pub fn chapter(&self, edition: &str, position: usize) -> Option<&Chapter> {
        self.editions.get(edition)?.get(position)
    }

    /// A chapter's USJ content nodes, as the JSON array the builder wrote.
    pub fn content(&self, chapter: &Chapter) -> &str {
        self.blob
            .as_ref()
            .and_then(|blob| blob.get(chapter.offset..chapter.offset + chapter.len))
            // Written from Rust `String`s, so valid UTF-8; a corrupt artifact
            // yields an empty chapter rather than a panic.
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .unwrap_or("[]")
    }

    /// What precedes a book's first chapter, when `position` is that chapter:
    /// the book's titles and introduction are read with it.
    pub fn front_matter(&self, edition: &str, position: usize) -> Option<&Chapter> {
        let before = self.chapter(edition, position.checked_sub(1)?)?;
        let here = self.chapter(edition, position)?;
        (before.chapter.is_empty() && before.book == here.book).then_some(before)
    }

    /// The chapter read before or after this one, across books.
    pub fn neighbour(&self, edition: &str, position: usize, backwards: bool) -> Option<&Chapter> {
        let chapters = self.editions.get(edition)?;
        let mut at = position;
        loop {
            at = if backwards {
                at.checked_sub(1)?
            } else {
                at + 1
            };
            let chapter = chapters.get(at)?;
            if !chapter.chapter.is_empty() {
                return Some(chapter);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(dir: &Path, chapters: &[(&str, &str, &str, &str)]) -> DocumentIndex {
        let (mut listing, mut blob) = (String::new(), String::new());
        for (edition, book, chapter, content) in chapters {
            listing.push_str(&format!(
                "{edition}\t{book}\t{chapter}\t{}\t{}\n",
                blob.len(),
                content.len()
            ));
            blob.push_str(content);
        }
        std::fs::write(dir.join("documents.tsv"), listing).unwrap();
        std::fs::write(dir.join("documents.bin"), blob).unwrap();
        DocumentIndex::open(dir).unwrap()
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pb3-documents-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_chapter_is_found_by_its_edition_book_and_label() {
        let dir = scratch("found");
        let index = index(
            &dir,
            &[
                ("e", "GEN", "", "[0]"),
                ("e", "GEN", "1", "[1]"),
                ("e", "GEN", "2", "[2]"),
                ("f", "GEN", "1", "[9]"),
            ],
        );
        let position = index.position("e", "GEN", "2").unwrap();
        assert_eq!(index.content(index.chapter("e", position).unwrap()), "[2]");
        assert_eq!(
            index.content(
                index
                    .chapter("f", index.position("f", "GEN", "1").unwrap())
                    .unwrap()
            ),
            "[9]"
        );
        assert!(index.position("e", "EXO", "1").is_none());
        assert!(index.has("e") && !index.has("g"));
    }

    #[test]
    fn a_books_first_chapter_brings_what_precedes_it_and_no_other_does() {
        let dir = scratch("front");
        let index = index(
            &dir,
            &[
                ("e", "GEN", "", "[0]"),
                ("e", "GEN", "1", "[1]"),
                ("e", "GEN", "2", "[2]"),
            ],
        );
        assert_eq!(index.content(index.front_matter("e", 1).unwrap()), "[0]");
        assert!(index.front_matter("e", 2).is_none());
        assert!(index.front_matter("e", 0).is_none());
    }

    #[test]
    fn neighbours_cross_books_and_skip_front_matter() {
        let dir = scratch("neighbours");
        let index = index(
            &dir,
            &[
                ("e", "GEN", "", "[]"),
                ("e", "GEN", "50", "[]"),
                ("e", "EXO", "", "[]"),
                ("e", "EXO", "1", "[]"),
            ],
        );
        let next = index.neighbour("e", 1, false).unwrap();
        assert_eq!((next.book.as_str(), next.chapter.as_str()), ("EXO", "1"));
        let previous = index.neighbour("e", 3, true).unwrap();
        assert_eq!(
            (previous.book.as_str(), previous.chapter.as_str()),
            ("GEN", "50")
        );
        assert!(index.neighbour("e", 1, true).is_none());
        assert!(index.neighbour("e", 3, false).is_none());
    }

    #[test]
    fn no_documents_at_all_is_an_empty_index_not_an_error() {
        let dir = scratch("empty");
        let index = index(&dir, &[]);
        assert!(!index.has("e"));
        assert_eq!(index.chapter_count(), 0);
    }
}
