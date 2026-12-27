//! Settings, tool groups and API keys.

use axum::Json;
use axum::extract::{Path, State};
use knik_core::db;
use serde_json::json;

use super::{App, Reply};
use crate::input::Body;

pub async fn settings(State(state): App) -> Reply {
    Ok(Json(state.settings.view()))
}

pub async fn update_settings(State(state): App, Body(changes): Body) -> Reply {
    state.update_settings(changes).await?;
    Ok(Json(json!({"status": "success", "message": "Settings updated"})))
}

/// Forget the stored value; the env or built-in default applies again.
pub async fn reset_setting(State(state): App, Path(key): Path<String>) -> Reply {
    state.reset_setting(&key).await?;
    Ok(Json(json!({"status": "success", "key": key})))
}

pub async fn tool_groups(State(state): App) -> Reply {
    Ok(Json(json!({"tools": state.settings.tool_groups().await})))
}

pub async fn toggle_tool_group(State(state): App, Path(group): Path<String>, mut body: Body) -> Reply {
    let enabled = body.required("enabled")?;
    state.set_tool_group_enabled(&group, enabled).await?;
    Ok(Json(json!({"status": "success", "tool_name": group, "enabled": enabled})))
}

pub async fn api_keys() -> Reply {
    Ok(Json(json!({"api_keys": db::api_keys::list().await?})))
}

/// The full key is returned only this once.
pub async fn create_api_key(mut body: Body) -> Reply {
    let label: String = body.required("label")?;
    let scopes = body.optional("scopes")?.unwrap_or_default();
    Ok(Json(json!(db::api_keys::create(&label, scopes).await?)))
}

pub async fn delete_api_key(Path(id): Path<String>) -> Reply {
    db::api_keys::delete(&id).await?;
    Ok(Json(json!({"status": "success", "id": id})))
}
