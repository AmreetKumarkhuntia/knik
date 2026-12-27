//! Schedules that trigger workflows.

use chrono::{DateTime, Utc};
use sqlx::{Postgres, QueryBuilder};

use super::models::Schedule;
use super::pool::{DbResult, pool};

const COLUMNS: &str = "id, target_workflow_id, COALESCE(enabled, true) AS enabled,
     COALESCE(timezone, 'UTC') AS timezone, schedule_description, next_run_at, recurrence_seconds, created_at,
     updated_at, last_executed_at";

pub struct NewSchedule<'a> {
    pub target_workflow_id: &'a str,
    pub timezone: &'a str,
    pub schedule_description: &'a str,
    pub next_run_at: DateTime<Utc>,
    pub recurrence_seconds: Option<i32>,
}

/// Insert an enabled schedule and return its id.
pub async fn create(schedule: NewSchedule<'_>) -> DbResult<i32> {
    let id = sqlx::query_scalar(
        "INSERT INTO schedules (target_workflow_id, enabled, timezone, schedule_description, next_run_at,
             recurrence_seconds, created_at, updated_at)
         VALUES ($1, true, $2, $3, $4, $5, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
         RETURNING id",
    )
    .bind(schedule.target_workflow_id)
    .bind(schedule.timezone)
    .bind(schedule.schedule_description)
    .bind(schedule.next_run_at)
    .bind(schedule.recurrence_seconds)
    .fetch_one(&pool().await?)
    .await?;
    Ok(id)
}

pub async fn list(enabled_only: bool) -> DbResult<Vec<Schedule>> {
    let mut query = select();
    query.push(" FROM schedules");
    if enabled_only {
        query.push(" WHERE enabled");
    }
    query.push(" ORDER BY id");
    Ok(query.build_query_as().fetch_all(&pool().await?).await?)
}

/// Take the occurrence of an enabled schedule due at `due_at`, so that only one caller runs it.
///
/// Moves the schedule on to `next_run_at`, or disables it when that is `None` (a one-shot schedule), and stamps
/// `last_executed_at`. Returns the updated schedule, or `None` when the schedule is no longer enabled and due at
/// `due_at`: another poller claimed the occurrence first, or the schedule was changed or deleted meanwhile.
pub async fn claim_due_run(
    id: i32,
    due_at: DateTime<Utc>,
    next_run_at: Option<DateTime<Utc>>,
) -> DbResult<Option<Schedule>> {
    let mut query = QueryBuilder::<Postgres>::new("UPDATE schedules SET next_run_at = COALESCE(");
    query.push_bind(next_run_at).push(", next_run_at), enabled = ").push_bind(next_run_at.is_some());
    query.push(", last_executed_at = CURRENT_TIMESTAMP, updated_at = CURRENT_TIMESTAMP WHERE id = ").push_bind(id);
    query.push(" AND enabled AND next_run_at = ").push_bind(due_at).push(" RETURNING ").push(COLUMNS);
    Ok(query.build_query_as().fetch_optional(&pool().await?).await?)
}

/// Set `enabled` and return the updated schedule, or `None` when the id does not exist.
pub async fn toggle(id: i32, enabled: bool) -> DbResult<Option<Schedule>> {
    let mut query = QueryBuilder::<Postgres>::new("UPDATE schedules SET enabled = ");
    query.push_bind(enabled).push(", updated_at = CURRENT_TIMESTAMP WHERE id = ").push_bind(id);
    query.push(" RETURNING ").push(COLUMNS);
    Ok(query.build_query_as().fetch_optional(&pool().await?).await?)
}

pub async fn delete(id: i32) -> DbResult<bool> {
    let done = sqlx::query("DELETE FROM schedules WHERE id = $1").bind(id).execute(&pool().await?).await?;
    Ok(done.rows_affected() > 0)
}

/// Delete every schedule targeting the workflow; returns how many were deleted.
pub async fn delete_by_workflow(workflow_id: &str) -> DbResult<u64> {
    let done = sqlx::query("DELETE FROM schedules WHERE target_workflow_id = $1")
        .bind(workflow_id)
        .execute(&pool().await?)
        .await?;
    Ok(done.rows_affected())
}

fn select() -> QueryBuilder<Postgres> {
    let mut query = QueryBuilder::new("SELECT ");
    query.push(COLUMNS);
    query
}
