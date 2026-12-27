//! Creating, listing and removing workflows, and the templates that show the model how to write one.

use async_trait::async_trait;
use knik_workflows::{WorkflowError, functions, workflow_service};
use serde_json::{Value, json};
use tracing::error;

use crate::args::Args;
use crate::registry::{self, ToolGroup, no_implementation};

pub struct WorkflowTools;

#[async_trait]
impl ToolGroup for WorkflowTools {
    fn name(&self) -> &'static str {
        "workflow"
    }

    fn needs_consent(&self) -> bool {
        true
    }

    fn definitions(&self) -> Vec<Value> {
        definitions()
    }

    async fn execute(&self, tool: &str, args: Args) -> Value {
        match tool {
            "create_workflow" => {
                let description = args.value("description").as_str();
                workflow_service::create(args.text("name"), args.value("definition"), description, None)
                    .await
                    .unwrap_or_else(|e| failure("create workflow", &e, &[]))
            }
            "remove_workflow" => {
                let id = args.text("workflow_id");
                workflow_service::delete(id)
                    .await
                    .unwrap_or_else(|e| failure("remove workflow", &e, &[("workflow_id", id)]))
            }
            "list_workflows" => list().await.unwrap_or_else(|e| failure("list workflows", &e, &[])),
            "get_workflow_templates" => templates(),
            _ => no_implementation(tool),
        }
    }
}

async fn list() -> Result<Value, WorkflowError> {
    let workflows: Vec<_> = workflow_service::list()
        .await?
        .into_iter()
        .map(|workflow| {
            json!({
                "id": workflow.id,
                "name": workflow.name,
                "description": workflow.description,
                "created_at": workflow.created_at.map(|at| at.to_rfc3339()),
            })
        })
        .collect();
    let total = workflows.len();
    Ok(json!({"success": true, "workflows": workflows, "total": total}))
}

fn templates() -> Value {
    serde_json::from_str(include_str!("workflow_templates.json"))
        .unwrap_or_else(|e| registry::error(format!("Failed to get workflow templates: {e}")))
}

/// What the model sees of a failed service call: the service's own error when it rejected the input, else what could
/// not be done, with the `context` fields.
pub fn failure(action: &str, e: &WorkflowError, context: &[(&str, &str)]) -> Value {
    if matches!(e, WorkflowError::NotFound { .. } | WorkflowError::Invalid { .. }) {
        return e.to_value();
    }
    let message = format!("Failed to {action}: {e}");
    error!("{message}");
    let mut value = registry::error(message);
    for (name, text) in context {
        value[*name] = (*text).into();
    }
    value
}

fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "create_workflow",
            "description": String::from(
                "Create a new workflow from a JSON definition. Auto-generates a UUID for workflow_id. CRITICAL: Before calling this, always use get_workflow_templates to see example definitions and choose the best template for your task. DEFINITION STRUCTURE: definition = {'nodes': NODES_OBJECT, 'connections': CONNECTIONS_ARRAY}. NODES_OBJECT format: {'node_id': {'type': NODE_TYPE, ...fields}} where node_id matches pattern ^[a-zA-Z0-9_]+$ (alphanumeric + underscores, no spaces). SUPPORTED NODE TYPES (choose exactly one): 1) FunctionExecutionNode: {'type': 'FunctionExecutionNode', 'function_name': FUNCTION, 'params': {}} OR {'type': 'FunctionExecutionNode', 'code': 'python_code', 'params': {}}, where FUNCTION is one of: "
            ) + &functions::NAMES.join(", ") + ". params are passed to the function by name. A function that returns a dict adds its keys to the node's output; any other result is the node's 'output'. 2) AIExecutionNode: {'type': 'AIExecutionNode', 'prompt': 'prompt_string', 'model': 'gemini-1.5-flash', 'provider': 'vertex', 'use_tools': True, 'temperature': 0.7}. 3) ConditionalBranchNode: {'type': 'ConditionalBranchNode', 'condition': 'boolean_expression'}. 4) FlowMergeNode: {'type': 'FlowMergeNode', 'merge_strategy': 'concat' or 'merge'} ('concat', the default, flattens the incoming outputs into one dict; 'merge' keeps each under its node id). CONNECTIONS_ARRAY format: [{'from_id': 'source_node_id', 'to_id': 'target_node_id', 'condition': 'true' or 'false' (optional)}]. Both from_id and to_id must exist in nodes. Optional condition field used only with ConditionalBranchNode connections ('true' for condition=True branch, 'false' for condition=False branch). Workflow must be acyclic (DAG - no cycles).",
            "parameters": {
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Human-readable name for the workflow, e.g., 'Daily Weather Fetch'. Required, minimum 1 character, maximum 100 characters.",
                    },
                    "description": {
                        "type": "string",
                        "description": "Optional description of what the workflow does, e.g., 'Fetches weather data from weather.tomorrow.io API'. Maximum 500 characters.",
                    },
                    "definition": {
                        "type": "object",
                        "description": "Complete workflow DAG with required 'nodes' object and 'connections' array. STRUCTURE: {'nodes': {'node_id': NODE_DEFINITION}, 'connections': [CONNECTION_DEFINITION]}. NODES: map of node_id strings to node definitions. Each node must specify one type: FunctionExecutionNode (requires 'function_name' OR 'code'), AIExecutionNode (requires 'prompt', optional 'model', 'provider', 'use_tools', 'temperature'), ConditionalBranchNode (requires 'condition'), FlowMergeNode (optional 'merge_strategy' with values 'concat' or 'merge'). CONNECTIONS: array of objects with 'from_id', 'to_id' strings matching node IDs, optional 'condition' field (values 'true' or 'false'). Node IDs must match pattern ^[a-zA-Z0-9_]+$ (alphanumeric + underscores only). Workflow must be a DAG (no cycles, directed acyclic graph).",
                        "required": ["nodes", "connections"],
                        "properties": {
                            "nodes": {
                                "type": "object",
                                "description": "Map of node_id to node definition objects. node_id must be unique and match pattern ^[a-zA-Z0-9_]+$ (no spaces, special characters). Minimum 1 node required.",
                                "minProperties": 1,
                            },
                            "connections": {
                                "type": "array",
                                "description": "Array of connection objects. Each connection has 'from_id' (source node), 'to_id' (target node) strings that exist in nodes. Optional 'condition' field for ConditionalBranchNode connections (values: 'true' or 'false'). No cycles allowed (must be DAG).",
                                "items": {"type": "object"},
                            },
                        },
                    },
                },
                "required": ["name", "definition"],
            },
        }),
        json!({
            "name": "remove_workflow",
            "description": "Remove a workflow and all its associated schedules by workflow ID. This will permanently delete the workflow and any schedules that trigger it.",
            "parameters": {
                "type": "object",
                "properties": {
                    "workflow_id": {
                        "type": "string",
                        "description": "The ID of the workflow to remove (e.g., 'workflow_abc123def456')",
                    },
                },
                "required": ["workflow_id"],
            },
        }),
        json!({
            "name": "list_workflows",
            "description": "List all registered workflows with their IDs and basic information.",
            "parameters": {"type": "object", "properties": {}, "required": []},
        }),
        json!({
            "name": "get_workflow_templates",
            "description": "Get a library of ready-to-use workflow templates. Returns template names, descriptions, example definitions, and use cases. Use these templates as starting points when creating workflows with create_workflow. Choose a template that best matches your task.",
            "parameters": {"type": "object", "properties": {}, "required": []},
        }),
    ]
}

#[cfg(test)]
mod tests {
    use knik_core::db::DbError;
    use serde_json::Map;

    use super::*;

    #[test]
    fn templates_are_complete() {
        let templates = templates();
        assert_eq!((&templates["success"], &templates["total"]), (&json!(true), &json!(10)));
        assert_eq!(templates["templates"].as_object().unwrap().len(), 10);
        assert!(templates["usage_guide"]["recommended_approach"].is_string());
    }

    #[test]
    fn failures_keep_the_services_own_error() {
        let extra = Map::from_iter([("hint".to_string(), json!("Try 'hourly'"))]);
        let rejected = WorkflowError::Invalid { message: "Invalid schedule description: nope".into(), extra };
        let expected = json!({"error": "Invalid schedule description: nope", "hint": "Try 'hourly'"});
        assert_eq!(failure("add schedule", &rejected, &[("details", "x")]), expected);

        let down = WorkflowError::Db(DbError::Unavailable("Postgres unavailable".into()));
        let expected = json!({"error": "Failed to remove workflow: Postgres unavailable", "workflow_id": "w"});
        assert_eq!(failure("remove workflow", &down, &[("workflow_id", "w")]), expected);
    }
}
