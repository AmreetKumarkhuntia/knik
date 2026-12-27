//! The schedules that trigger workflows.

use async_trait::async_trait;
use knik_workflows::{WorkflowError, schedule_service};
use serde_json::{Value, json};

use crate::args::Args;
use crate::registry::{ToolGroup, error, no_implementation};
use crate::workflow::failure;

pub struct CronTools;

#[async_trait]
impl ToolGroup for CronTools {
    fn name(&self) -> &'static str {
        "cron"
    }

    fn needs_consent(&self) -> bool {
        true
    }

    fn definitions(&self) -> Vec<Value> {
        definitions()
    }

    async fn execute(&self, tool: &str, args: Args) -> Value {
        match tool {
            "list_cron_schedules" => list().await.unwrap_or_else(|e| failure("list schedules", &e, &[])),
            "add_cron_schedule" => {
                let (workflow, description) = (args.text("target_workflow_id"), args.text("schedule_description"));
                schedule_service::create(workflow, description, args.text("timezone"))
                    .await
                    .unwrap_or_else(|e| failure("add schedule", &e, &[("details", "An unexpected error occurred")]))
            }
            "remove_cron_schedule" => {
                let id = args.int("schedule_id");
                let Ok(id) = i32::try_from(id) else {
                    return error(format!("Failed to remove schedule: {id} is out of range"));
                };
                schedule_service::delete(id).await.unwrap_or_else(|e| failure("remove schedule", &e, &[]))
            }
            _ => no_implementation(tool),
        }
    }
}

async fn list() -> Result<Value, WorkflowError> {
    let schedules: Vec<_> = schedule_service::list(false)
        .await?
        .into_iter()
        .map(|schedule| {
            json!({
                "id": schedule.id,
                "target_workflow_id": schedule.target_workflow_id,
                "schedule_description": schedule.schedule_description,
                "next_run_at": schedule.next_run_at.map(|at| at.to_rfc3339()),
                "recurrence_seconds": schedule.recurrence_seconds,
                "enabled": schedule.enabled,
            })
        })
        .collect();
    let total = schedules.len();
    Ok(json!({"success": true, "schedules": schedules, "total": total}))
}

fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "list_cron_schedules",
            "description": "List all cron schedules for workflows, enabled and disabled; each entry has an `enabled` flag. When asked for cron jobs use this function until explicitly asked to check for system cron jobs.",
            "parameters": {"type": "object", "properties": {}, "required": []},
        }),
        json!({
            "name": "add_cron_schedule",
            "description": "Add a new cron schedule with natural language description. The schedule will trigger the target workflow at the specified times.",
            "parameters": {
                "type": "object",
                "properties": {
                    "target_workflow_id": {
                        "type": "string",
                        "description": "The ID of the workflow to be triggered when this schedule fires",
                    },
                    "schedule_description": {
                        "type": "string",
                        "description": "Natural language description of when the schedule should trigger (e.g., 'daily at 9am', 'every Monday at 2pm', 'every 6 hours')",
                    },
                    "timezone": {
                        "type": "string",
                        "description": "Timezone string like 'UTC', 'GMT+5:30', 'America/New_York'. Default: 'UTC'",
                        "default": "UTC",
                    },
                },
                "required": ["target_workflow_id", "schedule_description"],
            },
        }),
        json!({
            "name": "remove_cron_schedule",
            "description": "Remove an existing cron schedule by ID. When asked for cron jobs use this function until explicitly asked to check for system cron jobs.",
            "parameters": {
                "type": "object",
                "properties": {"schedule_id": {"type": "integer", "description": "The integer ID of the schedule to remove"}},
                "required": ["schedule_id"],
            },
        }),
    ]
}
