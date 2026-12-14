# Parabible API Server - Implementation Plan

> **Historical for Phases 1–5.** The server no longer uses ClickHouse: everything
> is served from the artifacts `data3` compiles (`ARTIFACT_DIR`), and the
> `clickhouse` crate, `DbClient`, `CLICKHOUSE_*` settings and SQL shown in the
> early phases are gone. Those phases record how the server was first built; for
> how it works now see [DESIGN.md](DESIGN.md). Phases 6 and 7 and the route
> summary describe current behaviour, though their implementation reads the
> artifacts rather than the tables named.

## Overview

This document provides a detailed, step-by-step implementation plan for the Parabible API server. The implementation is divided into 5 phases, each building on the previous.

---

## Phase 1: Foundation

**Goal**: Establish project infrastructure, configuration, error handling, and verify ClickHouse connectivity.

### Step 1.1: Update Cargo.toml

**File**: `Cargo.toml`

```toml
[package]
name = "parabible-server"
version = "0.1.0"
edition = "2021"

[dependencies]
# Web framework
axum = "0.7"
tower-http = { version = "0.6", features = ["cors", "trace"] }
tokio = { version = "1", features = ["full"] }

# Database
clickhouse = { version = "0.13", features = ["time"] }

# Serialization
serde = { version = "1.0", features = ["derive"] }
serde_json = "1.0"

# Configuration
dotenvy = "0.15"

# Logging
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }

# Utilities
regex = "1.10"
once_cell = "1.19"
thiserror = "2.0"
futures = "0.3"
```

### Step 1.2: Create Project Structure

Create the following directory structure:

```
src/
├── main.rs
├── config.rs
├── error.rs
├── api/
│   ├── mod.rs
│   ├── routes.rs
│   ├── state.rs
│   └── handlers/
│       ├── mod.rs
│       └── health.rs
├── db/
│   ├── mod.rs
│   ├── client.rs
│   └── models.rs
├── services/
│   └── mod.rs
├── query/
│   └── mod.rs
├── models/
│   ├── mod.rs
│   └── domain.rs
└── validation/
    └── mod.rs
```

### Step 1.3: Implement config.rs

**File**: `src/config.rs`

```rust
use once_cell::sync::Lazy;

pub struct Config {
    pub clickhouse_url: String,
    pub clickhouse_user: String,
    pub clickhouse_password: String,
    pub clickhouse_db: String,
    pub server_host: String,
    pub server_port: u16,
    pub max_db_concurrent_queries: usize,
}

pub static CONFIG: Lazy<Config> = Lazy::new(|| {
    dotenvy::dotenv().ok();
    Config {
        clickhouse_url: std::env::var("CLICKHOUSE_URL")
            .unwrap_or_else(|_| "http://localhost:8123".into()),
        clickhouse_user: std::env::var("CLICKHOUSE_USER")
            .unwrap_or_else(|_| "default".into()),
        clickhouse_password: std::env::var("CLICKHOUSE_PASSWORD")
            .unwrap_or_else(|_| "pass".into()),
        clickhouse_db: std::env::var("CLICKHOUSE_DB")
            .unwrap_or_else(|_| "parabible".into()),
        server_host: std::env::var("HOST")
            .unwrap_or_else(|_| "0.0.0.0".into()),
        server_port: std::env::var("PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(3000),
        max_db_concurrent_queries: std::env::var("MAX_DB_QUERIES")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(10),
    }
});
```

### Step 1.4: Implement error.rs

**File**: `src/error.rs`

```rust
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum AppError {
    #[error("Database error: {0}")]
    Database(#[from] clickhouse::error::Error),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Bad request: {0}")]
    BadRequest(String),

    #[error("Invalid reference: {0}")]
    InvalidReference(String),

    #[error("Internal error: {0}")]
    Internal(String),
}

#[derive(Serialize)]
struct ErrorResponse {
    error: String,
    code: &'static str,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            AppError::Database(_) => (StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR"),
            AppError::NotFound(_) => (StatusCode::NOT_FOUND, "NOT_FOUND"),
            AppError::BadRequest(_) => (StatusCode::BAD_REQUEST, "BAD_REQUEST"),
            AppError::InvalidReference(_) => (StatusCode::BAD_REQUEST, "INVALID_REFERENCE"),
            AppError::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR"),
        };

        (status, Json(ErrorResponse {
            error: self.to_string(),
            code,
        })).into_response()
    }
}
```

### Step 1.5: Implement db/client.rs

**File**: `src/db/client.rs`

The `DbClient` wraps the ClickHouse `Client` with a `tokio::sync::Semaphore` to limit concurrent query execution. This prevents overwhelming ClickHouse in resource-constrained environments (e.g., 2GB RAM limit in Docker Swarm). Excess requests queue in the semaphore rather than being rejected.

```rust
use std::sync::Arc;
use clickhouse::Client;
use serde::Deserialize;
use tokio::sync::Semaphore;
use crate::config::CONFIG;

#[derive(Clone)]
pub struct DbClient {
    client: Client,
    semaphore: Arc<Semaphore>,
}

impl DbClient {
    pub fn new() -> Self {
        let client = Client::default()
            .with_url(&CONFIG.clickhouse_url)
            .with_user(&CONFIG.clickhouse_user)
            .with_password(&CONFIG.clickhouse_password)
            .with_database(&CONFIG.clickhouse_db);

        let max_concurrent = CONFIG.max_db_concurrent_queries;
        Self {
            client,
            semaphore: Arc::new(Semaphore::new(max_concurrent)),
        }
    }

    pub async fn query_fetch_all<T: clickhouse::Row + for<'b> Deserialize<'b>>(
        &self, sql: &str,
    ) -> Result<Vec<T>, clickhouse::error::Error> {
        let _permit = self.semaphore.acquire().await.unwrap();
        self.client.query(sql).fetch_all().await
    }

    pub async fn query_fetch_one<T: clickhouse::Row + for<'b> Deserialize<'b>>(
        &self, sql: &str,
    ) -> Result<T, clickhouse::error::Error> {
        let _permit = self.semaphore.acquire().await.unwrap();
        self.client.query(sql).fetch_one().await
    }

    pub async fn query_fetch_optional<T: clickhouse::Row + for<'b> Deserialize<'b>>(
        &self, sql: &str,
    ) -> Result<Option<T>, clickhouse::error::Error> {
        let _permit = self.semaphore.acquire().await.unwrap();
        self.client.query(sql).fetch_optional().await
    }

    pub async fn query_fetch_bytes(
        &self, sql: &str, format: &str,
    ) -> Result<Vec<u8>, clickhouse::error::Error> {
        let _permit = self.semaphore.acquire().await.unwrap();
        let mut cursor = self.client.query(sql).fetch_bytes(format)?;
        let bytes = cursor.collect().await?;
        Ok(bytes.to_vec())
    }
}
```

