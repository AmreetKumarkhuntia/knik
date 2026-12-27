//! Every change to a stored workflow goes through here: the AI tools, the web routes, the console and the scheduler.

use knik_core::db::Workflow;
use serde_json::Value;

use crate::WorkflowError;

/// `{"success", "workflow_id", "name", "description"}`. Without an id one is generated.
#[allow(unused_variables)]
pub async fn create(
    name: &str,
    definition: &Value,
    description: Option<&str>,
    workflow_id: Option<&str>,
) -> Result<Value, WorkflowError> {
    todo!()
}

/// Like `create`, for an existing workflow; a `None` description keeps the stored one.
#[allow(unused_variables)]
pub async fn update(
    workflow_id: &str,
    name: &str,
    definition: &Value,
    description: Option<&str>,
) -> Result<Value, WorkflowError> {
    todo!()
}

#[allow(unused_variables)]
pub async fn get(workflow_id: &str) -> Result<Option<Workflow>, WorkflowError> {
    todo!()
}

pub async fn list() -> Result<Vec<Workflow>, WorkflowError> {
    todo!()
}

/// Deletes the workflow and its schedules: `{"success", "workflow_id", "deleted_schedules", "message"}`.
#[allow(unused_variables)]
pub async fn delete(workflow_id: &str) -> Result<Value, WorkflowError> {
    todo!()
}
