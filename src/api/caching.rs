//! Cache headers for the API's GET responses. A response is a function of
//! its URL, the artifacts and the server build, and changes only when one of
//! those does, so a 200 may be kept: briefly by browsers, for a day by
//! Cloudflare (purged on release), and revalidated after that by an ETag
//! naming the artifacts and the binary. A request that already holds the
//! current ETag gets a 304 without its handler running.
//!
//! MANIFEST.json cannot name a build: two builds with different texts can
//! write it byte for byte the same. The tag is a hash of every artifact
//! file's path, size and modification time and of the executable's, so a
//! rebuild or a new server changes it (and a mere copy at worst costs a
//! round of cache misses).
//!
//! Anything but a 200 is `no-store`: a 503 from a busy moment must not be
//! served from a cache for a day. Preview images set their own lifetimes and
//! are left alone, as is everything outside `/v1/`.

use std::path::Path;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

use crate::api::state::AppState;

/// Browsers keep a response ten minutes; shared caches a day.
const CACHE_CONTROL: &str = "public, max-age=600, s-maxage=86400";

/// The ETag for responses built from `artifact_dir` by this executable.
pub fn build_tag(artifact_dir: &Path) -> String {
    let mut files = Vec::new();
    collect_files(artifact_dir, artifact_dir, &mut files);
    files.sort();
    let mut hash = Sha256::new();
    for (path, len, modified) in &files {
        hash.update(path.as_bytes());
        hash.update(len.to_le_bytes());
        hash.update(modified.to_le_bytes());
        hash.update([0]);
    }
    if let Some((len, modified)) = std::env::current_exe().ok().and_then(|exe| stamp(&exe)) {
        hash.update(b"exe");
        hash.update(len.to_le_bytes());
        hash.update(modified.to_le_bytes());
    }
    let digest: String = hash.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("W/\"{digest}\"")
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, u64, u128)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // Not followed through symlinks, which could loop.
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            collect_files(root, &path, out);
        } else if let Some((len, modified)) = stamp(&path) {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            out.push((relative, len, modified));
        }
    }
}

fn stamp(path: &Path) -> Option<(u64, u128)> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((meta.len(), modified))
}

fn applies(request: &Request) -> bool {
    let path = request.uri().path();
    matches!(*request.method(), Method::GET | Method::HEAD)
        && path.starts_with("/v1/")
        && path != "/v1/preview.png"
        && !path.starts_with("/v1/card/")
}

/// Whether an `If-None-Match` list names `tag`, by weak comparison.
fn matches_tag(if_none_match: &str, tag: &str) -> bool {
    let bare = |t: &str| t.trim().trim_start_matches("W/").to_owned();
    if_none_match
        .split(',')
        .any(|candidate| candidate.trim() == "*" || bare(candidate) == bare(tag))
}

pub async fn cache_headers(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    if !applies(&request) {
        return next.run(request).await;
    }
    let tag = HeaderValue::from_str(&state.cache_tag).expect("the tag is ASCII");
    let fresh = request
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| matches_tag(v, &state.cache_tag));
    if fresh {
        let mut response = (StatusCode::NOT_MODIFIED, Body::empty()).into_response();
        let headers = response.headers_mut();
        headers.insert(header::ETAG, tag);
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(CACHE_CONTROL),
        );
        return response;
    }
    let mut response = next.run(request).await;
    let ok = response.status() == StatusCode::OK;
    let headers = response.headers_mut();
    if ok {
        headers.insert(header::ETAG, tag);
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(CACHE_CONTROL),
        );
    } else {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn if_none_match_compares_weakly_and_in_lists() {
        let tag = "W/\"0123456789abcdef\"";
        assert!(matches_tag(tag, tag));
        assert!(matches_tag("\"0123456789abcdef\"", tag));
        assert!(matches_tag("\"other\", W/\"0123456789abcdef\"", tag));
        assert!(matches_tag("*", tag));
        assert!(!matches_tag("W/\"fedcba9876543210\"", tag));
    }

    #[test]
    fn a_changed_artifact_changes_the_tag() {
        let dir = std::env::temp_dir().join(format!("pb3-cache-tag-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.bin"), b"one").unwrap();
        std::fs::write(dir.join("sub/b.txt"), b"two").unwrap();
        let before = build_tag(&dir);
        assert_eq!(before, build_tag(&dir));
        std::fs::write(dir.join("sub/b.txt"), b"three").unwrap();
        assert_ne!(before, build_tag(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