### Step 1.6: Implement Health Handler

**File**: `src/api/handlers/health.rs`

```rust
use axum::Json;
use serde::Serialize;

#[derive(Serialize)]
pub struct HealthResponse {
    status: &'static str,
    version: &'static str,
}

pub async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}
```

### Step 1.7: Implement Routes and State

**File**: `src/api/routes.rs`

```rust
use axum::{routing::get, Router};
use std::sync::Arc;
use crate::api::state::AppState;
use crate::api::handlers;

pub fn create_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(handlers::health::health))
        .with_state(state)
}
```

**File**: `src/api/state.rs`

```rust
use crate::db::client::DbClient;

pub struct AppState {
    pub db: DbClient,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            db: DbClient::new(),
        }
    }
}
```

### Step 1.8: Implement main.rs

**File**: `src/main.rs`

```rust
mod api;
mod config;
mod db;
mod error;
mod models;
mod query;
mod services;
mod validation;

use std::sync::Arc;
use tokio::net::TcpListener;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use crate::api::{routes::create_router, state::AppState};
use crate::config::CONFIG;

#[tokio::main]
async fn main() {
    // Initialize tracing
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "info".into()))
        .with(tracing_subscriber::fmt::layer())
        .init();

    // Create application state
    let state = Arc::new(AppState::new());

    // Build router with middleware
    let app = create_router(state)
        .layer(TraceLayer::new_for_http())
        .layer(CorsLayer::new()
            .allow_origin(Any)
            .allow_methods(Any)
            .allow_headers(Any));

    // Start server
    let addr = format!("{}:{}", CONFIG.server_host, CONFIG.server_port);
    tracing::info!("Starting server on {}", addr);

    let listener = TcpListener::bind(&addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
```

### Step 1.9: Create Module Files

Create `mod.rs` files for each module exposing public items.

### Verification

```bash
cargo build
cargo run &
curl http://localhost:3000/health
# Expected: {"status":"ok","version":"0.1.0"}
```

---

## Phase 2: Metadata Endpoints

**Goal**: Implement `/v1/corpora` and `/v1/editions` endpoints.

### Step 2.1: Define Domain Models

**File**: `src/models/domain.rs`

```rust
use serde::Serialize;

#[derive(Serialize)]
pub struct CorporaResponse {
    pub corpora: Vec<Corpus>,
}

#[derive(Serialize)]
pub struct Corpus {
    pub id: String,
    pub name: String,
    pub books: Vec<Book>,
}

#[derive(Serialize)]
pub struct Book {
    pub id: u32,
    pub name: String,
    pub abbreviation: String,
    pub chapters: u32,
}

#[derive(Serialize)]
pub struct EditionsResponse {
    pub editions: Vec<Edition>,
}

#[derive(Serialize)]
pub struct Edition {
    pub slug: String,
    pub shortname: String,
    pub title: String,
    pub language: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
}
```

### Step 2.2: Implement Corpora Handler

**File**: `src/api/handlers/corpora.rs`

