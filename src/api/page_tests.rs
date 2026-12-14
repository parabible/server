//! The reading text against the artifacts: every chapter of every edition
//! that has a document is served, the chapters chain from first to last, and
//! a word is the same word here as in the parallel view. Like the doc
//! examples, they need the compiled artifacts and pass vacuously without.

use axum::http::StatusCode;
use serde_json::Value;

use super::doc_examples::{app, encode_query, get};

/// The words of a USJ tree, in order, as (token id, text). A word that runs
/// across character markup is stamped piece by piece under one id; the pieces
/// are one word.
fn document_words(node: &Value, words: &mut Vec<(u64, String)>) {
    if node["type"] == "note" {
        return;
    }
    if node["type"] == "char" && node["marker"] == "w" {
        if let Some(id) = node["x-w"].as_str().and_then(|id| id.parse::<u64>().ok()) {
            let text: String = node["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            match words.last_mut() {
                Some((last, whole)) if *last == id => whole.push_str(&text),
                _ => words.push((id, text)),
            }
            return;
        }
    }
    for child in node["content"].as_array().into_iter().flatten() {
        document_words(child, words);
    }
}

/// The words of unit HTML, in order: `<span data-w="id" ...>text</span>`.
fn unit_words(html: &str, words: &mut Vec<(u64, String)>) {
    let mut rest = html;
    while let Some(at) = rest.find("data-w=\"") {
        rest = &rest[at + 8..];
        let Some(end) = rest.find('"') else { break };
        let Ok(id) = rest[..end].parse::<u64>() else {
            continue;
        };
        let Some(open) = rest.find('>') else { break };
        let Some(close) = rest[open..].find('<') else {
            break;
        };
        words.push((id, rest[open + 1..open + close].to_string()));
        rest = &rest[open + close..];
    }
}

