//! Workflows and their executions.

use axum::Json;
use axum::extract::{Path, State};
use knik_core::db::{self, Workflow};
use knik_workflows::workflow_service;
use serde_json::{Map, Value, json};

use super::{App, Reply};
use crate::error::ApiError;
use crate::input::{Body, path_id};

async fn find(id: &str) -> Result<Workflow, ApiError> {
    let workflow = workflow_service::get(id).await?;
    workflow.ok_or_else(|| ApiError::not_found(format!("Workflow {id} not found")))
}

/// The reply to a create or update. Its definition is the stored, canonical one, not the request's spelling.
async fn saved(result: Value) -> Reply {
    let workflow = find(result["workflow_id"].as_str().unwrap_or_default()).await?;
    let mut reply = json!({"success": true, "workflow": workflow.definition});
    if let (Value::Object(reply), Value::Object(result)) = (&mut reply, result) {
        reply.extend(result);
    }
    Ok(Json(reply))
}

pub async fn list() -> Reply {
    let workflows: Vec<Value> = workflow_service::list()
        .await?
        .into_iter()
        .map(|w| json!({"id": w.id, "name": w.name, "description": w.description}))
        .collect();
    Ok(Json(json!({"success": true, "workflows": workflows, "total": workflows.len()})))
}

pub async fn create(mut body: Body) -> Reply {
    let name: String = body.required("name")?;
    let definition: Map<String, Value> = body.required("definition")?;
    let description: Option<String> = body.optional("description")?;
    saved(workflow_service::create(&name, &definition.into(), description.as_deref(), None).await?).await
}

pub async fn get(Path(id): Path<String>) -> Reply {
    let workflow = workflow_service::get(&id).await?.ok_or_else(|| ApiError::not_found("Workflow not found"))?;
    Ok(Json(json!({"success": true, "workflow": workflow.definition})))
}

/// A field left out keeps its value.
pub async fn update(Path(id): Path<String>, mut body: Body) -> Reply {
    let name: Option<String> = body.optional("name")?;
    let definition: Option<Map<String, Value>> = body.optional("definition")?;
    let description: Option<String> = body.optional("description")?;
    let (name, definition) = match (name, definition) {
        (Some(name), Some(definition)) => (name, definition.into()),
        (name, definition) => {
            let current = find(&id).await?;
            (name.unwrap_or(current.name), definition.map_or(current.definition, Value::Object))
        }
    };
    saved(workflow_service::update(&id, &name, &definition, description.as_deref()).await?).await
}

/// Its schedules go too.
pub async fn delete(Path(id): Path<String>) -> Reply {
    Ok(Json(workflow_service::delete(&id).await?))
}

pub async fn execute(State(state): App, Path(id): Path<String>, mut body: Body) -> Reply {
    let inputs = body.optional("inputs")?.unwrap_or_default();
    Ok(Json(json!({"success": true, "result": state.scheduler.run(&id, inputs).await?})))
}

pub async fn history(Path(id): Path<String>) -> Reply {
    let history: Vec<Value> = db::executions::history(&id)
        .await?
        .into_iter()
        .map(|run| {
            json!({
                "id": run.id,
                "status": run.status,
                "started_at": run.started_at,
                "duration_ms": run.duration_ms,
                "error_message": run.error_message,
            })
        })
        .collect();
    Ok(Json(json!({"success": true, "history": history, "total": history.len()})))
}

pub async fn node_executions(Path((_, execution_id)): Path<(String, String)>) -> Reply {
    let nodes = db::executions::node_executions(path_id("execution_id", &execution_id)?).await?;
    let total = nodes.len();
    Ok(Json(json!({"success": true, "node_executions": nodes, "total": total})))
}