The corpora data is static (book lists don't change), so we return hardcoded data:

```rust
use axum::Json;
use crate::models::domain::{CorporaResponse, Corpus, Book};

pub async fn get_corpora() -> Json<CorporaResponse> {
    Json(CorporaResponse {
        corpora: vec![
            Corpus {
                id: "bible".into(),
                name: "Bible".into(),
                books: get_bible_books(),
            },
            Corpus {
                id: "af".into(),
                name: "Apostolic Fathers".into(),
                books: get_af_books(),
            },
        ],
    })
}

fn get_bible_books() -> Vec<Book> {
    vec![
        Book { id: 1, name: "Genesis".into(), abbreviation: "GEN".into(), chapters: 50 },
        Book { id: 2, name: "Exodus".into(), abbreviation: "EXO".into(), chapters: 40 },
        // ... all 66 books
        Book { id: 40, name: "Matthew".into(), abbreviation: "MAT".into(), chapters: 28 },
        // etc.
    ]
}

fn get_af_books() -> Vec<Book> {
    vec![
        Book { id: 1001, name: "1 Clement".into(), abbreviation: "1CL".into(), chapters: 65 },
        // ... other AF works
    ]
}
```

### Step 2.3: Implement Editions Handler

**File**: `src/api/handlers/editions.rs`

Query ClickHouse for available editions:

```rust
use axum::{extract::{Query, State}, Json};
use serde::Deserialize;
use std::sync::Arc;
use clickhouse::Row;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{EditionsResponse, Edition};

#[derive(Deserialize)]
pub struct EditionsParams {
    pub corpus: Option<String>,
    pub language: Option<String>,
}

#[derive(Row, Deserialize)]
struct EditionRow {
    edition_slug: String,
}

pub async fn get_editions(
    State(state): State<Arc<AppState>>,
    Query(params): Query<EditionsParams>,
) -> Result<Json<EditionsResponse>, AppError> {
    // Query distinct editions from text_units
    let rows: Vec<EditionRow> = state.db
        .query_fetch_all("SELECT DISTINCT edition_slug FROM text_units ORDER BY edition_slug")
        .await?;

    // Map to Edition structs (parse slug for metadata)
    let editions: Vec<Edition> = rows.into_iter()
        .filter_map(|row| parse_edition_slug(&row.edition_slug))
        .filter(|e| {
            params.corpus.as_ref().map_or(true, |c| e.slug.starts_with(c)) &&
            params.language.as_ref().map_or(true, |l| &e.language == l)
        })
        .collect();

    Ok(Json(EditionsResponse { editions }))
}

fn parse_edition_slug(slug: &str) -> Option<Edition> {
    // Parse "bible.sblgnt" -> corpus=bible, shortname=sblgnt
    let parts: Vec<&str> = slug.splitn(2, '.').collect();
    if parts.len() != 2 {
        return None;
    }

    Some(Edition {
        slug: slug.to_string(),
        shortname: parts[1].to_uppercase(),
        title: format_title(parts[1]),
        language: infer_language(parts[1]),
        license: None,
    })
}
```

### Step 2.4: Add Routes

Update `src/api/routes.rs`:

```rust
.route("/v1/corpora", get(handlers::corpora::get_corpora))
.route("/v1/editions", get(handlers::editions::get_editions))
```

### Verification

```bash
curl http://localhost:3000/v1/corpora
curl http://localhost:3000/v1/editions
curl "http://localhost:3000/v1/editions?language=grc"
```

---

## Phase 3: Reference Parsing

**Goal**: Implement reference string parsing for use in text and search endpoints.

### Step 3.1: Define Reference Types

**File**: `src/models/reference.rs`

```rust
use crate::error::AppError;
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::HashMap;

/// Parsed reference with book ID and chapter/verse bounds
#[derive(Debug, Clone)]
pub struct ParsedReference {
    pub book_id: u32,
    pub book_name: String,
    pub start_chapter: u32,
    pub start_verse: Option<u32>,
    pub end_chapter: u32,
    pub end_verse: Option<u32>,
}

impl ParsedReference {
    /// Generate SQL WHERE clause for ref_path array comparison
    pub fn to_ref_path_condition(&self, column: &str) -> String {
        let start = self.start_ref_path();
        let end = self.end_ref_path();
        format!("{} >= {} AND {} < {}", column, start, column, end)
    }

    fn start_ref_path(&self) -> String {
        match self.start_verse {
            Some(v) => format!("[{}, {}, {}]", self.book_id, self.start_chapter, v),
            None => format!("[{}, {}]", self.book_id, self.start_chapter),
        }
    }

    fn end_ref_path(&self) -> String {
        match self.end_verse {
            Some(v) => format!("[{}, {}, {}]", self.book_id, self.end_chapter, v + 1),
            None => format!("[{}, {}]", self.book_id, self.end_chapter + 1),
        }
    }
}

/// Book name to ID mapping
static BOOK_MAP: Lazy<HashMap<String, (u32, &'static str)>> = Lazy::new(|| {
    let mut m = HashMap::new();
    // Old Testament
    m.insert("gen".into(), (1, "Genesis"));
    m.insert("genesis".into(), (1, "Genesis"));
    m.insert("exo".into(), (2, "Exodus"));
    m.insert("exodus".into(), (2, "Exodus"));
    // ... continue for all books
    // New Testament
    m.insert("mat".into(), (40, "Matthew"));
    m.insert("matthew".into(), (40, "Matthew"));
    m.insert("matt".into(), (40, "Matthew"));
    m.insert("mrk".into(), (41, "Mark"));
    m.insert("mark".into(), (41, "Mark"));
    // ... continue for all books
    m
});

/// Parse a reference string like "MAT 5" or "MAT 5:1-10"
pub fn parse_reference(input: &str) -> Result<ParsedReference, AppError> {
    static REF_REGEX: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^([A-Za-z0-9]+)\s+(\d+)(?::(\d+)(?:-(?:(\d+):)?(\d+))?)?$").unwrap()
    });

    let input = input.trim();
    let caps = REF_REGEX.captures(input)
        .ok_or_else(|| AppError::InvalidReference(format!("Invalid format: {}", input)))?;

    let book_str = caps.get(1).unwrap().as_str().to_lowercase();
    let (book_id, book_name) = BOOK_MAP.get(&book_str)
        .ok_or_else(|| AppError::InvalidReference(format!("Unknown book: {}", book_str)))?;

    let start_chapter: u32 = caps.get(2).unwrap().as_str().parse().unwrap();
    let start_verse: Option<u32> = caps.get(3).map(|m| m.as_str().parse().unwrap());
    let end_chapter: u32 = caps.get(4)
        .map(|m| m.as_str().parse().unwrap())
        .unwrap_or(start_chapter);
    let end_verse: Option<u32> = caps.get(5)
        .map(|m| m.as_str().parse().unwrap())
        .or(start_verse);

    Ok(ParsedReference {
        book_id: *book_id,
        book_name: book_name.to_string(),
        start_chapter,
        start_verse,
        end_chapter,
        end_verse,
    })
}
```

### Step 3.2: Add Validation Module

**File**: `src/validation/mod.rs`

```rust
use crate::error::AppError;
use once_cell::sync::Lazy;
use regex::Regex;

/// Validate and parse comma-separated edition list
pub fn validate_editions(input: &str) -> Result<Vec<String>, AppError> {
    static EDITION_REGEX: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^[a-zA-Z0-9._-]+$").unwrap()
    });

    let editions: Vec<String> = input
        .split(',')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    if editions.is_empty() {
        return Err(AppError::BadRequest("No editions specified".into()));
    }

    for edition in &editions {
        if !EDITION_REGEX.is_match(edition) {
            return Err(AppError::BadRequest(format!("Invalid edition: {}", edition)));
        }
    }

    Ok(editions)
}

/// Escape a string for safe SQL interpolation
pub fn escape_sql_string(input: &str) -> String {
    input.replace('\'', "''").replace('\\', "\\\\")
}

/// Validate a feature field name
pub fn validate_field_name(input: &str) -> Result<&str, AppError> {
    static FIELD_REGEX: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^[a-zA-Z_][a-zA-Z0-9_]*$").unwrap()
    });

    if !FIELD_REGEX.is_match(input) {
        return Err(AppError::BadRequest(format!("Invalid field name: {}", input)));
    }

    // Blocklist internal columns
    const BLOCKED: &[&str] = &["edition_slug", "token_id", "ref_path"];
    if BLOCKED.contains(&input) {
        return Err(AppError::BadRequest(format!("Cannot search on field: {}", input)));
    }

    Ok(input)
}
```

### Verification

Unit tests for reference parsing:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_chapter() {
        let r = parse_reference("MAT 5").unwrap();
        assert_eq!(r.book_id, 40);
        assert_eq!(r.start_chapter, 5);
        assert_eq!(r.start_verse, None);
    }

    #[test]
    fn test_parse_verse() {
        let r = parse_reference("MAT 5:3").unwrap();
        assert_eq!(r.start_verse, Some(3));
        assert_eq!(r.end_verse, Some(3));
    }

    #[test]
    fn test_parse_range() {
        let r = parse_reference("MAT 5:1-10").unwrap();
        assert_eq!(r.start_verse, Some(1));
        assert_eq!(r.end_verse, Some(10));
    }
}
```

---

## Phase 4: Text Retrieval Endpoints

**Goal**: Implement `/v1/text`, `/v1/editions/{slug}/tokens/{id}`, and `/v1/editions/{slug}/notes/{id}`.

### Step 4.1: Implement Query Builder

**File**: `src/query/builder.rs`

```rust
/// Fluent SQL query builder
#[derive(Default)]
pub struct QueryBuilder {
    select: Vec<String>,
    from: String,
    joins: Vec<String>,
    where_clauses: Vec<String>,
    group_by: Vec<String>,
    having: Vec<String>,
    order_by: Vec<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

impl QueryBuilder {
    pub fn new(table: &str) -> Self {
        Self {
            from: table.to_string(),
            ..Default::default()
        }
    }

    pub fn select(mut self, col: impl Into<String>) -> Self {
        self.select.push(col.into());
        self
    }

    pub fn join(mut self, join_clause: impl Into<String>) -> Self {
        self.joins.push(join_clause.into());
        self
    }

