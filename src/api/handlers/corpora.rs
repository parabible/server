use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use std::sync::Arc;
use utoipa::IntoParams;

use crate::api::state::AppState;
use crate::error::AppError;
use crate::models::domain::{CorporaResponse, Corpus};
use crate::validation::validate_editions;

#[derive(Deserialize, IntoParams)]
pub struct CorporaParams {
    /// Comma-separated list of edition slugs (e.g., "bible.sblgnt,bible.net")
    /// If provided, returns the union of books available in these editions.
    pub editions: Option<String>,
}

/// Get all available corpora and their books
#[utoipa::path(
    get,
    path = "/v1/corpora",
    params(CorporaParams),
    responses(
        (status = 200, description = "List of corpora with their books", body = CorporaResponse),
        (status = 400, description = "Invalid editions", body = crate::error::ErrorResponse),
        (status = 500, description = "Internal error", body = crate::error::ErrorResponse)
    ),
    tag = "Metadata"
)]
pub async fn get_corpora(
    State(state): State<Arc<AppState>>,
    Query(params): Query<CorporaParams>,
) -> Result<Json<CorporaResponse>, AppError> {
    let books = if let Some(ref editions_str) = params.editions {
        let editions = validate_editions(editions_str)?;
        state
            .edition_service
            .validate_existing_editions(&editions)
            .await?;
        state.text_service.get_books_for_editions(&editions).await?
    } else {
        state.text_service.get_all_books_with_max_chapters().await?
    };

    // Separate books into corpora based on their IDs
    let mut ot_books = Vec::new();
    let mut nt_books = Vec::new();
    let mut dc_books = Vec::new();
    let mut af_books = Vec::new();
    let mut philo_books = Vec::new();
    let mut josephus_books = Vec::new();

    for book in books {
        if book.id >= 1 && book.id <= 39 {
            ot_books.push(book);
        } else if book.id >= 40 && book.id <= 66 {
            nt_books.push(book);
        } else if book.id >= 67 && book.id <= 107 {
            dc_books.push(book);
        } else if book.id >= 1001 && book.id <= 1999 {
            af_books.push(book);
        } else if book.id >= 3001 && book.id <= 3999 {
            philo_books.push(book);
        } else if book.id >= 4001 && book.id <= 4999 {
            josephus_books.push(book);
        }
    }

    let mut corpora = Vec::new();

    if !ot_books.is_empty() {
        corpora.push(Corpus {
            id: "ot".into(),
            name: "Old Testament".into(),
            books: ot_books,
        });
    }

    if !nt_books.is_empty() {
        corpora.push(Corpus {
            id: "nt".into(),
            name: "New Testament".into(),
            books: nt_books,
        });
    }

    if !dc_books.is_empty() {
        corpora.push(Corpus {
            id: "dc".into(),
            name: "Deuterocanonical / Apocrypha".into(),
            books: dc_books,
        });
    }

    if !af_books.is_empty() {
        corpora.push(Corpus {
            id: "af".into(),
            name: "Apostolic Fathers".into(),
            books: af_books,
        });
    }

    if !philo_books.is_empty() {
        corpora.push(Corpus {
            id: "philo".into(),
            name: "Philo of Alexandria".into(),
            books: philo_books,
        });
    }

    if !josephus_books.is_empty() {
        corpora.push(Corpus {
            id: "josephus".into(),
            name: "Josephus".into(),
            books: josephus_books,
        });
    }

    Ok(Json(CorporaResponse { corpora }))
}
