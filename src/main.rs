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
    // Load file settings before the tracing filter or any lazy configuration.
    dotenvy::dotenv().ok();
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with(tracing_subscriber::fmt::layer().json())
        .init();

    // Create application state
    let state = Arc::new(AppState::new());
    tracing::info!(
        compute_permits = CONFIG.compute_permits,
        request_timeout_secs = CONFIG.request_timeout.as_secs(),
        "Request limits"
    );
    // Read the preview cards' font now, so a missing one is reported here.
    preview::ready();
    // The first profile would otherwise build these tables itself.
    let warm = Arc::clone(&state);
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let warmed = match warm.search_service.index().await {
            Ok(index) => warm.lexeme_service.warm(index).await,
            Err(err) => Err(err),
        };
        match warmed {
            Ok(()) => tracing::info!(
                elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
                "Built profile tables"
            ),
            Err(err) => tracing::warn!(%err, "could not build profile tables ahead of time"),
        }
    });

    // Build router with middleware
    let app = create_router(state.clone())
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
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .unwrap();

    // Requests have drained; commit the analytics still queued.
    state.analytics.close();
    tracing::info!("Stopped");
}

/// SIGTERM (a deploy stopping the container) or Ctrl-C: stop accepting and
/// let requests in flight finish.
async fn shutdown_signal() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                tracing::error!(%err, "could not listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = interrupt => {},
        _ = terminate => {},
    }
    tracing::info!("Shutting down");
}