    pub fn where_clause(mut self, clause: impl Into<String>) -> Self {
        self.where_clauses.push(clause.into());
        self
    }

    pub fn where_in(mut self, column: &str, values: &[String]) -> Self {
        if !values.is_empty() {
            let list = values.iter()
                .map(|v| format!("'{}'", v))
                .collect::<Vec<_>>()
                .join(", ");
            self.where_clauses.push(format!("{} IN ({})", column, list));
        }
        self
    }

    pub fn group_by(mut self, col: impl Into<String>) -> Self {
        self.group_by.push(col.into());
        self
    }

    pub fn having(mut self, clause: impl Into<String>) -> Self {
        self.having.push(clause.into());
        self
    }

    pub fn order_by(mut self, col: impl Into<String>) -> Self {
        self.order_by.push(col.into());
        self
    }

    pub fn limit(mut self, n: u32) -> Self {
        self.limit = Some(n);
        self
    }

    pub fn offset(mut self, n: u32) -> Self {
        self.offset = Some(n);
        self
    }

    pub fn build(self) -> String {
        let mut sql = format!(
            "SELECT {} FROM {}",
            if self.select.is_empty() { "*".into() } else { self.select.join(", ") },
            self.from
        );

        for join in self.joins {
            sql.push(' ');
            sql.push_str(&join);
        }

        if !self.where_clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&self.where_clauses.join(" AND "));
        }

        if !self.group_by.is_empty() {
            sql.push_str(" GROUP BY ");
            sql.push_str(&self.group_by.join(", "));
        }

        if !self.having.is_empty() {
            sql.push_str(" HAVING ");
            sql.push_str(&self.having.join(" AND "));
        }

        if !self.order_by.is_empty() {
            sql.push_str(" ORDER BY ");
            sql.push_str(&self.order_by.join(", "));
        }

        if let Some(limit) = self.limit {
            sql.push_str(&format!(" LIMIT {}", limit));
        }

        if let Some(offset) = self.offset {
            sql.push_str(&format!(" OFFSET {}", offset));
        }

        sql
    }
}
```

### Step 4.2: Implement Text Service

**File**: `src/services/text_service.rs`

```rust
use serde::Deserialize;
use clickhouse::Row;

use crate::db::client::DbClient;
use crate::error::AppError;
use crate::models::reference::ParsedReference;

#[derive(Row, Deserialize, Debug)]
pub struct TextUnitRow {
    pub edition_slug: String,
    pub ref_display_label: String,
    pub master_ref_start: u32,
    pub content_html: Option<String>,
    pub content_json: Option<String>,
    pub segment_type: String,
    pub local_sequence: u32,
}

pub struct TextService {
    db: DbClient,
}

impl TextService {
    pub fn new(db: DbClient) -> Self {
        Self { db }
    }

    /// Fetch text using skeleton/driver pattern
    pub async fn get_text(
        &self,
        editions: &[String],
        reference: &ParsedReference,
    ) -> Result<Vec<TextUnitRow>, AppError> {
        let driver = &editions[0];
        let ref_condition = reference.to_ref_path_condition("ref_path");

        // Build query with skeleton/driver pattern
        let sql = format!(
            r#"
            WITH base_skeleton AS (
                SELECT master_ref_start, local_sequence AS sort_order
                FROM text_units
                WHERE edition_slug = '{driver}'
                  AND {ref_condition}
            )
            SELECT t.edition_slug, t.ref_display_label, t.master_ref_start,
                   t.content_html, t.content_json, t.segment_type, t.local_sequence
            FROM text_units t
            JOIN base_skeleton b ON t.master_ref_start = b.master_ref_start
            WHERE t.edition_slug IN ({edition_list})
            ORDER BY b.sort_order, t.edition_slug
            "#,
            driver = driver,
            ref_condition = ref_condition,
            edition_list = editions.iter()
                .map(|e| format!("'{}'", e))
                .collect::<Vec<_>>()
                .join(", ")
        );

        let rows: Vec<TextUnitRow> = self.db.query_fetch_all(&sql).await?;
        Ok(rows)
    }
}
```

### Step 4.3: Implement Text Handler

**File**: `src/api/handlers/text.rs`

```rust
use axum::{extract::{Query, State}, Json};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::collections::HashMap;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::reference::parse_reference;
use crate::validation::validate_editions;

#[derive(Deserialize)]
pub struct TextParams {
    #[serde(rename = "ref")]
    pub reference: String,
    pub editions: String,
}

#[derive(Serialize)]
pub struct TextResponse {
    pub range: RangeInfo,
    pub rows: Vec<Vec<EditionContent>>,
}

#[derive(Serialize)]
pub struct RangeInfo {
    pub start: String,
    pub end: String,
}

#[derive(Serialize)]
#[serde(tag = "type")]
pub enum EditionContent {
    #[serde(rename = "content")]
    Content {
        edition: String,
        display_ref: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        content_html: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        content_json: Option<serde_json::Value>,
    },
}

pub async fn get_text(
    State(state): State<Arc<AppState>>,
    Query(params): Query<TextParams>,
) -> Result<Json<TextResponse>, AppError> {
    // Validate inputs
    let editions = validate_editions(&params.editions)?;
    let reference = parse_reference(&params.reference)?;

    // Fetch text
    let rows = state.text_service.get_text(&editions, &reference).await?;

    // Group by master_ref_start to create aligned rows
    let mut grouped: HashMap<u32, Vec<_>> = HashMap::new();
    for row in rows {
        grouped.entry(row.master_ref_start).or_default().push(row);
    }

    // Convert to response format, maintaining order
    let mut result_rows: Vec<_> = grouped.into_iter().collect();
    result_rows.sort_by_key(|(_, v)| v.first().map(|r| r.local_sequence).unwrap_or(0));

    let rows: Vec<Vec<EditionContent>> = result_rows.into_iter()
        .map(|(_, units)| {
            units.into_iter()
                .map(|u| EditionContent::Content {
                    edition: u.edition_slug,
                    display_ref: parse_display_ref(&u.ref_display_label),
                    content_html: u.content_html,
                    content_json: u.content_json.and_then(|s| serde_json::from_str(&s).ok()),
                })
                .collect()
        })
        .collect();

    Ok(Json(TextResponse {
        range: RangeInfo {
            start: format_ref(&reference, true),
            end: format_ref(&reference, false),
        },
        rows,
    }))
}

fn parse_display_ref(label: &str) -> Vec<String> {
    label.split_whitespace().map(String::from).collect()
}

