//! `POST /v1/e`: the clients' analytics events (see `crate::analytics`). The
//! body is JSON sent as text/plain by `navigator.sendBeacon`, which keeps the
//! request simple: no CORS preflight. Within the 16 KiB body limit, return 204
//! whether or not anything was recorded.

use crate::models::reference::{lookup_book_by_reference_token, Corpus};
use crate::models::search::MAX_TERMS;
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

use crate::analytics::{is_bot, Event, Submission, Visit};
use crate::api::state::AppState;

/// Bounds on what one batch may store; anything over is dropped.
const MAX_EVENTS: usize = 50;
const MAX_REFERRER: usize = 100;
const MAX_PROPS: usize = 1_000;

#[derive(Deserialize)]
struct Batch {
    app: String,
    session: String,
    device: String,
    events: Vec<EventIn>,
}

#[derive(Deserialize)]
struct EventIn {
    name: String,
    path: Option<String>,
    referrer: Option<String>,
    props: Option<serde_json::Map<String, Value>>,
}

pub async fn record(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    if !state.analytics.enabled() {
        return StatusCode::NO_CONTENT;
    }
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned()
    };
    let user_agent = header("user-agent");
    let Ok(batch) = serde_json::from_slice::<Batch>(&body) else {
        return StatusCode::NO_CONTENT;
    };
    if is_bot(&user_agent)
        || !matches!(batch.app.as_str(), "desktop" | "mobile")
        || !matches!(batch.device.as_str(), "desktop" | "phone" | "tablet")
        || !(1..=10).contains(&batch.session.len())
        || !batch
            .session
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return StatusCode::NO_CONTENT;
    }
    // Cloudflare's, ahead of any proxy's: every request reaches us through it.
    let address = [
        header("cf-connecting-ip"),
        header("x-real-ip"),
        header("x-forwarded-for"),
    ]
    .into_iter()
    .find(|v| !v.is_empty())
    .map(|v| v.split(',').next().unwrap_or("").trim().to_owned())
    .unwrap_or_default();
    // XX is unknown, T1 is Tor.
    let country = Some(header("cf-ipcountry"))
        .filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase()) && c != "XX");
    let events: Vec<Event> = batch
        .events
        .into_iter()
        .take(MAX_EVENTS)
        .filter_map(|event| {
            event.sanitize(
                |slug| state.artifacts.edition_language(slug).is_some(),
                |key| state.artifacts.docs.feature_index(key).is_some(),
            )
        })
        .collect();
    if events.is_empty() {
        return StatusCode::NO_CONTENT;
    }
    // Queued, not written: the writer commits in batches (`crate::analytics`).
    state.analytics.submit(Submission::now(
        Visit {
            app: batch.app,
            session: batch.session,
            device: batch.device,
            address,
            user_agent,
            country,
        },
        events,
    ));
    StatusCode::NO_CONTENT
}

// Both clients send a passage path, never a query string or a full URL.
fn passage(path: &str) -> bool {
    static PATH: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^/([A-Za-z0-9]{1,20})/[0-9]{1,4}(/[0-9]{1,4}[a-z]?(-[0-9]{1,4}[a-z]?)?)?$")
            .unwrap()
    });
    path == "/"
        || PATH
            .captures(path)
            .is_some_and(|m| lookup_book_by_reference_token(&m[1]).is_some())
}

fn referrer(value: &str) -> bool {
    // A campaign slug or a DNS host. Exclude addresses, credentials, ports,
    // query strings and paths even if an old client sends the entire URL.
    static SOURCE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r"^(?:[a-zA-Z][a-zA-Z0-9_-]*|(?:[a-zA-Z0-9][a-zA-Z0-9-]{0,62}\.)+[a-zA-Z]{2,63})$",
        )
        .unwrap()
    });
    value.len() <= MAX_REFERRER && SOURCE.is_match(value)
}

