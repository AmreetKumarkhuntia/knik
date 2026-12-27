//! The web API.

mod config;
mod error;
mod input;
mod routes;
mod settings;
mod state;

use std::time::Duration;

use anyhow::{Context, Result};
use axum::ServiceExt;
use axum::extract::Request;
use knik_core::config::{env_int, env_or};
use knik_core::db;
use knik_services::browser;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;
use tower_http::normalize_path::NormalizePath;

use config::WebConfig;
use state::AppState;

/// How often browsers the tools left open are looked for and closed.
const BROWSER_CLEANUP_INTERVAL: Duration = Duration::from_secs(300);

/// How long requests, a streaming chat above all, may go on once shutdown starts.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Serve the API on KNIK_WEB_HOST and KNIK_WEB_PORT until `shutdown` is cancelled.
pub async fn run(shutdown: CancellationToken) -> Result<()> {
    let host = env_or("KNIK_WEB_HOST", "0.0.0.0");
    let port = env_int("KNIK_WEB_PORT", 8010);
    let port = u16::try_from(port).with_context(|| format!("KNIK_WEB_PORT={port} is not a port number"))?;
    let listener =
        TcpListener::bind((host.as_str(), port)).await.with_context(|| format!("Cannot listen on {host}:{port}"))?;
    serve(listener, &[], shutdown).await
}

/// Serve the API on `listener` until `shutdown` is cancelled; the desktop app hands in a loopback one.
///
/// `window_origins` may call the API whatever KNIK_WEB_CORS_ORIGINS says: the desktop app's own window.
/// The caller closes the database pool afterwards: in the desktop app the scheduler shares it.
pub async fn serve(listener: TcpListener, window_origins: &[&str], shutdown: CancellationToken) -> Result<()> {
    let address = listener.local_addr()?;
    tracing::info!("Starting the Knik web API...");
    if let Err(e) = db::initialize().await {
        // Queries reconnect on their own (at most every 30 s), so the API recovers once Postgres is up.
        tracing::warn!("PostgreSQL init failed (conversations will not persist): {e}");
    }
    let mut config = WebConfig::from_env();
    config.cors_origins.extend(window_origins.iter().map(|origin| origin.to_string()));
    let state = AppState::load(config).await;
    tracing::info!("Backend ready on http://{address}");
    let settings = state.settings.config();
    tracing::info!("AI Provider: {}", state::ai_model(&settings));
    tracing::info!("TTS Voice: {}", settings.voice_name);
    log_access(&state.config);

    let browser_cleaner = AbortOnDropHandle::new(tokio::spawn(close_idle_browsers()));
    let app = NormalizePath::trim_trailing_slash(routes::router(state.clone()));
    let server = axum::serve(listener, ServiceExt::<Request>::into_make_service(app))
        .with_graceful_shutdown(shutdown.clone().cancelled_owned());
    let out_of_time = async {
        shutdown.cancelled().await;
        tokio::time::sleep(SHUTDOWN_GRACE).await;
    };
    let served = tokio::select! {
        served = server => served,
        () = out_of_time => {
            tracing::warn!("Some requests did not end in time, shutting down without them");
            Ok(())
        }
    };

    tracing::info!("Shutting down the Knik web API...");
    drop(browser_cleaner);
    state.close().await;
    served.context("The web server failed")
}

async fn close_idle_browsers() {
    loop {
        tokio::time::sleep(BROWSER_CLEANUP_INTERVAL).await;
        browser::cleanup_idle(None).await;
    }
}

fn log_access(config: &WebConfig) {
    let origins = if config.cors_origins.is_empty() { "none".to_string() } else { config.cors_origins.join(", ") };
    tracing::info!("CORS origins: {origins}");
    if config.require_api_key {
        tracing::info!("API keys: every /api request needs a stored key in X-API-Key");
    } else {
        tracing::info!("API keys: not checked (KNIK_WEB_REQUIRE_API_KEY is off)");
    }
    if config.allow_tools {
        tracing::warn!(
            "KNIK_WEB_TOOL_CONSENT=allow: web chats run shell commands, file writes, the browser and every other tool \
             that needs consent WITHOUT ASKING ANYONE. Use it only for a trusted single-user setup."
        );
    } else {
        tracing::info!("Tool consent: web chats refuse tools that need consent (KNIK_WEB_TOOL_CONSENT=deny)");
    }
}