fn format_ref(r: &crate::models::reference::ParsedReference, start: bool) -> String {
    if start {
        match r.start_verse {
            Some(v) => format!("{} {}:{}", r.book_name, r.start_chapter, v),
            None => format!("{} {}", r.book_name, r.start_chapter),
        }
    } else {
        match r.end_verse {
            Some(v) => format!("{} {}:{}", r.book_name, r.end_chapter, v),
            None => format!("{} {}", r.book_name, r.end_chapter),
        }
    }
}
```

### Step 4.4: Implement Token Handler

**File**: `src/api/handlers/tokens.rs`

```rust
use axum::{extract::{Path, State}, Json};
use clickhouse::Row;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::api::state::AppState;
use crate::error::AppError;

#[derive(Row, Deserialize, Serialize)]
pub struct TokenData {
    pub token_id: u32,
    pub surface_text: String,
    pub lexeme: Option<String>,
    pub gloss: Option<String>,
    pub part_of_speech: Option<String>,
    // Add other morphological features as needed
}

pub async fn get_token(
    State(state): State<Arc<AppState>>,
    Path((slug, token_id)): Path<(String, u32)>,
) -> Result<Json<TokenData>, AppError> {
    let sql = format!(
        "SELECT token_id, surface_text, lexeme, gloss, part_of_speech \
         FROM tokens WHERE edition_slug = '{}' AND token_id = {}",
        slug, token_id
    );

    let token: Option<TokenData> = state.db.query_fetch_optional(&sql).await?;

    token
        .map(Json)
        .ok_or_else(|| AppError::NotFound(format!("Token {} not found in {}", token_id, slug)))
}
```

### Step 4.5: Implement Notes Handler

**File**: `src/api/handlers/notes.rs`

```rust
use axum::{extract::{Path, State}, Json};
use clickhouse::Row;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::api::state::AppState;
use crate::error::AppError;

#[derive(Row, Deserialize, Serialize)]
pub struct NoteData {
    pub note_id: String,
    pub note_type: String,
    pub content_html: String,
}

pub async fn get_note(
    State(state): State<Arc<AppState>>,
    Path((slug, note_id)): Path<(String, String)>,
) -> Result<Json<NoteData>, AppError> {
    let sql = format!(
        "SELECT note_id, note_type, content_html \
         FROM footnotes WHERE source_slug = '{}' AND note_id = '{}'",
        slug, note_id
    );

    let note: Option<NoteData> = state.db.query_fetch_optional(&sql).await?;

    note
        .map(Json)
        .ok_or_else(|| AppError::NotFound(format!("Note {} not found in {}", note_id, slug)))
}
```

### Step 4.6: Update Routes

```rust
.route("/v1/text", get(handlers::text::get_text))
.route("/v1/editions/:slug/tokens/:token_id", get(handlers::tokens::get_token))
.route("/v1/editions/:slug/notes/:note_id", get(handlers::notes::get_note))
```

### Verification

```bash
curl "http://localhost:3000/v1/text?ref=MAT%205&editions=sblgnt,net"
curl "http://localhost:3000/v1/editions/bible.sblgnt/tokens/12345"
curl "http://localhost:3000/v1/editions/bible.sblgnt/notes/1000153230512364695"
```

---

## Phase 5: Search Endpoint

**Goal**: Implement `/v1/search` with multi-term search and scope filtering.

### Step 5.1: Define Search Types

**File**: `src/models/search.rs`

```rust
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct SearchTerm {
    pub id: String,
    pub inverted: bool,
    pub features: HashMap<String, String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchScope {
    Clause,
    Sentence,
    Verse,
    Parallel,
}

impl SearchScope {
    pub fn to_column(&self) -> &'static str {
        match self {
            SearchScope::Clause => "clause_node_id",
            SearchScope::Sentence => "sentence_node_id",
            SearchScope::Verse => "arrayStringConcat(ref_path, '-')",
            SearchScope::Parallel => "master_ref_node_id",
        }
    }
}

/// Parse search terms from query parameters
/// Format: t.0.id=t1&t.0.features.part_of_speech=noun&t.0.inverted=false
pub fn parse_search_terms(params: &HashMap<String, String>) -> Vec<SearchTerm> {
    let mut terms: HashMap<usize, SearchTerm> = HashMap::new();

    for (key, value) in params {
        if !key.starts_with("t.") {
            continue;
        }

        let parts: Vec<&str> = key.splitn(4, '.').collect();
        if parts.len() < 3 {
            continue;
        }

        let index: usize = match parts[1].parse() {
            Ok(i) => i,
            Err(_) => continue,
        };

        let term = terms.entry(index).or_insert_with(|| SearchTerm {
            id: format!("t{}", index),
            inverted: false,
            features: HashMap::new(),
        });

        match parts[2] {
            "id" => term.id = value.clone(),
            "inverted" => term.inverted = value == "true",
            "features" if parts.len() == 4 => {
                term.features.insert(parts[3].to_string(), value.clone());
            }
            _ => {}
        }
    }

    let mut result: Vec<_> = terms.into_iter().collect();
    result.sort_by_key(|(i, _)| *i);
    result.into_iter().map(|(_, t)| t).collect()
}
```

### Step 5.2: Implement Search Query Builder

**File**: `src/query/search.rs`

```rust
use crate::models::reference::ParsedReference;
use crate::models::search::{SearchScope, SearchTerm};
use crate::validation::escape_sql_string;

pub struct SearchQueryBuilder {
    pub edition_slug: String,
    pub scope: SearchScope,
    pub terms: Vec<SearchTerm>,
    pub reference: Option<ParsedReference>,
    pub page_size: u32,
    pub page: u32,
}

impl SearchQueryBuilder {
    pub fn build(&self) -> String {
        let scope_col = self.scope.to_column();

        // Build SELECT clause with groupArray for each term
        let mut selects = vec![
            format!("{} AS scope_id", scope_col),
            "min(master_ref_node_id) AS sort_key".into(),
            "groupArray(token_id) AS all_tokens".into(),
        ];

        let mut having_clauses = vec![];
        let mut positive_term_aliases = vec![];

        for (i, term) in self.terms.iter().enumerate() {
            let alias = format!("t{}", i);
            let filter = self.build_term_filter(term);

            selects.push(format!(
                "groupArray(token_id) FILTER (WHERE {}) AS {}",
                filter, alias
            ));

            if term.inverted {
                having_clauses.push(format!("length({}) = 0", alias));
            } else {
                having_clauses.push(format!("length({}) >= 1", alias));
                positive_term_aliases.push(alias);
            }
        }

        // WHERE clause
        let mut where_clauses = vec![
            format!("edition_slug = '{}'", escape_sql_string(&self.edition_slug))
        ];

        if let Some(ref parsed_ref) = self.reference {
            where_clauses.push(parsed_ref.to_ref_path_condition("ref_path"));
        }

        // Add set_cover_possible check for positive terms
        if positive_term_aliases.len() > 1 {
            having_clauses.push(format!(
                "set_cover_possible([{}]) = 1",
                positive_term_aliases.join(", ")
            ));
        }

        // Build complete query
        format!(
            r#"
            SELECT {selects}, count(*) OVER () AS total_count
            FROM tokens
            WHERE {where_clause}
            GROUP BY {scope_col}
            HAVING {having}
            ORDER BY sort_key ASC
            LIMIT {limit} OFFSET {offset}
            "#,
            selects = selects.join(", "),
            where_clause = where_clauses.join(" AND "),
            scope_col = scope_col,
            having = having_clauses.join(" AND "),
            limit = self.page_size,
            offset = self.page * self.page_size,
        )
    }

