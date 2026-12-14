use axum::{
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use thiserror::Error;
use utoipa::ToSchema;

#[derive(Error, Debug)]
pub enum AppError {
    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Bad request: {0}")]
    BadRequest(String),

    #[error("Invalid reference: {0}")]
    InvalidReference(String),

    /// A search term names a feature the data does not have.
    #[error("Unknown feature: {0}")]
    UnknownFeature(String),

    #[error("Internal error: {0}")]
    Internal(String),

    /// The server has more work in hand than it can start within a few
    /// seconds (`crate::api::compute`).
    #[error("The server is busy; try again shortly")]
    Busy,
}

#[derive(Serialize, ToSchema)]
pub struct ErrorResponse {
    pub error: String,
    pub code: &'static str,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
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
            AppError::UnknownFeature(msg) => {
                tracing::warn!(error_type = "unknown_feature", error = %msg, "Unknown feature");
                (StatusCode::BAD_REQUEST, "UNKNOWN_FEATURE")
            }
            AppError::Busy => {
                tracing::warn!(error_type = "busy", "Refused: no compute permit in time");
                (StatusCode::SERVICE_UNAVAILABLE, "BUSY")
            }
        };

        let body = Json(ErrorResponse {
            error: self.to_string(),
            code,
        });
        if matches!(self, AppError::Busy) {
            return (
                status,
                [
                    (header::RETRY_AFTER, "2"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                body,
            )
                .into_response();
        }
        (status, body).into_response()
    }
}
