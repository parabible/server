//! A lexeme profile is a function of its request and the artifacts: the
//! same request answers the same way on every request and after a restart.
//! Cloudflare keeps a profile for a day, and the searches its figures name
//! must find what it says, so a tie left to a hash map's iteration order is
//! a bug even when either answer would do.
//!
//! In tests every hash map is seeded at random (`crate::collections`), so
//! two states opened side by side iterate differently; asking each for the
//! same profiles, in opposite orders so no cache's contents depend on which
//! came first, exposes any ranking that does not break its ties.

use std::sync::Arc;

use axum::http::StatusCode;
use axum::Router;
use serde_json::Value;

use super::doc_examples::{artifact_dir, encode_query, get};
use super::routes::create_router;
use super::state::AppState;

/// Words with many tied counts: the commonest of each language, verbs with
/// many renderings, and a function word.
const LEXEMES: &[&str] = &[
    "καί",
    "αὐτός",
    "θεός",
    "λέγω",
    "ὁράω",
    "λόγος",
    "πίστις",
    "אֲשֶׁר",
    "יְהוָה",
    "אָמַר",
    "עָשָׂה",
    "דָּבָר",
];

fn paths(lexeme: &str) -> Vec<String> {
    let encoded = |query: &str| format!("/v1/lexemes/{}{query}", encode_query(lexeme));
    vec![
        encoded(""),
        encoded("?include=collocations,forms&window=sentence&limit=100"),
        encoded("?include=summary,distribution,collocations,related&range=ROM,1CO,2CO,GAL&by=book"),
    ]
}

/// Where two answers differ, by JSON path.
fn differences(a: &Value, b: &Value, path: String, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for key in x.keys().chain(y.keys().filter(|k| !x.contains_key(*k))) {
                let (u, v) = (
                    x.get(key).unwrap_or(&Value::Null),
                    y.get(key).unwrap_or(&Value::Null),
                );
                differences(u, v, format!("{path}.{key}"), out);
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (u, v)) in x.iter().zip(y).enumerate() {
                differences(u, v, format!("{path}[{i}]"), out);
            }
        }
        _ if a != b => out.push(format!("{path}: {a} vs {b}")),
        _ => {}
    }
}

async fn profiles(app: &Router, requests: &[String]) -> Vec<Value> {
    let mut out = Vec::new();
    for uri in requests {
        let (status, body) = get(app, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        out.push(body);
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    debug_assertions,
    ignore = "opens the artifacts twice, minutes unoptimized; run with --release"
)]
async fn a_profile_answers_the_same_every_time() {
    let Some(dir) = artifact_dir() else { return };
    let requests: Vec<String> = LEXEMES.iter().flat_map(|l| paths(l)).collect();
    let first = create_router(Arc::new(AppState::open(&dir)));
    let second = create_router(Arc::new(AppState::open(&dir)));

    let a = profiles(&first, &requests).await;
    let reversed: Vec<String> = requests.iter().rev().cloned().collect();
    let mut b = profiles(&second, &reversed).await;
    b.reverse();
    // And once more from the first state, now its caches are warm.
    let c = profiles(&first, &requests).await;

    let mut report = Vec::new();
    for (i, uri) in requests.iter().enumerate() {
        for (label, other) in [("another state", &b[i]), ("a warm repeat", &c[i])] {
            let mut out = Vec::new();
            differences(&a[i], other, String::new(), &mut out);
            if !out.is_empty() {
                report.push(format!(
                    "{uri} vs {label}: {} differences, e.g.\n    {}",
                    out.len(),
                    out[..out.len().min(4)].join("\n    ")
                ));
            }
        }
    }
    assert!(report.is_empty(), "profiles differ:\n{}", report.join("\n"));
}

/// Hebrew lemmas whose bare key stands for homographs as well (`ענה` for
/// four verbs), and so is profiled over more occurrences than a search for
/// the key finds.
const POOLED: &[&str] = &["אֵת", "ענה", "קרא", "בְּאֵר"];

/// A profile's rendering groups and the searches its rows launch are worked
/// out from one grouping, cached by lemma, so they must not depend on which
/// was asked first. They did for a pooled lemma: the profile grouped its
/// renderings over the homographs together and the search over the one key,
/// and whichever came first left its grouping for the other.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(
    debug_assertions,
    ignore = "opens the artifacts twice, minutes unoptimized; run with --release"
)]
async fn a_profile_and_its_searches_answer_the_same_in_either_order() {
    let Some(dir) = artifact_dir() else { return };
    let first = create_router(Arc::new(AppState::open(&dir)));
    let second = create_router(Arc::new(AppState::open(&dir)));
    for lexeme in POOLED {
        let profile = format!(
            "/v1/lexemes/{}?language=hbo&include=renderings",
            encode_query(lexeme)
        );
        let (status, asked_first) = get(&first, &profile).await;
        if status != StatusCode::OK {
            // Artifacts holding a part of the library may lack the word.
            continue;
        }
        let key = asked_first["key"].as_str().unwrap();
        let mut searches = Vec::new();
        for block in asked_first["renderings"].as_array().unwrap() {
            let edition = block["edition"].as_str().unwrap();
            for row in block["items"].as_array().unwrap().iter().take(6) {
                searches.push(format!(
                    "/v1/search?editions=bible.bhsa&pageSize=5&t.0.features.lexeme_normalized={}\
                     &t.0.aligned.edition={edition}&t.0.aligned.rendering_group={}",
                    encode_query(key),
                    encode_query(row["key"].as_str().unwrap()),
                ));
            }
        }
        // The other state is asked for the searches before the profile.
        let mut searched_first = Vec::new();
        for uri in &searches {
            searched_first.push(get(&second, uri).await);
        }
        let (_, asked_last) = get(&second, &profile).await;
        assert_eq!(asked_first, asked_last, "{profile}");
        for (uri, before) in searches.iter().zip(searched_first) {
            assert_eq!(get(&first, uri).await, before, "{uri}");
        }
    }
}
