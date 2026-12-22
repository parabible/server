//! What `/v1/editions` says of each edition, against the artifacts. Like the
//! doc examples, they need the compiled artifacts and pass vacuously without.

use std::collections::BTreeSet;

use super::doc_examples::{app, artifact_dir, get, partial_artifacts};
use crate::models::reference::lookup_book_by_reference_token;

/// The books an edition lists are the books it can be read in, no more and
/// no fewer: the ones its navigation has chapters for, under the same names.
/// A client decides by this list which of the texts shown have the book
/// being read, so a book missing from it hides a text that is there, and a
/// book too many shows an empty one.
#[tokio::test(flavor = "multi_thread")]
async fn an_editions_books_are_the_books_it_has_chapters_for() {
    let Some(app) = app() else { return };
    let (_, editions) = get(&app, "/v1/editions").await;
    let editions = editions["editions"].as_array().unwrap();
    assert!(!editions.is_empty());
    for edition in editions {
        let slug = edition["slug"].as_str().unwrap();
        let listed: Vec<&str> = edition["books"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|book| book.as_str())
            .collect();
        assert!(!listed.is_empty(), "{slug} lists no books");
        let distinct: BTreeSet<&str> = listed.iter().copied().collect();
        assert_eq!(
            distinct.len(),
            listed.len(),
            "{slug} lists a book twice: {listed:?}"
        );

        let (_, structure) = get(&app, &format!("/v1/structure?editions={slug}")).await;
        let navigable: BTreeSet<&str> = structure["books"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|book| book["book"].as_str())
            .collect();
        assert_eq!(
            distinct, navigable,
            "{slug}: books listed against books with chapters"
        );
    }
}

/// A book goes by one name: the token the data's references use for it is
/// the abbreviation the book table here gives it, so `/v1/corpora`,
/// `/v1/structure`, an edition's `books` and the first part of every
/// `display_ref` say the same thing, which is also what the clients' own
/// book tables are keyed by. The data (data3's `lib/work_ids.py`) decides the
/// name; a book renamed there and not in `src/data/books.json`, or artifacts
/// built before a renaming, fail here. Read off the artifacts' reference
/// dictionary itself: what the API says is already put through the table.
#[test]
fn a_book_goes_by_the_name_its_references_use() {
    let Some(dir) = artifact_dir() else { return };
    let references = std::fs::read_to_string(dir.join("refs.txt")).unwrap();
    let named: BTreeSet<&str> = references
        .lines()
        .filter_map(|line| line.split('|').next())
        .filter(|token| !token.is_empty())
        .collect();
    // Not vacuous. A full build names well over a hundred (every corpus);
    // a partial one (`partial_artifacts`) only has to name some.
    let floor = if partial_artifacts() { 0 } else { 100 };
    assert!(
        named.len() > floor,
        "the reference dictionary names {} books",
        named.len()
    );
    let mut misnamed = Vec::new();
    for token in named {
        let book = lookup_book_by_reference_token(token)
            .unwrap_or_else(|| panic!("no book answers to {token}"));
        if book.abbrev != token {
            misnamed.push(format!("{token} (the table's {})", book.abbrev));
        }
    }
    assert!(
        misnamed.is_empty(),
        "the artifacts name books otherwise than the book table: {}",
        misnamed.join(", ")
    );
}
