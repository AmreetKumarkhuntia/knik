//! The routes, and the checks every one under /api runs first.

mod admin;
mod analytics;
mod chat;
mod chat_stream;
mod conversations;
mod cron;
mod workflows;

use std::sync::Arc;

use axum::body::HttpBody;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use knik_core::db;
use serde_json::{Value, json};
use tower_http::cors::{AllowHeaders, AllowMethods, Any, CorsLayer};
use tracing::Instrument;

use crate::error::ApiError;
use crate::state::AppState;

type App = State<Arc<AppState>>;
type Reply = Result<Json<Value>, ApiError>;

/// Paths are listed without a trailing slash; `serve` trims it from requests, so both forms work.
pub fn router(state: Arc<AppState>) -> Router {
    let cors = cors(&state.config.cors_origins);
    let api = Router::new()
        .route("/api/chat", post(chat::chat))
        .route("/api/chat/stream", post(chat_stream::chat_stream))
        .route("/api/admin/settings", get(admin::settings).post(admin::update_settings))
        .route("/api/admin/settings/{key}", delete(admin::reset_setting))
        .route("/api/admin/mcp-tools", get(admin::tool_groups))
        .route("/api/admin/mcp-tools/{group}", put(admin::toggle_tool_group))
        .route("/api/admin/api-keys", get(admin::api_keys).post(admin::create_api_key))
        .route("/api/admin/api-keys/{id}", delete(admin::delete_api_key))
        .route("/api/conversations", get(conversations::list).post(conversations::create))
        .route(
            "/api/conversations/{id}",
            get(conversations::get).patch(conversations::rename).delete(conversations::delete),
        )
        .route("/api/conversations/{id}/messages", get(conversations::messages))
        .route("/api/cron", get(cron::list).post(cron::create))
        .route("/api/cron/{id}", delete(cron::delete))
        .route("/api/cron/{id}/toggle", patch(cron::toggle))
        .route("/api/workflows", get(workflows::list).post(workflows::create))
        .route("/api/workflows/{id}", get(workflows::get).patch(workflows::update).delete(workflows::delete))
        .route("/api/workflows/{id}/execute", post(workflows::execute))
        .route("/api/workflows/{id}/history", get(workflows::history))
        .route("/api/workflows/{id}/executions/{execution_id}/nodes", get(workflows::node_executions))
        .route("/api/analytics/dashboard", get(analytics::dashboard))
        .route("/api/analytics/metrics", get(analytics::metrics))
        .route("/api/analytics/top-workflows", get(analytics::top_workflows))
        .route("/api/analytics/executions", get(analytics::executions))
        .route("/api/analytics/workflows/list", get(analytics::workflow_names))
        .route("/api/analytics/activity", get(analytics::activity))
        .route_layer(middleware::from_fn_with_state(state.clone(), guard));
    Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .merge(api)
        .fallback(async || ApiError::not_found("Not Found"))
        .method_not_allowed_fallback(async || ApiError::new(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed"))
        // Outermost, so a preflight, which carries no key, is answered before the checks.
        .layer(cors)
        .with_state(state)
}

/// API identity and status.
async fn root() -> Json<Value> {
    Json(json!({"name": "Knik AI Assistant API", "version": env!("CARGO_PKG_VERSION"), "status": "running"}))
}

/// For uptime monitoring.
async fn health() -> Json<Value> {
    Json(json!({"status": "healthy"}))
}

fn cors(origins: &[String]) -> CorsLayer {
    let layer =
        CorsLayer::new().allow_methods(AllowMethods::mirror_request()).allow_headers(AllowHeaders::mirror_request());
    if origins.iter().any(|origin| origin == "*") {
        // Never with credentials: every site could then call the API as the user.
        return layer.allow_origin(Any).expose_headers(Any);
    }
    let origins: Vec<HeaderValue> = origins
        .iter()
        .filter_map(|origin| {
            origin.parse().inspect_err(|_| tracing::warn!("Ignoring invalid CORS origin {origin:?}")).ok()
        })
        .collect();
    layer.allow_origin(origins).allow_credentials(true)
}

async fn guard(State(state): App, request: Request, next: Next) -> Response {
    let span = tracing::error_span!("request", method = %request.method(), path = request.uri().path());
    let handle = async move {
        if let Err(refusal) = check_api_key(&state, request.headers()).await {
            return refusal.into_response();
        }
        if let Err(refusal) = check_json_body(&request) {
            return refusal.into_response();
        }
        next.run(request).await
    };
    // A task of its own, so a caller that hangs up does not stop the handler half way: a settings change is applied once
    // stored, and a workflow run still records its end.
    let response = tokio::spawn(handle.instrument(span)).await;
    response
        .unwrap_or_else(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response())
}

/// With KNIK_WEB_REQUIRE_API_KEY on, the request must carry a stored key in X-API-Key.
async fn check_api_key(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    if !state.config.require_api_key {
        return Ok(());
    }
    let unauthorized = |detail| ApiError::new(StatusCode::UNAUTHORIZED, detail);
    let key = headers.get("x-api-key").and_then(|key| key.to_str().ok()).filter(|key| !key.is_empty());
    let key = key.ok_or_else(|| unauthorized("Missing API key"))?;
    let id = db::api_keys::find_id(key).await?.ok_or_else(|| unauthorized("Invalid API key"))?;
    state.record_api_key_use(id);
    Ok(())
}

/// A request with a body must declare application/json. A browser sends a POST with no Content-Type (or text/plain)
/// from any origin without a CORS preflight, so without this check a page on another site could write settings or send
/// chats.
fn check_json_body(request: &Request) -> Result<(), ApiError> {
    let writes = [Method::POST, Method::PUT, Method::PATCH].contains(request.method());
    if !writes || request.body().is_end_stream() {
        return Ok(());
    }
    let content_type = request.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok());
    let media_type = content_type.unwrap_or_default().split(';').next().unwrap_or_default().trim();
    if media_type.eq_ignore_ascii_case("application/json") {
        return Ok(());
    }
    Err(ApiError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Content-Type must be application/json"))
}

#[cfg(test)]
mod tests {
    use axum::body::Body;

    use super::*;

    #[test]
    fn a_body_must_be_json() {
        let allowed = |method: &str, content_type: &str, body: &'static str| {
            let request = Request::builder().method(method).header(header::CONTENT_TYPE, content_type);
            check_json_body(&request.body(Body::from(body)).unwrap()).is_ok()
        };
        assert!(allowed("POST", "application/json", "{}"));
        assert!(allowed("PATCH", "Application/JSON; charset=utf-8", "{}"));
        assert!(allowed("POST", "text/plain", ""), "nothing to write");
        assert!(!allowed("POST", "text/plain", "{}"));
        assert!(!allowed("PUT", "", "{}"));
        assert!(!allowed("POST", "text/plain;application/json", "{}"));
    }
}
