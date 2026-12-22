//! Every sample request in the OpenAPI document, run against the artifacts.
//!
//! Feature names, values and editions in the docs come from the data, which
//! changes when the artifacts are rebuilt. These tests read the samples out of
//! the generated document itself -- the `## Examples` lists in descriptions and
//! the parameter examples Swagger's "Try it out" fills in -- so a sample that
//! has gone stale fails here, and a new one is tested without being listed.
//!
//! They need the compiled artifacts (`PB3_ARTIFACT_DIR`, or data3's build
//! directory beside this repository) and pass vacuously without them, as the
//! other artifact tests do.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::Value;
use tower::ServiceExt;
use utoipa::OpenApi;

use crate::api::routes::{create_router, ApiDoc};
use crate::api::state::AppState;

pub(super) fn artifact_dir() -> Option<PathBuf> {
    let dir = std::env::var("PB3_ARTIFACT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../data3/build/artifacts")
        });
    dir.join("MANIFEST.json").exists().then_some(dir)
}

/// One state for every test here: opening the artifacts takes a while.
pub(super) fn app() -> Option<Router> {
    static STATE: OnceLock<Option<Arc<AppState>>> = OnceLock::new();
    let state = STATE.get_or_init(|| artifact_dir().map(|dir| Arc::new(AppState::open(&dir))));
    state.clone().map(create_router)
}

/// Whether the run says its artifacts are a part of the library
/// (`PB3_PARTIAL_ARTIFACTS` set, as CI sets it for the published sample).
/// Then a check that names an edition they lack is skipped, and says so.
/// Otherwise nothing is skipped: against a full build, an edition gone
/// missing is a regression in the pipeline and fails like any other.
pub(crate) fn partial_artifacts() -> bool {
    std::env::var_os("PB3_PARTIAL_ARTIFACTS").is_some_and(|v| !v.is_empty() && v != "0")
}

/// The editions a request names (`editions`, `searchEditions`, `witnesses`,
/// `scheme`, `edition`, a term's `aligned.edition`) that the artifacts lack.
async fn absent_editions(app: &Router, uri: &str) -> Vec<String> {
    let (_, listed) = get(app, "/v1/editions").await;
    let present: Vec<&str> = listed["editions"]
        .as_array()
        .map(|editions| editions.iter().filter_map(|e| e["slug"].as_str()).collect())
        .unwrap_or_default();
    let query = uri.split_once('?').map_or("", |(_, q)| q);
    let mut absent: Vec<String> = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(key, _)| {
            matches!(
                *key,
                "editions" | "searchEditions" | "witnesses" | "scheme" | "edition"
            ) || key.ends_with(".edition")
        })
        .flat_map(|(_, value)| value.split(','))
        .filter(|slug| !slug.is_empty() && *slug != "all" && !present.contains(slug))
        .map(str::to_string)
        .collect();
    absent.sort();
    absent.dedup();
    absent
}

/// True when `uri` should not be asked: the artifacts are partial and lack
/// an edition it names (see `partial_artifacts`).
pub(super) async fn skip_for_partial_artifacts(app: &Router, uri: &str) -> bool {
    if !partial_artifacts() {
        return false;
    }
    let absent = absent_editions(app, uri).await;
    if absent.is_empty() {
        return false;
    }
    eprintln!("skipped, the artifacts lack {}: {uri}", absent.join(", "));
    true
}

pub(super) async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// Percent-encode a query string's keys and values as a browser would, so
/// the samples can be written as people read them (`range=JHN 1`, Greek).
pub(super) fn encode_query(query: &str) -> String {
    let encode = |s: &str| -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b',' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((key, value)) => format!("{}={}", encode(key), encode(value)),
            None => encode(pair),
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn openapi() -> Value {
    serde_json::to_value(ApiDoc::openapi()).unwrap()
}

/// The queries in an operation description's `## Examples` list: one
/// backticked query string per bullet.
fn described_examples(description: &str) -> Vec<String> {
    let Some(section) = description.split("## Examples").nth(1) else {
        return Vec::new();
    };
    let section = section.split("\n## ").next().unwrap_or(section);
    let bullets = section
        .lines()
        .filter(|l| l.trim_start().starts_with("- "))
        .count();
    let queries: Vec<String> = section
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|span| span.contains('='))
        .map(str::to_string)
        .collect();
    assert_eq!(
        queries.len(),
        bullets,
        "each example bullet should carry exactly one backticked query: {queries:?}"
    );
    queries
}

/// What a sample must show to count as working: not just a 200, but
/// something found, since an example that finds nothing teaches nothing.
fn check_found(uri: &str, status: StatusCode, body: &Value) -> Result<(), String> {
    if status != StatusCode::OK {
        return Err(format!("{uri} answered {status}: {body}"));
    }
    let empty_profile = body["summary"]
        .get("occurrences")
        .is_some_and(|n| n.as_u64() == Some(0));
    if empty_profile
        || body
            .get("total_results")
            .is_some_and(|t| t.as_u64() == Some(0))
    {
        return Err(format!("{uri} found nothing"));
    }
    if let Some(features) = body.get("features").and_then(Value::as_array) {
        let values = features
            .iter()
            .filter_map(|f| f.get("values").and_then(Value::as_array))
            .map(Vec::len)
            .sum::<usize>();
        if values == 0 {
            return Err(format!("{uri} listed no feature values"));
        }
    }
    Ok(())
}