    fn build_term_filter(&self, term: &SearchTerm) -> String {
        if term.features.is_empty() {
            return "1=1".into();
        }

        term.features.iter()
            .map(|(field, value)| {
                // Handle special column names (case_ instead of case)
                let col = if field == "case" { "case_" } else { field };
                format!("`{}` = '{}'", col, escape_sql_string(value))
            })
            .collect::<Vec<_>>()
            .join(" AND ")
    }
}
```

### Step 5.3: Implement Search Service

**File**: `src/services/search_service.rs`

```rust
use serde::Deserialize;
use clickhouse::Row;

use crate::db::client::DbClient;
use crate::error::AppError;
use crate::models::reference::ParsedReference;
use crate::models::search::{SearchScope, SearchTerm};
use crate::query::search::SearchQueryBuilder;

#[derive(Row, Deserialize, Debug)]
pub struct SearchResultRow {
    pub scope_id: String,
    pub sort_key: u32,
    pub all_tokens: Vec<u32>,
    pub total_count: u64,
    // Term arrays (t0, t1, etc.) are handled dynamically
}

pub struct SearchService {
    db: DbClient,
}

impl SearchService {
    pub fn new(db: DbClient) -> Self {
        Self { db }
    }

    pub async fn search(
        &self,
        edition: &str,
        scope: SearchScope,
        terms: Vec<SearchTerm>,
        reference: Option<ParsedReference>,
        page: u32,
        page_size: u32,
    ) -> Result<(Vec<SearchResultRow>, u64), AppError> {
        let builder = SearchQueryBuilder {
            edition_slug: edition.to_string(),
            scope,
            terms,
            reference,
            page_size,
            page,
        };

        let sql = builder.build();
        tracing::debug!("Search query: {}", sql);

        let rows: Vec<SearchResultRow> = self.db.query_fetch_all(&sql).await?;

        let total = rows.first().map(|r| r.total_count).unwrap_or(0);

        Ok((rows, total))
    }
}
```

### Step 5.4: Implement Search Handler

**File**: `src/api/handlers/search.rs`

```rust
use axum::{extract::{Query, State}, Json};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::reference::parse_reference;
use crate::models::search::{parse_search_terms, SearchScope};
use crate::validation::validate_editions;

#[derive(Deserialize)]
pub struct SearchParams {
    pub editions: String,
    #[serde(default)]
    pub range: Option<String>,
    #[serde(default = "default_scope")]
    pub scope: SearchScope,
    #[serde(default)]
    pub page: u32,
    #[serde(default = "default_page_size")]
    pub page_size: u32,
    #[serde(flatten)]
    pub other: HashMap<String, String>,
}

fn default_scope() -> SearchScope {
    SearchScope::Clause
}

fn default_page_size() -> u32 {
    10
}

#[derive(Serialize)]
pub struct SearchResponse {
    pub total_results: u64,
    pub page: u32,
    pub page_size: u32,
    pub results: Vec<SearchResult>,
}

#[derive(Serialize)]
pub struct SearchResult {
    pub scope_ref: String,
    pub tokens: Vec<u32>,
}

pub async fn search(
    State(state): State<Arc<AppState>>,
    Query(params): Query<SearchParams>,
) -> Result<Json<SearchResponse>, AppError> {
    // Validate inputs
    let editions = validate_editions(&params.editions)?;
    let edition = &editions[0]; // Primary edition for search

    let reference = match &params.range {
        Some(r) => Some(parse_reference(r)?),
        None => None,
    };

    let terms = parse_search_terms(&params.other);
    if terms.is_empty() {
        return Err(AppError::BadRequest("No search terms provided".into()));
    }

    // Validate page_size bounds
    let page_size = params.page_size.min(100);

    // Execute search
    let (rows, total) = state.search_service
        .search(edition, params.scope, terms, reference, params.page, page_size)
        .await?;

    // Convert to response
    let results: Vec<SearchResult> = rows.into_iter()
        .map(|r| SearchResult {
            scope_ref: r.scope_id,
            tokens: r.all_tokens,
        })
        .collect();

    Ok(Json(SearchResponse {
        total_results: total,
        page: params.page,
        page_size,
        results,
    }))
}
```

### Step 5.5: Update Routes

```rust
.route("/v1/search", get(handlers::search::search))
```

### Step 5.6: Update AppState with Services

**File**: `src/api/state.rs`

```rust
use crate::db::client::DbClient;
use crate::services::text_service::TextService;
use crate::services::search_service::SearchService;

pub struct AppState {
    pub db: DbClient,
    pub text_service: TextService,
    pub search_service: SearchService,
}

impl AppState {
    pub fn new() -> Self {
        let db = DbClient::new();
        Self {
            text_service: TextService::new(db.clone()),
            search_service: SearchService::new(db.clone()),
            db,
        }
    }
}
```

### Verification

```bash
# Find nominative nouns in Matthew 5
curl "http://localhost:3000/v1/search?editions=bible.sblgnt&range=MAT%205&scope=clause&t.0.features.part_of_speech=noun&t.0.features.case=nom"

# Find clauses with both a noun and a verb
curl "http://localhost:3000/v1/search?editions=bible.sblgnt&scope=clause&t.0.features.part_of_speech=noun&t.1.features.part_of_speech=verb"

# Find aorist verbs (inverted: find where there are NO aorist verbs)
curl "http://localhost:3000/v1/search?editions=bible.sblgnt&scope=sentence&t.0.features.part_of_speech=verb&t.0.features.tense=aor&t.0.inverted=true"
```

---

## Phase 6: Lexicon Endpoints

**Goal**: Implement lexicon browsing and token-level lexicon lookup using `lexicon_entries`, `lexicon_token_lookup`, and `lexicon_lexeme_lookup`.

### Step 6.1: Add DB Row Models

**File**: `src/db/models.rs`

```rust
/// Full row from lexicon_entries
#[derive(Debug, Clone, Row, Deserialize)]
pub struct LexiconEntryRow {
    pub lexicon_slug: String,
    pub entry_id: u32,
    pub original_id: String,
    pub headword: String,
    pub headword_normalized: String,
    pub part_of_speech: String,
    pub sort_key: String,
    pub parent_entry_id: String,
    pub html_content: String,
    pub source_page_ref: String,
    pub strongs_numbers: Vec<String>,
}

