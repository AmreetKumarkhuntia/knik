//! Every change to a schedule goes through here.

use knik_core::db::Schedule;
use serde_json::Value;

use crate::WorkflowError;

/// `{"success", "schedule_id", "next_run_at", "recurrence_seconds", "message"}`.
#[allow(unused_variables)]
pub async fn create(workflow_id: &str, description: &str, timezone: &str) -> Result<Value, WorkflowError> {
    todo!()
}

#[allow(unused_variables)]
pub async fn list(enabled_only: bool) -> Result<Vec<Schedule>, WorkflowError> {
    todo!()
}

/// `{"success", "schedule_id", "message"}`.
#[allow(unused_variables)]
pub async fn delete(schedule_id: i32) -> Result<Value, WorkflowError> {
    todo!()
}

/// The updated schedule, or `None` when there is none with this id.
#[allow(unused_variables)]
pub async fn toggle(schedule_id: i32, enabled: bool) -> Result<Option<Schedule>, WorkflowError> {
    todo!()
}
