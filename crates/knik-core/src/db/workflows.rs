//! Workflow definitions, plus the per-workflow analytics queries.

use serde_json::Value;
use sqlx::{Postgres, QueryBuilder};

use super::executions::DateRange;
use super::models::{TopWorkflow, Workflow, WorkflowSummary};
use super::pool::{DbResult, pool};

/// Insert the workflow, or overwrite name, description and definition when the id exists.
pub async fn save(id: &str, name: &str, description: Option<&str>, definition: &Value) -> DbResult<()> {
    sqlx::query(
        "INSERT INTO workflows (id, name, description, definition)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (id) DO UPDATE
         SET name = EXCLUDED.name, description = EXCLUDED.description, definition = EXCLUDED.definition,
             updated_at = CURRENT_TIMESTAMP",
    )
    .bind(id)
    .bind(name)
    .bind(description)
    .bind(definition)
    .execute(&pool().await?)
    .await?;
    Ok(())
}

pub async fn get(id: &str) -> DbResult<Option<Workflow>> {
    Ok(sqlx::query_as("SELECT * FROM workflows WHERE id = $1").bind(id).fetch_optional(&pool().await?).await?)
}

/// Newest first.
pub async fn list() -> DbResult<Vec<Workflow>> {
    Ok(sqlx::query_as("SELECT * FROM workflows ORDER BY created_at DESC").fetch_all(&pool().await?).await?)
}

pub async fn delete(id: &str) -> DbResult<bool> {
    let done = sqlx::query("DELETE FROM workflows WHERE id = $1").bind(id).execute(&pool().await?).await?;
    Ok(done.rows_affected() > 0)
}

pub async fn name(id: &str) -> DbResult<Option<String>> {
    Ok(sqlx::query_scalar("SELECT name FROM workflows WHERE id = $1").bind(id).fetch_optional(&pool().await?).await?)
}

pub async fn count() -> DbResult<i64> {
    Ok(sqlx::query_scalar("SELECT COUNT(*) FROM workflows").fetch_one(&pool().await?).await?)
}

/// (id, name) of every workflow by name, for filter dropdowns.
pub async fn names() -> DbResult<Vec<(String, String)>> {
    Ok(sqlx::query_as("SELECT id, name FROM workflows ORDER BY name ASC").fetch_all(&pool().await?).await?)
}

/// Most recently run first.
pub async fn recent_summaries(limit: i64) -> DbResult<Vec<WorkflowSummary>> {
    let summaries = sqlx::query_as(
        "SELECT w.id, w.name, MAX(e.started_at) AS last_executed_at, COUNT(e.id) AS total_executions,
             CASE WHEN MAX(e.started_at) >= NOW() - INTERVAL '7 days' THEN 'active' ELSE 'inactive' END AS status
         FROM workflows w LEFT JOIN executions e ON w.id = e.workflow_id
         GROUP BY w.id, w.name
         ORDER BY last_executed_at DESC NULLS LAST, w.created_at DESC
         LIMIT $1",
    )
    .bind(limit)
    .fetch_all(&pool().await?)
    .await?;
    Ok(summaries)
}

/// By execution count, counting only the runs in `range`.
pub async fn top(limit: i64, range: DateRange) -> DbResult<Vec<TopWorkflow>> {
    let mut query = QueryBuilder::<Postgres>::new(
        "SELECT w.id, w.name, COUNT(e.id) AS executions,
             COALESCE(ROUND(
                 COUNT(e.id) FILTER (WHERE e.status = 'success')::numeric / NULLIF(COUNT(e.id), 0) * 100, 2
             ), 0)::FLOAT8 AS success_rate
         FROM workflows w LEFT JOIN executions e ON w.id = e.workflow_id",
    );
    if let Some((start, end)) = range {
        query.push(" AND e.started_at >= ").push_bind(start).push(" AND e.started_at <= ").push_bind(end);
    }
    query.push(" GROUP BY w.id, w.name ORDER BY executions DESC, w.created_at DESC LIMIT ").push_bind(limit);
    Ok(query.build_query_as().fetch_all(&pool().await?).await?)
}
