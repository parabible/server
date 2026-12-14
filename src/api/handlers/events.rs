//! `POST /v1/e`: the clients' analytics events (see `crate::analytics`). The
//! body is JSON sent as text/plain by `navigator.sendBeacon`, which keeps the
//! request simple: no CORS preflight. Always 204, whatever was sent, so the
//! endpoint says nothing about what it kept.

use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use std::sync::Arc;

use crate::analytics::{is_bot, Event, Submission, Visit};
use crate::api::state::AppState;

/// Bounds on what one batch may store; anything over is cut or dropped.
const MAX_EVENTS: usize = 50;
const MAX_PATH: usize = 300;
const MAX_REFERRER: usize = 100;
const MAX_PROPS: usize = 1_000;

#[derive(Deserialize)]
pub struct Batch {
    app: String,
    session: String,
    device: String,
    events: Vec<EventIn>,
}

#[derive(Deserialize)]
pub struct EventIn {
    name: String,
    path: Option<String>,
    referrer: Option<String>,
    props: Option<serde_json::Map<String, serde_json::Value>>,
}

pub async fn record(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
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
    if is_bot(&user_agent) || !matches!(batch.app.as_str(), "desktop" | "mobile") {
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
    let country = Some(header("cf-ipcountry")).filter(|c| c.len() == 2 && c != "XX" && c != "T1");
    let events: Vec<Event> = batch
        .events
        .into_iter()
        .take(MAX_EVENTS)
        .filter(|e| {
            !e.name.is_empty()
                && e.name.len() <= 40
                && e.name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        })
        .map(|e| Event {
            name: e.name,
            path: e.path.map(|p| cut(p, MAX_PATH)),
            referrer: e.referrer.map(|r| cut(r, MAX_REFERRER)),
            props: e
                .props
                .map(|p| serde_json::Value::Object(p).to_string())
                .filter(|p| p.len() <= MAX_PROPS),
        })
        .collect();
    if events.is_empty() {
        return StatusCode::NO_CONTENT;
    }
    let session = cut(batch.session, 32);
    let device = match batch.device.as_str() {
        "phone" | "tablet" | "desktop" => batch.device,
        _ => "unknown".into(),
    };
    // Queued, not written: the writer commits in batches (`crate::analytics`).
    state.analytics.submit(Submission::now(
        Visit {
            app: batch.app,
            session,
            device,
            address,
            user_agent,
            country,
        },
        events,
    ));
    StatusCode::NO_CONTENT
}

fn cut(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}
