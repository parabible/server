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
    assert!(body.get("verse_chapter").is_none());
    // English Genesis 31:55 is the Hebrew's 32:1. Its chapter by the English
    // count begins at the Hebrew's 31:1, so the page does, and says which
    // chapter the verse is in: two verses of the page are numbered 1.
    let (_, body) = get(
        &app,
        "/v1/page?edition=bible.bhsa&ref=GEN%2031:55&scheme=bible.bsb",
    )
    .await;
    assert_eq!(
        (
            body["reference"].as_str(),
            body["verse"].as_str(),
            body["verse_chapter"].as_str()
        ),
        (Some("GEN 31"), Some("1"), Some("32"))
    );
    // A verse in the page's first chapter needs no saying.
    let (_, body) = get(
        &app,
        "/v1/page?edition=bible.bhsa&ref=GEN%2031:54&scheme=bible.bsb",
    )
    .await;
    assert_eq!(
        (body["verse"].as_str(), body.get("verse_chapter")),
        (Some("54"), None)
    );
}

/// A response's status and body exactly as sent.
async fn get_raw(app: &axum::Router, uri: &str) -> (StatusCode, Vec<u8>) {
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt;
    let response = app
        .clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    (
        status,
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
}

fn page_uri(edition: &str, reference: &str, scheme: Option<&str>) -> String {
    let scheme = scheme.map_or(String::new(), |scheme| format!("&scheme={scheme}"));
    format!(
        "/v1/page?{}",
        encode_query(&format!("edition={edition}&ref={reference}{scheme}"))
    )
}

/// Whether the artifacts have every one of these editions; when they do not
/// (the published sample), a test of them has nothing to check.
async fn have(app: &axum::Router, slugs: &[&str]) -> bool {
    let (_, editions) = get(app, "/v1/editions").await;
    slugs.iter().all(|slug| {
        editions["editions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|edition| edition["slug"] == *slug)
    })
}

/// The verse markers of a USJ tree, in order.
fn verse_markers(node: &Value, out: &mut Vec<String>) {
    if node["type"] == "verse" {
        out.push(node["number"].as_str().unwrap_or_default().to_string());
    }
    for child in node["content"].as_array().into_iter().flatten() {
        verse_markers(child, out);
    }
}

/// Every alignable unit a page opens it also closes, and none twice.
fn units_are_whole(document: &Value, what: &str) {
    fn walk(node: &Value, open: &mut Vec<String>, what: &str) {
        if node["type"] == "ms" && node["marker"] == "zunit-s" {
            open.push(node["sid"].as_str().unwrap().to_string());
        }
        if node["type"] == "ms" && node["marker"] == "zunit-e" {
            let eid = node["eid"].as_str().unwrap();
            assert_eq!(
                open.pop().as_deref(),
                Some(eid),
                "{what}: {eid} closes no unit"
            );
        }
        for child in node["content"].as_array().into_iter().flatten() {
            walk(child, open, what);
        }
    }
    let mut open = Vec::new();
    walk(document, &mut open, what);
    assert!(open.is_empty(), "{what}: {open:?} left open");
}

/// Everything a page holds, in order, but for the paragraphs around it,
/// which a part of a chapter divides: text, words, milestones, notes, and
/// each chapter once however many pages carry its node.
fn holdings(node: &Value, chapter: &mut Option<String>, out: &mut Vec<String>) {
    match node {
        Value::Object(map) if map.get("type").is_some_and(|kind| kind == "para") => {}
        Value::Object(map) if map.get("type").is_some_and(|kind| kind == "chapter") => {
            let number = map["number"].as_str().unwrap().to_string();
            if chapter.as_ref() != Some(&number) {
                out.push(format!("chapter {number}"));
                *chapter = Some(number);
            }
            return;
        }
        Value::Object(map) => {
            let mut shallow = map.clone();
            shallow.remove("content");
            out.push(Value::Object(shallow).to_string());
        }
        other => {
            out.push(other.to_string());
            return;
        }
    }
    for child in node["content"].as_array().into_iter().flatten() {
        holdings(child, chapter, out);
    }
    if node["type"] != "para" && node.get("content").is_some() {
        out.push("/".into());
    }
}

/// The words of the units `/v1/text` gives `edition` in its rows, in order.
fn edition_unit_words(text: &Value, edition: &str) -> Vec<(u64, String)> {
    let mut words = Vec::new();
    for unit in text["rows"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|row| row.as_array().unwrap())
        .filter(|unit| unit["edition"] == edition && unit["type"] != "heading")
    {
        words.extend(
            unit["content_json"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|token| token["t"] == "w")
                .filter_map(|token| {
                    Some((token["id"].as_u64()?, token["txt"].as_str()?.to_string()))
                }),
        );
    }
    words.sort();
    words.dedup();
    words
}

/// In its own numbering every chapter of every edition is served exactly as
/// it was before a page could be part of a chapter: the stored chapter, with
/// its book's front matter before a first chapter, byte for byte, and the
/// same reference, book, chapter and navigation, and nothing else. The
/// expectation is built from `documents.tsv` and `documents.bin` here, not by
/// the server's code.
#[tokio::test(flavor = "multi_thread")]
async fn a_chapter_in_its_own_numbering_is_served_as_stored() {
    use std::io::{Read, Seek, SeekFrom};
    let (Some(app), Some(dir)) = (app(), super::doc_examples::artifact_dir()) else {
        return;
    };
    let listing = std::fs::read_to_string(dir.join("documents.tsv")).unwrap();
    let entries: Vec<Vec<&str>> = listing
        .lines()
        .map(|line| line.split('\t').collect())
        .collect();
    let mut blob = std::fs::File::open(dir.join("documents.bin")).unwrap();
    let mut read = |entry: &[&str]| -> String {
        let (offset, len): (u64, usize) = (entry[3].parse().unwrap(), entry[4].parse().unwrap());
        blob.seek(SeekFrom::Start(offset)).unwrap();
        let mut bytes = vec![0; len];
        blob.read_exact(&mut bytes).unwrap();
        String::from_utf8(bytes).unwrap()
    };
    let inner = |array: &str| -> String {
        let array = array.trim();
        array[1..array.len() - 1].trim().to_string()
    };
    #[derive(serde::Deserialize)]
    struct Document<'a> {
        #[serde(borrow)]
        document: &'a serde_json::value::RawValue,
    }

    let mut served = 0;
    for (at, entry) in entries.iter().enumerate() {
        let [edition, book, label, ..] = entry[..] else {
            panic!("documents.tsv line {} is malformed", at + 1)
        };
        if label.is_empty() {
            continue;
        }
        let of_edition = |other: &&Vec<&str>| other[0] == edition;
        let front = at
            .checked_sub(1)
            .and_then(|before| entries.get(before))
            .filter(of_edition)
            .filter(|before| before[2].is_empty() && before[1] == book);
        let name = |other: &Vec<&str>| format!("{} {}", other[1], other[2]);
        let prev = entries[..at]
            .iter()
            .rev()
            .take_while(of_edition)
            .find(|other| !other[2].is_empty())
            .map(name);
        let next = entries[at + 1..]
            .iter()
            .take_while(of_edition)
            .find(|other| !other[2].is_empty())
            .map(name);
        let parts: Vec<String> = front
            .map(|front| read(front))
            .into_iter()
            .chain([read(entry)])
            .map(|array| inner(&array))
            .filter(|part| !part.is_empty())
            .collect();
        let document = format!(
            r#"{{"type":"USJ","version":"3.1","content":[{}]}}"#,
            parts.join(",")
        );

        let reference = format!("{book} {label}");
        let (status, body) = get_raw(&app, &page_uri(edition, &reference, None)).await;
        assert_eq!(status, StatusCode::OK, "{edition} {reference}");
        let page: Document = serde_json::from_slice(&body).unwrap();
        assert!(
            page.document.get() == document,
            "{edition} {reference}: the document is not the stored chapter"
        );
        let mut fields: Value = serde_json::from_slice(&body).unwrap();
        fields.as_object_mut().unwrap().remove("document");
        let mut navigation = serde_json::Map::new();
        for (key, value) in [("prev", prev), ("next", next)] {
            if let Some(value) = value {
                navigation.insert(key.into(), value.into());
            }
        }
        assert_eq!(
            fields,
            serde_json::json!({
                "edition": edition,
                "reference": reference,
                "book": book,
                "chapter": label,
                "navigation": navigation,
            }),
            "{edition} {reference}"
        );
        served += 1;
    }
    if served > 0 {
        println!("{served} chapters served as stored");
    }
}

/// A chapter of another numbering that is one whole chapter of the
/// edition's is that chapter, byte for byte; part of one is the part.
#[tokio::test]
async fn a_chapter_of_another_numbering_is_the_editions_text_of_it() {
    let Some(app) = app() else { return };
    if !have(&app, &["bible.net", "bible.bsb", "bible.bhsa"]).await {
        return;
    }
    let (_, own) = get_raw(&app, &page_uri("bible.net", "PSA 23", None)).await;
    let (status, by_bsb) = get_raw(&app, &page_uri("bible.net", "PSA 23", Some("bible.bsb"))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        own == by_bsb,
        "the NET's Psalm 23 by the BSB's count is not its own"
    );

    // The English Malachi 4 is the Hebrew's 3:19-24.
    let (status, page) = get(&app, &page_uri("bible.bhsa", "MAL 4", Some("bible.bsb"))).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(
        (
            page["reference"].as_str(),
            page["from_verse"].as_str(),
            page["navigation"]["prev"].as_str()
        ),
        (Some("MAL 3"), Some("19"), Some("MAL 3"))
    );
    assert!(page.get("to_verse").is_none() && page.get("verse").is_none());
    let mut verses = Vec::new();
    verse_markers(&page["document"], &mut verses);
    assert_eq!(verses, ["19", "20", "21", "22", "23", "24"]);
    units_are_whole(&page["document"], "bible.bhsa MAL 4");
    // A verse in it is the same page, and says which verse was meant.
    let (_, verse) = get(&app, &page_uri("bible.bhsa", "MAL 4:2", Some("bible.bsb"))).await;
    assert_eq!(verse["verse"], "20");
    assert_eq!(verse["document"], page["document"]);
}

/// Whiston's `Ant 18.3` is the Greek's sections 55-84 of book 18 (it has no
/// 63-64), as `/v1/text` aligns them: those sections and their words, and
/// nothing else of the book.
#[tokio::test]
async fn a_whiston_chapter_of_the_antiquities_is_part_of_a_greek_book() {
    let Some(app) = app() else { return };
    if !have(&app, &["josephus.grc", "josephus.whiston"]).await {
        return;
    }
    let (status, page) = get(
        &app,
        &page_uri("josephus.grc", "Ant 18.3", Some("josephus.whiston")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(
        (
            page["reference"].as_str(),
            page["chapter"].as_str(),
            page["from_verse"].as_str(),
            page["to_verse"].as_str(),
        ),
        (Some("Ant 18"), Some("18"), Some("55"), Some("84"))
    );
    // The reference names a chapter of Whiston's, not a verse.
    assert!(page.get("verse").is_none() && page.get("chapters").is_none());
    assert_eq!(page["document"]["content"][0]["type"], "chapter");

    let query = encode_query("editions=josephus.whiston,josephus.grc&ref=Ant 18.3");
    let (_, text) = get(&app, &format!("/v1/text?{query}")).await;
    let mut aligned: Vec<String> = text["rows"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|row| row.as_array().unwrap())
        .filter(|unit| unit["edition"] == "josephus.grc")
        .map(|unit| unit["display_ref"][2].as_str().unwrap().to_string())
        .collect();
    aligned.dedup();
    let mut sections = Vec::new();
    verse_markers(&page["document"], &mut sections);
    assert_eq!(sections, aligned);
    assert_eq!(
        (
            sections.first().map(String::as_str),
            sections.last().map(String::as_str)
        ),
        (Some("55"), Some("84"))
    );
    let mut words = Vec::new();
    document_words(&page["document"], &mut words);
    assert_eq!(words, edition_unit_words(&text, "josephus.grc"));
    units_are_whole(&page["document"], "Ant 18.3");
}

/// Whiston's `Life 12` is the Greek's sections 62-67, and each of those is a
/// chapter of the Greek's document: the page is all six.
#[tokio::test]
async fn a_whiston_chapter_of_the_life_is_several_greek_chapters() {
    let Some(app) = app() else { return };
    if !have(&app, &["josephus.grc", "josephus.whiston"]).await {
        return;
    }
    let (status, page) = get(
        &app,
        &page_uri("josephus.grc", "Life 12", Some("josephus.whiston")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let chapters: Vec<String> = (62..=67).map(|n| format!("Life {n}")).collect();
    assert_eq!(page["chapters"], serde_json::json!(chapters));
    assert_eq!(
        (
            page["reference"].as_str(),
            page["navigation"]["prev"].as_str(),
            page["navigation"]["next"].as_str()
        ),
        (Some("Life 62"), Some("Life 61"), Some("Life 68"))
    );
    assert!(page.get("from_verse").is_none() && page.get("to_verse").is_none());
    let numbers: Vec<&str> = page["document"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|node| node["type"] == "chapter")
        .map(|node| node["number"].as_str().unwrap())
        .collect();
    assert_eq!(numbers, ["62", "63", "64", "65", "66", "67"]);

    let query = encode_query("editions=josephus.whiston,josephus.grc&ref=Life 12");
    let (_, text) = get(&app, &format!("/v1/text?{query}")).await;
    let mut words = Vec::new();
    document_words(&page["document"], &mut words);
    assert_eq!(words, edition_unit_words(&text, "josephus.grc"));
}

/// Read chapter after chapter by Whiston's numbering, the Greek Josephus is
/// read once through: in every work, Whiston's chapters in order hold all
/// the Greek's text, words, sections, milestones and chapters, each once and
/// in order, as the Greek's own chapters do. Text Whiston has nothing of
/// (the argument heading each book of the Antiquities) goes with what
/// follows it.
#[tokio::test(flavor = "multi_thread")]
async fn whistons_chapters_read_the_greek_through_once() {
    let Some(app) = app() else { return };
    if !have(&app, &["josephus.grc", "josephus.whiston"]).await {
        return;
    }
    // Whiston's chapters, as the apps read them: a chapter of the Life is a
    // chapter of /v1/structure, one of the Antiquities or the War a level
    // below (`Ant 18.3`, whose sections are `Ant 18.3.1`...).
    let (_, structure) = get(&app, "/v1/structure?editions=josephus.whiston").await;
    let mut whiston: Vec<String> = Vec::new();
    for listed in structure["books"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|book| book["chapters"].as_array().unwrap())
        .map(|chapter| chapter["reference"].as_str().unwrap())
    {
        let query = encode_query(&format!("editions=josephus.whiston&ref={listed}"));
        let (_, text) = get(&app, &format!("/v1/text?{query}")).await;
        let mut below: Vec<String> = text["rows"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|row| row.as_array().unwrap())
            .filter(|unit| unit["type"] != "heading")
            .filter_map(|unit| {
                let label = unit["display_ref"].as_array()?;
                (label.len() >= 4).then(|| {
                    format!(
                        "{} {}.{}",
                        label[0].as_str().unwrap(),
                        label[1].as_str().unwrap(),
                        label[2].as_str().unwrap()
                    )
                })
            })
            .collect();
        below.dedup();
        if below.is_empty() {
            whiston.push(listed.to_string());
        } else {
            whiston.extend(below);
        }
    }

    let mut read: std::collections::BTreeMap<String, (Option<String>, Vec<String>)> =
        Default::default();
    let mut parts = 0;
    for reference in &whiston {
        let (status, page) = get(
            &app,
            &page_uri("josephus.grc", reference, Some("josephus.whiston")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "Whiston's {reference}: {page}");
        units_are_whole(&page["document"], reference);
        parts += usize::from(page.get("from_verse").is_some() || page.get("to_verse").is_some());
        let (chapter, held) = read
            .entry(page["book"].as_str().unwrap().to_string())
            .or_default();
        for node in page["document"]["content"].as_array().unwrap() {
            holdings(node, chapter, held);
        }
    }
    let mut own: std::collections::BTreeMap<String, (Option<String>, Vec<String>)> =
        Default::default();
    for (_, page) in chain(&app, "josephus.grc", "Ant 1").await {
        let (chapter, held) = own
            .entry(page["book"].as_str().unwrap().to_string())
            .or_default();
        for node in page["document"]["content"].as_array().unwrap() {
            holdings(node, chapter, held);
        }
    }
    assert_eq!(
        read.keys().collect::<Vec<_>>(),
        own.keys().collect::<Vec<_>>()
    );
    for (book, (_, held)) in &own {
        let by_whiston = &read[book].1;
        if let Some(at) = held.iter().zip(by_whiston).position(|(a, b)| a != b) {
            panic!(
                "{book}: read by Whiston's chapters, the Greek differs at item {at}: {} where it has {}",
                by_whiston[at], held[at]
            );
        }
        assert_eq!(
            by_whiston.len(),
            held.len(),
            "{book}: read by Whiston's chapters, the Greek is {} items, not {}",
            by_whiston.len(),
            held.len()
        );
    }
    println!(
        "{} of Whiston's chapters read the Greek through once ({parts} of them parts of a Greek chapter)",
        whiston.len()
    );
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
