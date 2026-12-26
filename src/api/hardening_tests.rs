//! The limits a request runs under, against the artifacts: what they refuse,
//! and that nothing a reader asks for falls foul of them. Like the doc
//! examples, they need the compiled artifacts and pass vacuously without.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use serde_json::Value;
use tower::ServiceExt;

use super::doc_examples::{app, encode_query, get, skip_for_partial_artifacts};

const TEN_OT_EDITIONS: &str = "bible.bhsa,bible.rahlfs_lxx,bible.bsb,bible.net,bible.jps,bible.brenton,bible.ult,bible.ust,bible.dss.11q5,bible.sp";

fn too_long(body: &Value) -> bool {
    body["error"]
        .as_str()
        .is_some_and(|e| e.contains("too long"))
}

/// Book, chapter and verse of a displayed reference (`PSA 117:1`, `Spec 1.1`),
/// when it has exactly those parts.
fn chapter_and_verse<'a>(reference: &'a str, book: &str) -> Option<(&'a str, &'a str)> {
    let tail = reference.strip_prefix(book)?.trim();
    let mut parts = tail.split([':', '.']);
    let (chapter, verse) = (parts.next()?, parts.next()?);
    parts.next().is_none().then_some((chapter, verse))
}

/// Every edition's largest run of three adjacent chapters, by units, is
/// served whole: whatever a reader can page through three chapters at a time
/// stays under `MAX_PASSAGE_VERSES`. A chapter with sections of its own
/// (Whiston's Josephus) has no three-chapter range to write, so the
/// largest such chapter is asked for whole instead.
#[tokio::test(flavor = "multi_thread")]
async fn every_editions_largest_three_chapters_are_served() {
    let Some(app) = app() else { return };
    let (_, editions) = get(&app, "/v1/editions").await;
    let mut served = 0;
    for edition in editions["editions"].as_array().unwrap() {
        let slug = edition["slug"].as_str().unwrap();
        let (_, structure) = get(&app, &format!("/v1/structure?editions={slug}")).await;
        // (units, first chapter, last chapter, book) of the largest window.
        let mut largest: Option<(u64, String, String, String)> = None;
        let mut whole: Option<(u64, String)> = None;
        for book in structure["books"].as_array().unwrap() {
            let name = book["book"].as_str().unwrap().to_string();
            let chapters = book["chapters"].as_array().unwrap();
            for chapter in chapters {
                let units = chapter["units"].as_u64().unwrap();
                if chapter["children"]
                    .as_array()
                    .is_some_and(|c| !c.is_empty())
                    && whole.as_ref().is_none_or(|(u, _)| units > *u)
                {
                    whole = Some((units, chapter["reference"].as_str().unwrap().to_string()));
                }
            }
            for window in chapters.windows(3.min(chapters.len()).max(1)) {
                let units = window.iter().map(|c| c["units"].as_u64().unwrap()).sum();
                if largest.as_ref().is_none_or(|(u, ..)| units > *u) {
                    let reference = |c: &Value| c["reference"].as_str().unwrap().to_string();
                    largest = Some((
                        units,
                        reference(&window[0]),
                        reference(window.last().unwrap()),
                        name.clone(),
                    ));
                }
            }
        }

        // (editions, passage) to ask for.
        let mut passages: Vec<(String, String)> = Vec::new();
        if let Some((_, reference)) = whole {
            passages.push((slug.to_string(), reference));
        }
        if let Some((_, first, last, book)) = largest {
            // A scroll alone has nothing in most chapters its book lists; read
            // beside the Hebrew, as a reader sees it, its window can be asked for.
            for shown in [slug.to_string(), format!("{slug},bible.bhsa")] {
                let text = |reference: &str| {
                    format!(
                        "/v1/text?{}",
                        encode_query(&format!("ref={reference}&editions={shown}"))
                    )
                };
                let (_, first_text) = get(&app, &text(&first)).await;
                let (_, last_text) = get(&app, &text(&last)).await;
                let start = first_text["range"]["start"]
                    .as_str()
                    .and_then(|r| chapter_and_verse(r, &book));
                let end = last_text["range"]["end"]
                    .as_str()
                    .and_then(|r| chapter_and_verse(r, &book));
                if let (Some((c1, v1)), Some((c2, v2))) = (start, end) {
                    passages.push((shown, format!("{book} {c1}:{v1}-{c2}:{v2}")));
                    break;
                }
            }
        }
        for (shown, passage) in passages {
            let uri = format!(
                "/v1/text?{}",
                encode_query(&format!("ref={passage}&editions={shown}"))
            );
            let (status, body) = get(&app, &uri).await;
            assert!(!too_long(&body), "{shown} {passage} was refused: {body}");
            if status == StatusCode::OK {
                served += 1;
            }
        }
    }
    // Not vacuous: most editions' windows can be written and are served.
    // (At least two thirds as many as there are editions: 79 for 75.)
    let editions = editions["editions"].as_array().unwrap().len();
    assert!(
        served * 3 >= editions * 2,
        "only {served} windows served for {editions} editions"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_largest_passages_a_reader_meets_are_served() {
    let Some(app) = app() else { return };
    for query in [
        format!("ref=PSA 117:1-119:176&editions={TEN_OT_EDITIONS}"),
        "ref=Spec 1:1-3:209&editions=philo.grc,philo.yonge".to_string(),
        "ref=JW 1&editions=josephus.grc,josephus.whiston,josephus.thackeray&scheme=josephus.whiston".to_string(),
    ] {
        let uri = format!("/v1/text?{}", encode_query(&query));
        if skip_for_partial_artifacts(&app, &uri).await {
            continue;
        }
        let (status, body) = get(&app, &uri).await;
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bulk_passage_is_refused_before_it_is_read() {
    let Some(app) = app() else { return };
    let query = format!("ref=PSA 1:1-150:6&editions={TEN_OT_EDITIONS}");
    let uri = format!("/v1/text?{}", encode_query(&query));
    if skip_for_partial_artifacts(&app, &uri).await {
        return;
    }
    let (status, body) = get(&app, &uri).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(too_long(&body), "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("at most 4000"),
        "{body}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_with_too_many_terms_is_refused() {
    let Some(app) = app() else { return };
    let terms: String = (0..17)
        .map(|i| format!("&t.{i}.features.part_of_speech=verb"))
        .collect();
    let (status, body) = get(&app, &format!("/v1/search?editions=bible.sblgnt{terms}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

/// A chapter number of more digits than a `u32` holds names a chapter no book
/// has: not found when read, and nothing when searched within. It was a panic.
#[tokio::test(flavor = "multi_thread")]
async fn a_chapter_number_too_long_to_count_is_not_found() {
    let Some(app) = app() else { return };
    let huge = "99999999999999999999";
    for uri in [
        format!("/v1/text?editions=bible.sblgnt&ref=MAT%20{huge}"),
        format!("/v1/text?editions=bible.sblgnt&ref=MAT%201:1-{huge}:1"),
        format!("/v1/page?edition=bible.sblgnt&ref=MAT%20{huge}"),
    ] {
        let (status, body) = get(&app, &uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {body}");
    }
    let search = "/v1/search?editions=bible.sblgnt&t.0.features.part_of_speech=noun&pageSize=1";
    let (status, body) = get(&app, &format!("{search}&range=MAT%20{huge}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total_results"], 0, "{body}");
    // A range of chapters ending there runs to the end of the book.
    let (status, to_the_end) = get(&app, &format!("{search}&range=MAT%205-{huge}")).await;
    assert_eq!(status, StatusCode::OK, "{to_the_end}");
    let (_, counted) = get(&app, &format!("{search}&range=MAT%205-28")).await;
    assert_eq!(to_the_end["total_results"], counted["total_results"]);
    let (status, body) = get(&app, &format!("{search}&range=MAT%20{huge}-5")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

async fn raw(
    app: &axum::Router,
    uri: &str,
    if_none_match: Option<&str>,
) -> axum::response::Response {
    let mut request = Request::get(uri);
    if let Some(tag) = if_none_match {
        request = request.header(header::IF_NONE_MATCH, tag);
    }
    app.clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn successes_are_cacheable_and_revalidate_failures_are_not() {
    let Some(app) = app() else { return };
    let ok = raw(&app, "/v1/editions", None).await;
    assert_eq!(ok.status(), StatusCode::OK);
    let tag = ok.headers()[header::ETAG].to_str().unwrap().to_string();
    assert!(ok.headers()[header::CACHE_CONTROL]
        .to_str()
        .unwrap()
        .contains("s-maxage"));

    let again = raw(
        &app,
        "/v1/text?ref=JHN%201&editions=bible.sblgnt",
        Some(&tag),
    )
    .await;
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(again.headers()[header::ETAG], tag.as_str());

    let stale = raw(&app, "/v1/editions", Some("W/\"0000000000000000\"")).await;
    assert_eq!(stale.status(), StatusCode::OK);

    let bad = raw(&app, "/v1/text?ref=NOWHERE%201&editions=bible.sblgnt", None).await;
    assert!(bad.status().is_client_error());
    assert_eq!(bad.headers()[header::CACHE_CONTROL], "no-store");
    assert!(bad.headers().get(header::ETAG).is_none());

    let health = raw(&app, "/health", None).await;
    assert!(health.headers().get(header::ETAG).is_none());
}
