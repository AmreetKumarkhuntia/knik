//! Workflow executions, their node traces, and the execution analytics queries.

use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use sqlx::{Postgres, QueryBuilder};

use super::conversations::without_nul;
use super::models::{Activity, ExecutionRecord, ExecutionSummary, ExecutionsPage, NodeExecutionRecord};
use super::pool::{DbResult, pool};

/// The start and end of a report; `None` covers everything.
pub type DateRange = Option<(DateTime<Utc>, DateTime<Utc>)>;

const EXECUTION_COLUMNS: &str = "SELECT id, workflow_id, status, COALESCE(inputs, '{}'::jsonb) AS inputs,
     COALESCE(outputs, '{}'::jsonb) AS outputs, error_message, started_at, completed_at, duration_ms FROM executions";

const SUMMARY_COLUMNS: &str = "SELECT e.id, e.workflow_id, w.name AS workflow_name, e.status, e.started_at,
     e.duration_ms FROM executions e JOIN workflows w ON e.workflow_id = w.id";

/// How a run or a node ended.
#[derive(Clone, Debug, Default)]
pub struct Outcome<'a> {
    pub status: &'a str,
    pub outputs: Option<Value>,
    pub error_message: Option<&'a str>,
    pub duration_ms: Option<i64>,
}

/// Start a 'running' execution and return its id.
pub async fn create(workflow_id: &str, inputs: &Value) -> DbResult<i32> {
    let id = sqlx::query_scalar(
        "INSERT INTO executions (workflow_id, status, inputs, started_at)
         VALUES ($1, 'running', $2, CURRENT_TIMESTAMP) RETURNING id",
    )
    .bind(workflow_id)
    .bind(without_nul(inputs.clone()))
    .fetch_one(&pool().await?)
    .await?;
    Ok(id)
}

pub async fn complete(execution_id: i32, outcome: Outcome<'_>) -> DbResult<()> {
    sqlx::query(
        "UPDATE executions
         SET status = $1, outputs = $2, error_message = $3, completed_at = CURRENT_TIMESTAMP, duration_ms = $4::int
         WHERE id = $5",
    )
    .bind(outcome.status)
    .bind(outcome.outputs.map(without_nul))
    .bind(outcome.error_message.map(|e| e.replace('\0', "")))
    .bind(outcome.duration_ms)
    .bind(execution_id)
    .execute(&pool().await?)
    .await?;
    Ok(())
}

/// Mark failed every execution still 'running' that started more than `older_than_seconds` ago; returns how many.
pub async fn fail_stale(older_than_seconds: i64, error_message: &str) -> DbResult<u64> {
    let done = sqlx::query(
        "UPDATE executions SET status = 'failed', error_message = $1, completed_at = CURRENT_TIMESTAMP
         WHERE status = 'running' AND started_at < CURRENT_TIMESTAMP - make_interval(secs => $2)",
    )
    .bind(error_message)
    .bind(older_than_seconds as f64)
    .execute(&pool().await?)
    .await?;
    Ok(done.rows_affected())
}

pub async fn log_node(
    execution_id: i32,
    node_id: &str,
    node_type: &str,
    inputs: &Value,
    outcome: Outcome<'_>,
) -> DbResult<()> {
    sqlx::query(
        "INSERT INTO node_executions
         (execution_id, node_id, node_type, status, inputs, outputs, error_message, started_at, completed_at,
          duration_ms)
         VALUES ($1, $2, $3, $4, $5, $6, $7, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, $8::int)",
    )
    .bind(execution_id)
    .bind(node_id)
    .bind(node_type)
    .bind(outcome.status)
    .bind(without_nul(inputs.clone()))
    .bind(outcome.outputs.map(without_nul))
    .bind(outcome.error_message.map(|e| e.replace('\0', "")))
    .bind(outcome.duration_ms)
    .execute(&pool().await?)
    .await?;
    Ok(())
}

/// The latest 100 executions of a workflow, newest first.
pub async fn history(workflow_id: &str) -> DbResult<Vec<ExecutionRecord>> {
    let mut query = QueryBuilder::<Postgres>::new(EXECUTION_COLUMNS);
    query.push(" WHERE workflow_id = ").push_bind(workflow_id).push(" ORDER BY started_at DESC LIMIT 100");
    Ok(query.build_query_as().fetch_all(&pool().await?).await?)
}

/// The node traces of an execution in run order.
pub async fn node_executions(execution_id: i32) -> DbResult<Vec<NodeExecutionRecord>> {
    let nodes = sqlx::query_as(
        "SELECT id, execution_id, node_id, node_type, status, COALESCE(inputs, '{}'::jsonb) AS inputs,
             COALESCE(outputs, '{}'::jsonb) AS outputs, error_message, started_at, completed_at, duration_ms
         FROM node_executions WHERE execution_id = $1 ORDER BY started_at ASC, id ASC",
    )
    .bind(execution_id)
    .fetch_all(&pool().await?)
    .await?;
    Ok(nodes)
}

