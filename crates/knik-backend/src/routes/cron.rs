//! Schedules.

use axum::Json;
use axum::extract::Path;
use axum::http::StatusCode;
use knik_workflows::{WorkflowError, schedule_service};
use serde_json::json;

use super::Reply;
use crate::error::ApiError;
use crate::input::{Body, path_id};

/// Enabled and disabled ones, so a disabled one can be switched back on.
pub async fn list() -> Reply {
    let schedules = schedule_service::list(false).await?;
    let total = schedules.len();
    Ok(Json(json!({"success": true, "schedules": schedules, "total": total})))
}

pub async fn create(mut body: Body) -> Reply {
    let workflow_id: String = body.required("target_workflow_id")?;
    let description: String = body.required("schedule_description")?;
    let timezone = body.optional("timezone")?.unwrap_or_else(|| "UTC".to_string());
    match schedule_service::create(&workflow_id, &description, &timezone).await {
        Ok(created) => Ok(Json(created)),
        // Unlike a workflow's, this detail is an object: the message and, for a description, a hint.
        Err(e @ WorkflowError::Invalid { .. }) => Err(ApiError::new(StatusCode::BAD_REQUEST, e.to_value())),
        Err(e) => Err(e.into()),
    }
}

pub async fn delete(Path(id): Path<String>) -> Reply {
    Ok(Json(schedule_service::delete(path_id("schedule_id", &id)?).await?))
}

pub async fn toggle(Path(id): Path<String>, mut body: Body) -> Reply {
    let id = path_id("schedule_id", &id)?;
    let schedule = schedule_service::toggle(id, body.required("enabled")?).await?;
    let schedule = schedule.ok_or_else(|| ApiError::not_found("Schedule not found"))?;
    Ok(Json(json!({"success": true, "schedule": schedule})))
}