/// Slim join result from lexicon_token_lookup → lexicon_entries
#[derive(Debug, Clone, Row, Deserialize)]
pub struct LexiconEntryRefRow {
    pub lexicon_slug: String,
    pub entry_id: u32,
    pub headword: String,
    pub part_of_speech: String,
    pub anchor_id: String,
}
```

### Step 6.2: Add Domain Models

**File**: `src/models/domain.rs`

```rust
pub struct LexiconsResponse { pub lexicons: Vec<String> }

pub struct LexiconEntryRef {
    pub lexicon_slug: String,
    pub entry_id: u32,
    pub headword: String,
    pub part_of_speech: String,
    // Skipped when empty — forward-compatible for lexicon_entry_anchors
    pub anchor_id: Option<String>,
}

pub struct LexiconEntry {
    pub lexicon_slug: String,
    pub entry_id: u32,
    pub original_id: String,
    pub headword: String,
    pub part_of_speech: String,
    pub html_content: String,
    pub strongs_numbers: Vec<String>,
}

pub struct LexiconEntryResponse { pub entry: LexiconEntry }
```

`TokenResponse` is extended with:
```rust
#[serde(skip_serializing_if = "Option::is_none")]
pub lexicon_entries: Option<Vec<LexiconEntryRef>>,
```

### Step 6.3: Implement LexiconService

**File**: `src/services/lexicon_service.rs`

Three methods:
- `get_lexicon_slugs()` — `SELECT DISTINCT lexicon_slug FROM lexicon_entries ORDER BY lexicon_slug`
- `get_entries_for_token(corpus_slug, token_id)` — joins `lexicon_token_lookup` → `lexicon_entries`; returns all lexicons for that token
- `get_entry(lexicon_slug, entry_id)` — fetches single full `LexiconEntryRow`; returns `Option`

### Step 6.4: Extend Token Handler

**File**: `src/api/handlers/tokens.rs`

Add `Query<TokenParams>` extractor with `include: Option<String>`. When `include=lexicon`, call `lexicon_service.get_entries_for_token` and attach results as `lexicon_entries` on `TokenResponse`. Returns `None` (field omitted) if no entries found.

### Step 6.5: Implement Lexicon Handlers

**File**: `src/api/handlers/lexicon.rs`

- `get_lexicons` — returns `LexiconsResponse` with all distinct slugs
- `get_lexicon_entry` — path `{lexicon_slug}/{entry_id: u32}`, returns full entry HTML; 404 on miss

### Step 6.6: Register Routes

```rust
.route("/v1/lexicons", get(handlers::lexicon::get_lexicons))
.route(
    "/v1/lexicons/{lexicon_slug}/entries/{entry_id}",
    get(handlers::lexicon::get_lexicon_entry),
)
```

### Verification

```bash
# List available lexicons
curl http://localhost:3000/v1/lexicons

# Token morphology only (unchanged)
curl "http://localhost:3000/v1/editions/bible.sblgnt/tokens/12345"

# Token with slim lexicon entry references (link data only — no HTML)
curl "http://localhost:3000/v1/editions/bible.sblgnt/tokens/12345?include=lexicon"