fn search_range(range: &str) -> bool {
    static CHAPTERS: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[0-9]{1,4}(-[0-9]{1,4})?$").unwrap());
    range.len() <= 80
        && range.split(',').all(|part| {
            if Corpus::from_str(part).is_some() {
                return true;
            }
            let (book, chapters) = part
                .split_once(' ')
                .map_or((part, None), |(b, c)| (b, Some(c)));
            lookup_book_by_reference_token(book).is_some()
                && chapters.is_none_or(|c| CHAPTERS.is_match(c))
        })
}

impl EventIn {
    fn sanitize(
        self,
        edition: impl Fn(&str) -> bool,
        feature: impl Fn(&str) -> bool,
    ) -> Option<Event> {
        let page = self.name == "pageview";
        let mut props = self.props.unwrap_or_default();
        // A new client event or property needs an explicit entry here.
        // Never serialize the incoming object without filtering its values.
        match self.name.as_str() {
            "pageview" | "texts" => props.retain(|key, v| match key.as_str() {
                "editions" => v.as_str().is_some_and(|s| s.split(',').all(&edition)),
                "base" => v.as_str().is_some_and(&edition),
                "link" if page => matches!(v.as_str(), Some("search" | "texts")),
                "word" | "shortcut" | "standalone" if page => v.is_boolean(),
                _ => false,
            }),
            "search" => props.retain(|key, v| match key.as_str() {
                "terms" => v.as_u64().is_some_and(|n| n <= MAX_TERMS as u64),
                "results" => v.as_u64().is_some_and(|n| u32::try_from(n).is_ok()),
                "inverted" | "aligned" => v.is_boolean(),
                "scope" => matches!(
                    v.as_str(),
                    Some("phrase" | "clause" | "sentence" | "verse" | "parallel")
                ),
                "range" => v.as_str().is_some_and(search_range),
                "features" => v.as_str().is_some_and(|s| {
                    s.split(',')
                        .all(|f| matches!(f, "case" | "surface") || feature(f))
                }),
                "searchEditions" => v
                    .as_str()
                    .is_some_and(|s| s == "all" || s.split(',').all(&edition)),
                "error" => matches!(
                    v.as_str(),
                    Some(
                        "network"
                            | "NOT_FOUND"
                            | "BAD_REQUEST"
                            | "INVALID_REFERENCE"
                            | "UNKNOWN_FEATURE"
                            | "INTERNAL_ERROR"
                            | "BUSY"
                            | "400"
                            | "404"
                            | "429"
                            | "500"
                            | "502"
                            | "503"
                            | "504"
                    )
                ),
                _ => false,
            }),
            "inspect" => props.retain(|k, v| k == "edition" && v.as_str().is_some_and(&edition)),
            "ask_shown" | "ask_read" | "ask_open" | "tutorials" => props.clear(),
            "share" | "copy" | "feedback" | "compare" | "lemma" | "inspector_tab" | "guide"
            | "example" | "tutorial" | "support" | "ask_dismiss" | "install"
            | "desktop-suggestion" => props.retain(|k, v| client_property(&self.name, k, v)),
            _ => return None,
        }
        let props = (!props.is_empty())
            .then(|| Value::Object(props).to_string())
            .filter(|s| s.len() <= MAX_PROPS);
        Some(Event {
            name: self.name,
            path: self.path.filter(|s| page && passage(s)),
            referrer: self.referrer.filter(|s| page && referrer(s)),
            props,
        })
    }
}