fn editions_with_documents(editions: &Value) -> Vec<String> {
    editions["editions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|edition| edition["has_page"] == true)
        .map(|edition| edition["slug"].as_str().unwrap().to_string())
        .collect()
}

/// One chapter of an edition's document, by its reference there.
async fn chapter(app: &axum::Router, slug: &str, reference: &str) -> (StatusCode, Value) {
    get(
        app,
        &format!(
            "/v1/page?{}",
            encode_query(&format!("edition={slug}&ref={reference}"))
        ),
    )
    .await
}

/// Every chapter of an edition's document, in reading order: found from any
/// one of them by walking `prev` to the first and `next` to the last. Along
/// the way each chapter must answer under the reference it was asked by, name
/// the chapter it was reached from as its `prev`, and come up once.
async fn chain(app: &axum::Router, slug: &str, entry: &str) -> Vec<(String, Value)> {
    let mut first = entry.to_string();
    let mut steps = 0;
    loop {
        let (status, body) = chapter(app, slug, &first).await;
        assert_eq!(status, StatusCode::OK, "{slug} {first}: {body}");
        match body["navigation"]["prev"].as_str() {
            Some(prev) => first = prev.to_string(),
            None => break,
        }
        steps += 1;
        assert!(
            steps < 20_000,
            "{slug}: the chapters before {entry} do not begin"
        );
    }
    let mut chapters: Vec<(String, Value)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut at = Some(first);
    while let Some(reference) = at {
        let (status, body) = chapter(app, slug, &reference).await;
        assert_eq!(status, StatusCode::OK, "{slug} {reference}: {body}");
        assert_eq!(
            body["reference"],
            reference.as_str(),
            "{slug}: {reference} answered with another chapter"
        );
        assert_eq!(
            body["navigation"]["prev"].as_str(),
            chapters.last().map(|(previous, _)| previous.as_str()),
            "{slug} {reference}: prev"
        );
        assert_eq!(body["document"]["type"], "USJ", "{slug} {reference}");
        assert!(
            seen.insert(reference.clone()),
            "{slug}: {reference} comes round again"
        );
        at = body["navigation"]["next"].as_str().map(str::to_string);
        chapters.push((reference, body));
    }
    chapters
}

/// Somewhere to enter an edition's document: a chapter `/v1/structure` lists
/// for it that the document has (a fragmentary witness is listed chapters it
/// has nothing of).
async fn entry(app: &axum::Router, slug: &str) -> (String, Vec<String>) {
    let (_, structure) = get(app, &format!("/v1/structure?editions={slug}")).await;
    let listed: Vec<String> = structure["books"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|book| book["chapters"].as_array().unwrap().iter())
        .map(|chapter| chapter["reference"].as_str().unwrap().to_string())
        .collect();
    for reference in &listed {
        if chapter(app, slug, reference).await.0 == StatusCode::OK {
            return (reference.clone(), listed);
        }
    }
    panic!("{slug} has a document but none of the chapters its structure lists");
}

/// An edition's chapters chain from first to last without a break or a loop,
/// each served under its own reference; and the document lacks no chapter
/// the edition has text for: whatever `/v1/structure` lists and `/v1/text`
/// can serve is in the chain.
#[tokio::test(flavor = "multi_thread")]
async fn every_chapter_is_served_and_the_chapters_chain() {
    let Some(app) = app() else { return };
    let (_, editions) = get(&app, "/v1/editions").await;
    for slug in editions_with_documents(&editions) {
        let (start, listed) = entry(&app, &slug).await;
        let chain = chain(&app, &slug, &start).await;
        // Every book the edition has a page of is a book of its structure, under the name its references give it.
        let listed_books: std::collections::HashSet<&str> = listed
            .iter()
            .filter_map(|reference| reference.rsplit_once(' '))
            .map(|(book, _)| book)
            .collect();
        for (reference, body) in &chain {
            assert!(
                listed_books.contains(body["book"].as_str().unwrap()),
                "{slug}: {reference} is of a book /v1/structure does not list"
            );
        }
        let chapters: std::collections::HashSet<String> =
            chain.into_iter().map(|(reference, _)| reference).collect();
        for reference in listed {
            if chapters.contains(&reference) {
                continue;
            }
            let query = encode_query(&format!("editions={slug}&ref={reference}"));
            let (status, _) = get(&app, &format!("/v1/text?{query}")).await;
            assert_eq!(
                status,
                StatusCode::NOT_FOUND,
                "{slug} has text for {reference} that its document lacks"
            );
        }
    }
}

/// The words a chapter's document holds are the words of its units in
/// `/v1/text`, id for id and letter for letter, in the edition's own order:
/// whatever a reader can point at in one view is the same thing in the other.
#[tokio::test(flavor = "multi_thread")]
async fn a_documents_words_are_its_units_words() {
    let Some(app) = app() else { return };
    let (_, editions) = get(&app, "/v1/editions").await;
    let mut compared = 0;
    for slug in editions_with_documents(&editions) {
        let (start, _) = entry(&app, &slug).await;
        for (reference, document) in chain(&app, &slug, &start).await {
            let mut in_document = Vec::new();
            document_words(&document["document"], &mut in_document);

            let query = encode_query(&format!("editions={slug}&ref={reference}"));
            let (status, text) = get(&app, &format!("/v1/text?{query}")).await;
            assert_eq!(status, StatusCode::OK, "{slug} {reference}: {text}");
            let mut in_units = Vec::new();
            for unit in text["rows"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|row| row.as_array().unwrap())
            {
                if unit["type"] == "heading" {
                    continue;
                }
                // A word-level edition's units are token lists; a translation's are markup.
                match unit["content_json"].as_array() {
                    Some(tokens) => {
                        in_units.extend(tokens.iter().filter(|token| token["t"] == "w").filter_map(
                            |token| {
                                Some((token["id"].as_u64()?, token["txt"].as_str()?.to_string()))
                            },
                        ))
                    }
                    None => unit_words(unit["content_html"].as_str().unwrap_or(""), &mut in_units),
                }
            }
            assert!(
                !in_document.is_empty(),
                "{slug} {reference}: the document has no words"
            );
            // The document reads in the edition's own order, which is the order its words are
            // numbered in; the rows come in the order of the reader's tradition, which for a
            // witness that has a chapter in two places (a scroll's Psalm 118) is another.
            assert!(
                in_document.windows(2).all(|pair| pair[0].0 < pair[1].0),
                "{slug} {reference}: the document is out of the edition's order"
            );
            in_units.sort();
            in_units.dedup();
            assert_eq!(
                in_document, in_units,
                "{slug} {reference}: the document and the units disagree"
            );
            compared += in_document.len();
        }
    }
    if compared > 0 {
        println!("{compared} words agree between the documents and the units");
    }
}

/// A reference written in another edition's numbering finds the chapter that
/// holds the same text, and says which verse of the document's was meant.
#[tokio::test]
async fn a_reference_in_another_numbering_finds_the_same_text() {
    let Some(app) = app() else { return };
    let (_, editions) = get(&app, "/v1/editions").await;
    let has = |slug: &str| editions_with_documents(&editions).iter().any(|s| s == slug);
    if !(has("bible.rahlfs_lxx") && has("bible.bhsa") && has("bible.bsb")) {
        return;
    }
    // Psalm 23 by the English count is the Septuagint's 22.
    let (status, body) = get(
        &app,
        "/v1/page?edition=bible.rahlfs_lxx&ref=PSA%2023&scheme=bible.bsb",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["reference"], "PSA 22");
    assert!(body.get("verse").is_none());
    // English Psalm 51:1 is the Hebrew's 51:3: its first two verses are the title.
    let (_, body) = get(
        &app,
        "/v1/page?edition=bible.bhsa&ref=PSA%2051:1&scheme=bible.bsb",
    )
    .await;
    assert_eq!(
        (body["reference"].as_str(), body["verse"].as_str()),
        (Some("PSA 51"), Some("3"))
    );
    let (_, body) = get(
        &app,
        "/v1/page?edition=bible.bhsa&ref=PSA%2051:1-4&scheme=bible.bsb",
    )
    .await;
    assert_eq!(
        (body["verse"].as_str(), body["through"].as_str()),
        (Some("3"), Some("6"))
    );
    // In its own numbering a verse is itself.
    let (_, body) = get(&app, "/v1/page?edition=bible.bhsa&ref=PSA%2051:3").await;
    assert_eq!(body["verse"], "3");
}

#[tokio::test]
async fn an_edition_without_a_document_says_so() {
    let Some(app) = app() else { return };
    let (_, editions) = get(&app, "/v1/editions").await;
    let Some(without) = editions["editions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|edition| edition["has_page"] != true)
        .and_then(|edition| edition["slug"].as_str())
    else {
        return;
    };
    let (status, body) = get(&app, &format!("/v1/page?edition={without}&ref=GEN%201")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("has_page"),
        "{body}"
    );

    let (status, _) = get(&app, "/v1/page?edition=bible.bsb,bible.net&ref=GEN%201").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
