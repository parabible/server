use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use thiserror::Error;
use utoipa::ToSchema;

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

#[derive(Serialize, ToSchema)]
pub struct ErrorResponse {
    pub error: String,
    pub code: &'static str,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            AppError::Database(e) => {
                tracing::error!(error_type = "database", error = %e, "Database error");
                (StatusCode::INTERNAL_SERVER_ERROR, "DATABASE_ERROR")
            }
            AppError::Internal(msg) => {
                tracing::error!(error_type = "internal", error = %msg, "Internal error");
                (StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR")
            }
            AppError::NotFound(msg) => {
                tracing::warn!(error_type = "not_found", error = %msg, "Not found");
                (StatusCode::NOT_FOUND, "NOT_FOUND")
            }
            AppError::BadRequest(msg) => {
                tracing::warn!(error_type = "bad_request", error = %msg, "Bad request");
                (StatusCode::BAD_REQUEST, "BAD_REQUEST")
            }
            AppError::InvalidReference(msg) => {
                tracing::warn!(error_type = "invalid_reference", error = %msg, "Invalid reference");
                (StatusCode::BAD_REQUEST, "INVALID_REFERENCE")
            }
        };

        (
            status,
            Json(ErrorResponse {
                error: self.to_string(),
                code,
            }),
        )
            .into_response()
    }
}
