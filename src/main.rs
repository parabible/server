mod analytics;
mod api;
mod artifacts;
mod collections;
mod config;
mod error;
mod models;
mod preview;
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
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,tower_http=debug".into()),
        )
        .with(tracing_subscriber::fmt::layer().json())
        .init();

    // Create application state
    let state = Arc::new(AppState::new());
    // The first profile would otherwise build these tables itself.
    let warm = Arc::clone(&state);
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let warmed = match warm.search_service.index().await {
            Ok(index) => warm.lexeme_service.warm(index).await,
            Err(err) => Err(err),
        };
        match warmed {
            Ok(()) => tracing::info!(elapsed_ms = started.elapsed().as_secs_f64() * 1000.0, "Built profile tables"),
            Err(err) => tracing::warn!(%err, "could not build profile tables ahead of time"),
        }
    });

    // Build router with middleware
    let app = create_router(state)
        .layer(TraceLayer::new_for_http())
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        );

    // Start server
    let addr = format!("{}:{}", CONFIG.server_host, CONFIG.server_port);
    tracing::info!("Starting Parabible API server on {}", addr);

    let listener = TcpListener::bind(&addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