fn assert_found(uri: &str, status: StatusCode, body: &Value) {
    if let Err(failure) = check_found(uri, status, body) {
        panic!("{failure}");
    }
}

#[tokio::test]
async fn every_described_example_finds_something() {
    let Some(app) = app() else { return };
    let doc = openapi();
    let mut tested = 0;
    let mut failures = Vec::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        let Some(description) = item["get"]["description"].as_str() else {
            continue;
        };
        for query in described_examples(description) {
            let uri = format!("{path}?{}", encode_query(&query));
            tested += 1;
            if skip_for_partial_artifacts(&app, &uri).await {
                continue;
            }
            let (status, body) = get(&app, &uri).await;
            failures.extend(check_found(&uri, status, &body).err());
        }
    }
    assert!(
        failures.is_empty(),
        "stale examples:\n{}",
        failures.join("\n")
    );
    // The search docs carry examples; finding none means the parsing broke,
    // not that every example passed.
    assert!(tested >= 7, "only {tested} described examples found");
}

/// What Swagger's "Try it out" sends: every parameter that has an example,
/// filled in with it.
/// `None` when there is no sample: a required parameter has no example, or
/// no parameter has one and the form would go out blank.
fn try_it_out_uri(path: &str, operation: &Value) -> Option<String> {
    let parameters = operation["parameters"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if !parameters.is_empty() && parameters.iter().all(|p| p["example"].is_null()) {
        return None;
    }
    let mut path = path.to_string();
    let mut query = Vec::new();
    for parameter in parameters {
        let name = parameter["name"].as_str().unwrap();
        let example = &parameter["example"];
        let required = parameter["required"].as_bool().unwrap_or(false);
        if example.is_null() {
            if required {
                // Swagger leaves it blank: there is no sample request here.
                return None;
            }
            continue;
        }
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
        match parameter["in"].as_str() {
            Some("path") => {
                path = path.replace(&format!("{{{name}}}"), &encode_query(&text(example)))
            }
            // An object parameter (the search terms) is exploded into its keys.
            _ if example.is_object() => {
                for (key, value) in example.as_object().unwrap() {
                    query.push(format!("{key}={}", text(value)));
                }
            }
            _ => query.push(format!("{name}={}", text(example))),
        }
    }
    Some(if query.is_empty() {
        path
    } else {
        format!("{path}?{}", encode_query(&query.join("&")))
    })
}

#[tokio::test]
async fn every_try_it_out_default_succeeds() {
    let Some(app) = app() else { return };
    let doc = openapi();
    let mut tested = Vec::new();
    let mut failures = Vec::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        let Some(uri) = try_it_out_uri(path, &item["get"]) else {
            continue;
        };
        if skip_for_partial_artifacts(&app, &uri).await {
            // Skipped, but the sample exists: it is not missing.
            tested.push(path.clone());
            continue;
        }
        let (status, body) = get(&app, &uri).await;
        failures.extend(check_found(&uri, status, &body).err());
        tested.push(path.clone());
    }
    assert!(
        failures.is_empty(),
        "stale samples:\n{}",
        failures.join("\n")
    );
    for path in ["/v1/search", "/v1/features", "/v1/text"] {
        assert!(
            tested.iter().any(|p| p == path),
            "{path} has no try-it-out sample"
        );
    }
}

/// Claims made in parameter descriptions rather than as examples.
#[tokio::test]
async fn feature_prefixes_ignore_accents_and_points() {
    let Some(app) = app() else { return };
    for (query, expected) in [
        ("editions=bible.sblgnt&feature=lexeme&prefix=λογ", "λόγος"),
        ("editions=bible.bhsa&feature=lexeme_base&prefix=שמע", "שׁמע"),
    ] {
        let uri = format!("/v1/features?{}", encode_query(query));
        let (status, body) = get(&app, &uri).await;
        assert_found(&uri, status, &body);
        let values = body["features"][0]["values"].as_array().unwrap();
        assert!(
            values.iter().any(|v| v["value"] == expected),
            "{uri} did not list {expected}: {values:?}"
        );
    }
}

#[tokio::test]
async fn search_refuses_unknown_feature_names() {
    let Some(app) = app() else { return };
    let base = "/v1/search?editions=bible.sblgnt&";
    for refused in [
        "t.0.features.kase=nom",
        "t.0.features.=nom",
        // Renderings describe a partner, not the word itself.
        "t.0.features.rendering=word",
        "t.0.features.lexeme_base=λογος&t.0.aligned.lemma=word",
    ] {
        let uri = format!("{base}{}", encode_query(refused));
        let (status, body) = get(&app, &uri).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert_eq!(body["code"], "UNKNOWN_FEATURE", "{uri}: {body}");
    }
    for accepted in [
        // The column name clients send, and the name queries use.
        "t.0.features.case_=nom",
        "t.0.features.case=nom",
        "t.0.features.surface=λόγος",
        // A real feature this edition lacks: no error, nothing found.
        "t.0.features.stem=qal",
        // An unknown value is a question with no answer, not an error.
        "t.0.features.case=nominative",
        "t.0.features.lexeme_base=λογος&t.0.aligned.rendering_group=word&t.0.aligned.edition=bible.bsb",
    ] {
        let uri = format!("{base}{}", encode_query(accepted));
        let (status, body) = get(&app, &uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    }
}
