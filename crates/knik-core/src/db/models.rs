//! Row models for every table. They serialize to what the web API returns.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::FromRow;
use sqlx::types::Json;

/// One entry of a conversation's JSONB `messages` array.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConversationMessage {
    #[serde(default = "user_role")]
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(default = "now_text")]
    pub timestamp: String,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

fn user_role() -> String {
    "user".into()
}

/// The local time as ISO 8601 without an offset, the form message timestamps have always had.
pub(super) fn now_text() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.6f").to_string()
}

/// Someone an app tells apart from its other users (a Telegram sender); `external_id` is their id in `source`.
#[derive(Clone, Debug, FromRow)]
pub struct User {
    pub id: String,
    pub source: String,
    pub external_id: String,
    pub display_name: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// `user_id` and `source` say who started it and from which app; rows from before they were recorded have neither.
#[derive(Clone, Debug, Serialize, FromRow)]
pub struct Conversation {
    pub id: String,
    pub title: Option<String>,
    /// Empty in a listing, which carries only `preview` and `message_count`.
    pub messages: Json<Vec<ConversationMessage>>,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub summary_message_id: Option<String>,
    pub compacted_count: i32,
    pub total_tokens: i32,
    pub preview: Option<String>,
    pub message_count: i32,
    pub user_id: Option<String>,
    pub source: Option<String>,
}

/// A workflow DAG; `definition` holds its nodes and connections.
#[derive(Clone, Debug, Serialize, FromRow)]
pub struct Workflow {
    pub id: String,
    pub name: String,
    pub definition: Value,
    pub description: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

/// When to trigger a workflow: a natural-language description plus the parsed next run and recurrence.
#[derive(Clone, Debug, Serialize, FromRow)]
pub struct Schedule {
    pub id: i32,
    pub target_workflow_id: String,
    pub enabled: bool,
    pub timezone: String,
    pub schedule_description: Option<String>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub recurrence_seconds: Option<i32>,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub last_executed_at: Option<DateTime<Utc>>,
}

/// One run of a workflow.
#[derive(Clone, Debug, Serialize, FromRow)]
pub struct ExecutionRecord {
    pub id: i32,
    pub workflow_id: String,
    pub status: String,
    pub inputs: Value,
    pub outputs: Value,
    pub error_message: Option<String>,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<i32>,
}

/// The trace of one node within a workflow run.
#[derive(Clone, Debug, Serialize, FromRow)]
pub struct NodeExecutionRecord {
    pub id: i32,
    pub execution_id: i32,
    pub node_id: String,
    pub node_type: String,
    pub status: String,
    pub inputs: Value,
    pub outputs: Value,
    pub error_message: Option<String>,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<i32>,
}

/// An execution as the dashboard lists it.
#[derive(Clone, Debug, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionSummary {
    pub id: i32,
    pub workflow_id: String,
    pub workflow_name: String,
    pub status: String,
    pub started_at: DateTime<Utc>,
    pub duration_ms: Option<i32>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExecutionsPage {
    pub executions: Vec<ExecutionSummary>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
    pub total_pages: i64,
}

/// A workflow as the dashboard lists it. `status` is 'active' when it ran in the last 7 days, else 'inactive'.
#[derive(Clone, Debug, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowSummary {
    pub id: String,
    pub name: String,
    pub last_executed_at: Option<DateTime<Utc>>,
    pub total_executions: i64,
    pub status: String,
}

#[derive(Clone, Debug, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct TopWorkflow {
    pub id: String,
    pub name: String,
    pub executions: i64,
    pub success_rate: f64,
}

/// An execution started (`activity_type` 'execution') or a workflow updated ('update', which has no `id`).
#[derive(Clone, Debug, FromRow)]
pub struct Activity {
    pub activity_type: String,
    pub id: Option<i32>,
    pub workflow_id: String,
    pub workflow_name: String,
    pub status: String,
    pub timestamp: DateTime<Utc>,
}

/// An API key's public metadata; the secret is never stored, only its hash.
#[derive(Clone, Debug, Serialize, FromRow)]
pub struct ApiKey {
    pub id: String,
    pub label: String,
    pub key_prefix: String,
    pub scopes: Json<Vec<String>>,
    pub created_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
}

/// A key just created; `key` is the full secret, which can be shown to the user only this once.
#[derive(Clone, Debug, Serialize)]
pub struct CreatedApiKey {
    pub id: String,
    pub label: String,
    pub key_prefix: String,
    pub scopes: Vec<String>,
    pub key: String,
}

/// Token totals summed from a conversation's assistant messages, plus the conversation's own counters.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ConversationTokenUsage {
    pub total_input: i64,
    pub total_output: i64,
    pub total: i64,
    /// The running total `append_message` keeps; turns saved before it was kept are missing from it.
    pub db_total: i64,
    /// Some usage was estimated locally.
    pub has_estimates: bool,
    /// Some assistant messages carry no usage (they predate token tracking).
    pub partial_data: bool,
    /// The conversation has been compacted.
    pub had_summarization: bool,
    pub total_context_tokens: i64,
    pub last_input_tokens: i64,
}
