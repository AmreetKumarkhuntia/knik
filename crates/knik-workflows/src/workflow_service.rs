//! Every change to a stored workflow goes through here: the AI tools, the web routes, the console and the scheduler.

use knik_core::db::{Workflow, schedules, workflows};
use serde_json::{Map, Value, json};

use crate::{WorkflowError, definition};

/// `{"success", "workflow_id", "name", "description"}`. Without an id one is generated.
pub async fn create(
    name: &str,
    definition: &Value,
    description: Option<&str>,
    workflow_id: Option<&str>,
) -> Result<Value, WorkflowError> {
    let definition = definition::validate(definition)?;
    let id = match workflow_id.filter(|id| !id.is_empty()) {
        Some(id) => id.to_string(),
        None => format!("workflow_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
    };
    workflows::save(&id, name, description, &definition).await?;
    tracing::info!("Workflow created successfully: {id}");
    Ok(json!({"success": true, "workflow_id": id, "name": name, "description": description}))
}

/// Like `create`, for an existing workflow; a `None` description keeps the stored one.
pub async fn update(
    workflow_id: &str,
    name: &str,
    definition: &Value,
    description: Option<&str>,
) -> Result<Value, WorkflowError> {
    let existing = workflows::get(workflow_id).await?.ok_or_else(|| not_found(workflow_id))?;
    let definition = definition::validate(definition)?;
    let description = description.or(existing.description.as_deref());
    workflows::save(workflow_id, name, description, &definition).await?;
    tracing::info!("Workflow updated successfully: {workflow_id}");
    Ok(json!({"success": true, "workflow_id": workflow_id, "name": name, "description": description}))
}

pub async fn get(workflow_id: &str) -> Result<Option<Workflow>, WorkflowError> {
    Ok(workflows::get(workflow_id).await?.map(with_canonical_definition))
}

pub async fn list() -> Result<Vec<Workflow>, WorkflowError> {
    Ok(workflows::list().await?.into_iter().map(with_canonical_definition).collect())
}

/// Deletes the workflow and its schedules: `{"success", "workflow_id", "deleted_schedules", "message"}`.
pub async fn delete(workflow_id: &str) -> Result<Value, WorkflowError> {
    workflows::get(workflow_id).await?.ok_or_else(|| not_found(workflow_id))?;
    let deleted_schedules = schedules::delete_by_workflow(workflow_id).await?;
    workflows::delete(workflow_id).await?;
    tracing::info!("Workflow {workflow_id} deleted (schedules_removed={deleted_schedules})");
    let message = match deleted_schedules {
        0 => "Workflow removed".to_string(),
        n => format!("Workflow removed with {n} associated schedules"),
    };
    Ok(json!({
        "success": true,
        "workflow_id": workflow_id,
        "deleted_schedules": deleted_schedules,
        "message": message,
    }))
}

fn with_canonical_definition(mut workflow: Workflow) -> Workflow {
    workflow.definition = definition::normalize(workflow.definition);
    workflow
}

fn not_found(workflow_id: &str) -> WorkflowError {
    WorkflowError::NotFound {
        message: format!("Workflow {workflow_id} not found"),
        extra: Map::from_iter([("workflow_id".to_string(), workflow_id.into())]),
    }
}