fn client_property(event: &str, key: &str, value: &Value) -> bool {
    match (event, key, value.as_str()) {
        ("share", "kind", Some("verse" | "word" | "search" | "hit"))
        | ("share", "method", Some("share" | "copy"))
        | ("copy", "kind", Some("verse"))
        | ("feedback", "action", Some("open" | "sent"))
        | ("feedback", "about", Some("bug" | "question" | "feature" | "unsaid"))
        | ("lemma", "language", Some("hbo" | "grc" | "arc"))
        | (
            "inspector_tab",
            "tab",
            Some("word" | "distribution" | "forms" | "collocates" | "translation"),
        )
        | ("guide", "from", Some("search"))
        | ("tutorial", "action", Some("watch" | "read" | "playlist" | "guides"))
        | ("support", "from", Some("card" | "bar" | "footer"))
        | ("ask_dismiss", "at", Some("strip" | "note"))
        | ("install", "outcome", Some("accepted" | "dismissed"))
        | ("desktop-suggestion", "outcome", Some("stay" | "go")) => true,
        ("guide" | "example" | "tutorial", "guide", Some(slug)) => matches!(
            slug,
            "after-gods-own-heart"
                | "daughter-zion"
                | "find-two-words"
                | "first-search"
                | "parallel-scope"
                | "parallel-texts"
                | "search-by-grammar"
                | "seeing-and-knowing"
                | "start-here"
                | "what-gospel-meant"
                | "when-god-relents"
                | "word-panel"
                | "zechariah-matthew"
        ),
        ("feedback", "place", _)
        | ("compare", "resumed", _)
        | ("desktop-suggestion", "never", _) => value.is_boolean(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sanitize(value: Value) -> Option<Event> {
        serde_json::from_value::<EventIn>(value).unwrap().sanitize(
            |s| matches!(s, "bible.bhsa" | "bible.bsb"),
            |f| matches!(f, "lexeme" | "number"),
        )
    }

    #[test]
    fn search_keeps_shape_and_discards_words_and_unrelated_fields() {
        let event = sanitize(json!({
            "name":"search", "path":"/GEN/1", "referrer":"example.org",
            "props":{"scope":"verse","features":"lexeme,number","terms":2,"results":34,
                "range":"nt,GEN 1","searchEditions":"bible.bhsa","aligned":true,
                "words":["secret"],"error":"user supplied message","inverted":"yes"}
        }))
        .unwrap();
        assert_eq!(event.path, None);
        assert_eq!(event.referrer, None);
        assert_eq!(
            serde_json::from_str::<Value>(&event.props.unwrap()).unwrap(),
            json!({
                "scope":"verse","features":"lexeme,number","terms":2,"results":34,
                "range":"nt,GEN 1","searchEditions":"bible.bhsa","aligned":true
            })
        );
        let bad = sanitize(json!({"name":"search","props":{
            "terms":-3,"results":{},"scope":"anything","features":"lexeme,private",
            "range":"GEN 1?name=example","searchEditions":"bible.bsb,private"
        }}))
        .unwrap();
        assert_eq!(bad.props, None);
    }

    #[test]
    fn page_views_accept_passages_and_limited_sources() {
        let e = sanitize(json!({"name":"pageview","path":"/JHN/3/16-18","referrer":"example.org",
            "props":{"link":"search","word":true,"shortcut":true,"editions":"bible.bsb,bible.bhsa","base":"unknown"}
        })).unwrap();
        assert_eq!(e.path.as_deref(), Some("/JHN/3/16-18"));
        assert_eq!(e.referrer.as_deref(), Some("example.org"));
        assert!(!e.props.unwrap().contains("unknown"));
        assert!(referrer("winter_campaign"));
        for s in [
            "192.0.2.1",
            "user@example.org",
            "example.org/path",
            "https://example.org",
            "abc?key=123",
        ] {
            assert!(!referrer(s));
        }
        for s in ["/email/123", "/GEN/1?message=hello", "/GEN/1/private"] {
            assert!(!passage(s));
        }
    }

    #[test]
    fn only_recognized_events_and_their_own_fields_are_saved() {
        assert!(sanitize(json!({"name":"unrecognized"})).is_none());
        let event = sanitize(json!({"name":"feedback","props":{
            "action":"sent","about":"bug","place":true,"message":"private","email":"user@example.org","scope":"verse"
        }})).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&event.props.unwrap()).unwrap(),
            json!({"action":"sent","about":"bug","place":true})
        );
        assert!(sanitize(
            json!({"name":"desktop-suggestion","props":{"outcome":"go","never":false}})
        )
        .unwrap()
        .props
        .is_some());
        assert!(
            sanitize(json!({"name":"tutorial","props":{"guide":"a-private-message"}}))
                .unwrap()
                .props
                .is_none()
        );
    }
}
