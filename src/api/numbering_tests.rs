//! Which text numbers a book, and what a passage none of the texts asked for
//! has is, against the artifacts. Like the doc examples, they need the
//! compiled artifacts and pass vacuously without.

use axum::http::StatusCode;
use serde_json::Value;

use super::doc_examples::{app, get, skip_for_partial_artifacts};

/// One book of a structure answer.
fn book<'a>(structure: &'a Value, token: &str) -> &'a Value {
    structure["books"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["book"] == token)
        .unwrap_or_else(|| panic!("the structure lists no {token}"))
}

fn chapters(book: &Value) -> usize {
    book["chapters"].as_array().unwrap().len()
}

/// A book the base lacks is numbered as the first text asked for that has it
/// numbers it, not by the base's tradition: beside the SBLGNT the Psalms are
/// the LXX's 151, where the English numbering the SBLGNT's tradition would
/// give has 150 and puts "The Lord is my shepherd" at 23, which the LXX reads
/// at 22. A reader then picked Psalm 23 and was shown the LXX's Psalm 22
/// under that number. The books the base has are numbered as ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_book_the_base_lacks_is_numbered_by_the_first_text_that_has_it() {
    let Some(app) = app() else { return };
    let beside_the_lxx = "/v1/structure?editions=bible.sblgnt,bible.rahlfs_lxx";
    let net_first = "/v1/structure?editions=bible.sblgnt,bible.net,bible.rahlfs_lxx";
    let lxx_first = "/v1/structure?editions=bible.sblgnt,bible.rahlfs_lxx,bible.net";
    for uri in [beside_the_lxx, net_first, lxx_first] {
        if skip_for_partial_artifacts(&app, uri).await {
            return;
        }
    }
    let (_, alone) = get(&app, "/v1/structure?editions=bible.sblgnt").await;
    let (_, lxx) = get(&app, "/v1/structure?editions=bible.rahlfs_lxx").await;
    let (_, net) = get(&app, "/v1/structure?editions=bible.net").await;

    let (status, structure) = get(&app, beside_the_lxx).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(book(&structure, "PSA"), book(&lxx, "PSA"));
    assert_eq!(chapters(book(&structure, "PSA")), 151);
    assert_eq!(book(&structure, "MAT"), book(&alone, "MAT"));

    // The order the texts are asked for in decides between two that have the book.
    let (_, structure) = get(&app, net_first).await;
    assert_eq!(book(&structure, "PSA"), book(&net, "PSA"));
    assert_eq!(chapters(book(&structure, "PSA")), 150);
    let (_, structure) = get(&app, lxx_first).await;
    assert_eq!(book(&structure, "PSA"), book(&lxx, "PSA"));
}

/// A verse with lettered parts (the LXX's Exodus 28:29a, Esther 1:1a-s) is a
/// unit of its chapter. Read as a level of its own it made the book
/// two-level, as Whiston's Josephus is, and a chapter grid that offers books
/// above and chapters below then offered nothing to pick.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_scheme_with_a_level_between_book_and_unit_has_sub_chapters() {
    let Some(app) = app() else { return };
    let (_, editions) = get(&app, "/v1/editions").await;
    let mut nested = Vec::new();
    for edition in editions["editions"].as_array().unwrap() {
        let slug = edition["slug"].as_str().unwrap();
        let (_, structure) = get(&app, &format!("/v1/structure?editions={slug}")).await;
        for book in structure["books"].as_array().unwrap() {
            let levels: Vec<bool> = book["chapters"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["children"].as_array().is_some_and(|k| !k.is_empty()))
                .collect();
            // All of a book's chapters hold chapters, or none does.
            assert!(
                levels.iter().all(|&l| l) || !levels.iter().any(|&l| l),
                "{slug}: {} mixes chapters with and without chapters of their own",
                book["book"]
            );
            if levels.first() == Some(&true) {
                nested.push(book["scheme"].as_str().unwrap().to_string());
            }
        }
    }
    nested.sort();
    nested.dedup();
    assert!(
        nested.iter().all(|scheme| scheme.starts_with("josephus.")),
        "two-level books outside Josephus: {nested:?}"
    );
}

/// A passage none of the texts asked for has is not found, whichever numbering
/// names it: naming the LXX's (`scheme`) for a Psalm asked of the SBLGNT found
/// the psalm and answered with a row for each of its verses and nothing in
/// any of them, which a reader was shown as a page of blank lines.
#[tokio::test(flavor = "multi_thread")]
async fn a_passage_no_text_asked_for_has_is_not_found_in_any_numbering() {
    let Some(app) = app() else { return };
    let empty = "/v1/text?editions=bible.sblgnt&ref=PSA%2077&scheme=bible.rahlfs_lxx";
    let unnamed = "/v1/text?editions=bible.sblgnt&ref=PSA%2077";
    let beside =
        "/v1/text?editions=bible.sblgnt,bible.rahlfs_lxx&ref=PSA%2077&scheme=bible.rahlfs_lxx";
    if skip_for_partial_artifacts(&app, beside).await {
        return;
    }
    let (status, body) = get(&app, empty).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "NOT_FOUND");
    assert_eq!(get(&app, unnamed).await.0, StatusCode::NOT_FOUND);
    // With a text that has it beside the one that does not, it is found, and its rows have text.
    let (status, body) = get(&app, beside).await;
    assert_eq!(status, StatusCode::OK);
    let rows = body["rows"].as_array().unwrap();
    assert!(!rows.is_empty());
    assert!(rows.iter().any(|row| !row.as_array().unwrap().is_empty()));
}