pub async fn get(execution_id: i32) -> DbResult<Option<ExecutionRecord>> {
    let mut query = QueryBuilder::<Postgres>::new(EXECUTION_COLUMNS);
    query.push(" WHERE id = ").push_bind(execution_id);
    Ok(query.build_query_as().fetch_optional(&pool().await?).await?)
}

fn push_range(query: &mut QueryBuilder<Postgres>, range: DateRange) {
    if let Some((start, end)) = range {
        query.push(" AND started_at >= ").push_bind(start).push(" AND started_at <= ").push_bind(end);
    }
}

pub async fn count(range: DateRange) -> DbResult<i64> {
    let mut query = QueryBuilder::<Postgres>::new("SELECT COUNT(*) FROM executions WHERE TRUE");
    push_range(&mut query, range);
    Ok(query.build_query_scalar().fetch_one(&pool().await?).await?)
}

pub async fn count_active() -> DbResult<i64> {
    let count = sqlx::query_scalar("SELECT COUNT(*) FROM executions WHERE status = 'running'")
        .fetch_one(&pool().await?)
        .await?;
    Ok(count)
}

/// Percentage (0-100, two decimals) of executions with status 'success'; 0 when there are none.
pub async fn success_rate(range: DateRange) -> DbResult<f64> {
    let mut query = QueryBuilder::<Postgres>::new(
        "SELECT COUNT(*), COUNT(*) FILTER (WHERE status = 'success') FROM executions WHERE TRUE",
    );
    push_range(&mut query, range);
    let (total, successful): (i64, i64) = query.build_query_as().fetch_one(&pool().await?).await?;
    Ok(if total == 0 { 0.0 } else { round2(successful as f64 / total as f64 * 100.0) })
}

/// Mean duration_ms (two decimals) of executions that recorded one; 0 when there are none.
pub async fn average_duration(range: DateRange) -> DbResult<f64> {
    let mut query =
        QueryBuilder::<Postgres>::new("SELECT AVG(duration_ms)::FLOAT8 FROM executions WHERE duration_ms IS NOT NULL");
    push_range(&mut query, range);
    let average: Option<f64> = query.build_query_scalar().fetch_one(&pool().await?).await?;
    Ok(round2(average.unwrap_or(0.0)))
}

fn round2(number: f64) -> f64 {
    (number * 100.0).round() / 100.0
}

/// The newest executions across workflows.
pub async fn recent_summaries(limit: i64) -> DbResult<Vec<ExecutionSummary>> {
    let mut query = QueryBuilder::<Postgres>::new(SUMMARY_COLUMNS);
    query.push(" ORDER BY e.started_at DESC LIMIT ").push_bind(limit);
    Ok(query.build_query_as().fetch_all(&pool().await?).await?)
}

/// One page of executions (from page 1), newest first. A `status` of 'all' (any case) does not filter.
pub async fn page(
    page: i64,
    page_size: i64,
    workflow_id: Option<&str>,
    status: Option<&str>,
) -> DbResult<ExecutionsPage> {
    let workflow_id = workflow_id.filter(|id| !id.is_empty());
    let status = status.map(str::to_lowercase).filter(|s| !s.is_empty() && s != "all");
    let filter = |query: &mut QueryBuilder<Postgres>| {
        query.push(" WHERE TRUE");
        if let Some(id) = workflow_id {
            query.push(" AND e.workflow_id = ").push_bind(id.to_string());
        }
        if let Some(status) = &status {
            query.push(" AND e.status = ").push_bind(status.clone());
        }
    };

    let mut query = QueryBuilder::new("SELECT COUNT(*) FROM executions e");
    filter(&mut query);
    let pool = pool().await?;
    let total: i64 = query.build_query_scalar().fetch_one(&pool).await?;

    let mut query = QueryBuilder::new(SUMMARY_COLUMNS);
    filter(&mut query);
    query.push(" ORDER BY e.started_at DESC LIMIT ").push_bind(page_size);
    query.push(" OFFSET ").push_bind((page - 1).saturating_mul(page_size));
    let executions = query.build_query_as().fetch_all(&pool).await?;
    Ok(ExecutionsPage { executions, total, page, page_size, total_pages: ((total + page_size - 1) / page_size).max(1) })
}

/// Executions started and workflows updated in the last `hours_back` hours, newest first.
pub async fn recent_activity(limit: i64, hours_back: i64) -> DbResult<Vec<Activity>> {
    let activity = sqlx::query_as(
        "SELECT 'execution' AS activity_type, e.id, e.workflow_id, w.name AS workflow_name, e.status,
             e.started_at AS timestamp
         FROM executions e JOIN workflows w ON e.workflow_id = w.id
         WHERE e.started_at >= $1
         UNION ALL
         SELECT 'update', NULL, w.id, w.name, 'active', w.updated_at
         FROM workflows w
         WHERE w.updated_at >= $1
         ORDER BY timestamp DESC
         LIMIT $2",
    )
    .bind(Utc::now() - Duration::hours(hours_back))
    .bind(limit)
    .fetch_all(&pool().await?)
    .await?;
    Ok(activity)
}