# Full entry HTML content
curl "http://localhost:3000/v1/lexicons/lexicon.sdbg/entries/2456"
```

---

## Phase 7: Lexeme Profiles

**Goal**: An analytical view of a word beyond its morphology: how often, where, in which paradigm cells, with which neighbours.

**File**: `src/services/lexeme_service.rs`, `src/api/handlers/lexemes.rs`

The subject is the word in a language; editions are *witnesses* to a corpus. By default the population is every word-level edition in the lexeme's language with one witness per book (variant texts such as `bible.rahlfs_lxx.jdg_a` are excluded unless named in `witnesses`), narrowed by `range`. Rank, density and distribution are relative to that population, which is what "how is this word used in Paul" asks.

Artifact-only (needs `ARTIFACT_DIR`). Nothing is precomputed on disk: the spellings' posting bitmaps are intersected with the population's tokens (and with the range mask) and every section is a pass over that set. Startup tables, built once on first request: token -> (book, chapter) per edition using the edition's own tradition, token totals per chapter (the density denominator), scope-id sets per syntactic level, per-lexeme counts, and normalized-form -> spellings per edition.

**Identity.** The profile is keyed on `lexeme_normalized`, the identity key the data pipeline computes (`data3/lib/lexicon_normalization.py::lexeme_key`): diacritics stripped, except for *contested* homographs (εἰς/εἷς, οὐ/οὗ, τίς/τις) which keep theirs; voice variants of one verb merged (φοβέομαι/φοβέω) and Macula's parenthesis lemmas reconciled via `data3/lib/lexeme_reconciliation.json`; Hebrew keyed on the pointed lexeme. The key is never shown. Each edition keeps the lemma its readers know; where one `label` is needed the New Testament tagger's spelling wins, then the LXX's, then the Apostolic Fathers'. The path segment may be any spelling in the cluster, the key itself, or an unaccented form (resolved diacritic-blind when unambiguous). The response lists `spellings` (every spelling sharing the key, per witness); several inside one witness are tagging noise worth fixing upstream.

`GET /v1/lexemes/{lexeme}` parameters:

| Parameter | Meaning |
|-----------|---------|
| `language` | `grc` or `hbo`; inferred from the lexeme's script when omitted. |
| `range` | Same vocabulary as `/v1/search`: corpora, books, chapter ranges. Restricts every section; whole-population figures in `summary` stay whole-population. |
| `witnesses` | Comma-separated editions to stand for the language, replacing the default selection. |
| `include` | `summary,distribution,morphology,paradigm,collocations,related,lexicon,forms`; default all but `forms`. |
| `by` | Distribution depth: `corpus`, `book`, `chapter` (default). |
| `facet` | Up to three features to cross-tabulate (`stem,tense`). |
| `window` | Collocation window, one of the search scopes: `phrase`, `clause` (default), `sentence`, `verse`. Only witnesses with data at that level are aggregated; the section names them in `editions` and the rest in `excluded`. |
| `limit` | Collocates returned, 1-100, default 30. |

Sections: `summary` (counts, density per 10k, rank and percentile among lexemes in scope, per-corpus densities, POS, gloss range, Louw-Nida codes), `distribution` (per corpus, per book in reading order, every chapter so a sparkline has its axis), `morphology` (value counts per feature), `paradigm` (heatmap-ready cross-tabs chosen by POS and language: tense×mood, person×number, tense×voice for Greek verbs; stem×form, person×number for Hebrew verbs; case×number and case×gender for nominals; axes in paradigm order), `facets` (caller's cross-tabs), `collocations` (counted once per window, scored by signed log-likelihood; skipped above 80k occurrences), `related` (`family`: bases, derivatives and siblings by form, from Strong's derivation notes for both languages plus a preverb heuristic for Greek verbs Strong's lacks, built by `data3/builders/lexeme_families`, each with the gloss its tokens in scope carry most often; `domains`: one row per semantic-domain code the word carries, Louw-Nida for Greek and SDBH for Hebrew (stamped per token by the BHSA builder from SDBH's sense references, whose word index counts a ketiv and its qere as two words). Each row gives the word's `count` and `share` in that domain, so a client can tell a main sense from one entered twice; the `synonyms` and `antonyms` SDBH lists for that sense (from `relations.tsv`, built alongside the families); and the domain's other `lexemes` ranked by log-likelihood of belonging to it rather than raw frequency, each with its `count` in the domain and its `total` in scope), `equivalents` (lemma-level equivalents in every aligned edition that has word-level data, in both directions: for a Hebrew word the Greek lemmas the Septuagint renders it with, for a Septuagint word the Hebrew lemmas it stands for, and the lemmas of any other witness aligned to the same original. Read from the partner edition's own morphology, so a row is a lemma carrying the spelling its tokens use most often and its commonest gloss, counted once per occurrence of the profiled word per lemma. `via` names the profiled word's editions the alignments came from, and `unaligned` counts only the occurrences in those editions: of BHSA, the Samaritan Pentateuch and the scrolls only BHSA is aligned to anything, and an occurrence in the Pentateuch says nothing about the partner. `renderings` (how each aligned translation words the occurrences, folded and grouped; see the reproducibility rule below) carries `aligned`, `unaligned` and `via` on the same terms. Reproducible with one `/v1/search`: the profiled key as a `lexeme_normalized` term carrying `aligned.lexeme_normalized=<row key>` and `aligned.edition=<edition>`, over the same witnesses and range -- the term's token count is the row's `count` and its total at `scope=parallel` its `verses`, because the predicate and the profile are the same family walk; `search_service::alignment_tests` asserts it), `lexicon` (entries for any counted spelling), `forms` (surface forms, opt-in).

Chapters are witness-local (LXX Psalm 118, not 119) so cells stack across editions only at book level. Any grouping of books (Pauline letters) is a client-side sum over the cells.

**Reproducibility rule.** Every number the profile shows must be reachable by a `/v1/search` the client can build from the response, so a user who sees a figure can go and look at the verses behind it. Summary and distribution: `searchEditions` = `population.witnesses`, the same `range`, `t.0.features.lexeme_normalized` = `key`. Collocations: `searchEditions` = `collocations.editions`, `scope` = `window`, `t.1.features.lexeme_normalized` = the collocate's `key`; the search's total equals the collocate's `count`. Related lexemes and family members carry a `key` for the same reason, and family members that do not occur in the population are not listed. Forms: the lemma's key plus `t.0.features.surface` = the form (forms are folded the way the search compares surfaces, so the token count is the form's `count`). Renderings: the lemma's key with `t.0.aligned.edition` = the translation and `t.0.aligned.rendering_group` = the group's `key` (a dictionary lemma such as `send`, or a lemmatised noun phrase such as `chief priest`; any member form names the same group) or `t.0.aligned.rendering` = one variant's value, computed by `Artifacts::renderings_of` and `Artifacts::rendering_key` on both sides (dictionary lemmas from the `lemmas.tsv` artifact, WordNet for English; see DESIGN.md 4.4); equivalents likewise with `aligned.lexeme_normalized` (see the section above). This is why there is no fallback to a coarser window and no positional window: a mixed or positional count answers a query nobody can pose.

### Verification

```bash
curl "http://localhost:3000/v1/lexemes/λόγος"
curl "http://localhost:3000/v1/lexemes/δικαιοσύνη?range=ROM,1CO,2CO,GAL,EPH,PHP,COL,1TH,2TH,1TI,2TI,TIT,PHM&include=summary,distribution&by=book"
curl "http://localhost:3000/v1/lexemes/ברא?window=phrase&facet=stem,verbal_form"
curl "http://localhost:3000/v1/lexemes/λόγος?witnesses=bible.rahlfs_lxx,bible.rahlfs_lxx.jdg_a&include=collocations&window=3"
```

---

## Complete Route Summary

| Route | Handler | Description |
|-------|---------|-------------|
| `GET /health` | `health::health` | Health check |
| `GET /v1/corpora` | `corpora::get_corpora` | List corpora and books |
| `GET /v1/editions` | `editions::get_editions` | List editions |
| `GET /v1/text` | `text::get_text` | Fetch parallel text |
| `GET /v1/page` | `page::get_page` | One chapter of one edition as its own USJ document (DESIGN.md 4.6) |
| `GET /v1/editions/:slug/tokens/:id` | `tokens::get_token` | Get token data; `?include=lexicon` for entry refs |
| `GET /v1/editions/:slug/notes/:id` | `notes::get_note` | Get footnote |
| `GET /v1/search` | `search::search` | Multi-term search |
| `GET /v1/features` | `features::get_features` | Features, values and scopes a search can use, per edition |
| `GET /v1/lexemes/:lexeme` | `lexemes::get_lexeme_profile` | Usage profile of a lexeme across its language; `?range=`, `?witnesses=`, `?facet=`, `?window=` |
| `GET /v1/lexicons` | `lexicon::get_lexicons` | List lexicon slugs |
| `GET /v1/lexicons/:slug/entries/:id` | `lexicon::get_lexicon_entry` | Full entry with HTML |

---

## Testing Checklist

- [ ] `cargo build` succeeds
- [ ] `cargo test` passes
- [ ] Health endpoint returns 200
- [ ] Corpora endpoint returns book list
- [ ] Editions endpoint returns available editions
- [ ] Text endpoint returns parallel text for MAT 5
- [ ] Token endpoint returns morphological data
- [ ] Token endpoint with `?include=lexicon` returns slim entry refs (no HTML)
- [ ] Search endpoint returns results with pagination
- [ ] Lexicons endpoint returns list of slugs
- [ ] Lexicon entry endpoint returns full HTML content
- [ ] Lexicon entry endpoint returns 404 for unknown entry
- [ ] Invalid references return 400 with helpful message
- [ ] Unknown editions return 404
- [ ] CORS headers present in responses
