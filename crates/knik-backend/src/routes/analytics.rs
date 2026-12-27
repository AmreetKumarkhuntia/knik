//! Workflow metrics, top workflows, executions and the activity feed.

use axum::Json;
use axum::http::StatusCode;
use chrono::{DateTime, NaiveTime, TimeDelta, Utc};
use knik_core::db::executions::DateRange;
use knik_core::db::{self, Activity};
use serde_json::{Value, json};

use super::Reply;
use crate::error::ApiError;
use crate::input::Params;

fn today() -> (DateTime<Utc>, DateTime<Utc>) {
    let now = Utc::now();
    (now.date_naive().and_time(NaiveTime::MIN).and_utc(), now)
}

/// The `time_range` parameter and the dates it stands for.
fn time_range(params: &Params) -> Result<(&str, DateRange), ApiError> {
    let name = params.text("time_range").unwrap_or("today");
    let last_days = |days| Some((Utc::now() - TimeDelta::days(days), Utc::now()));
    let range = match name {
        "today" => Some(today()),
        "7days" => last_days(7),
        "30days" => last_days(30),
        "90days" => last_days(90),
        "all" => None,
        _ => {
            let detail = "Invalid time_range. Must be one of: today, 7days, 30days, 90days, all";
            return Err(ApiError::new(StatusCode::BAD_REQUEST, detail));
        }
    };
    Ok((name, range))
}

pub async fn dashboard(params: Params) -> Reply {
    let workflows_limit = params.int("workflows_limit", 1..=100)?.unwrap_or(20);
    let executions_limit = params.int("executions_limit", 1..=500)?.unwrap_or(100);
    let range = Some(today());
    Ok(Json(json!({
        "success": true,
        "data": {
            "metrics": {
                "totalWorkflows": db::workflows::count().await?,
                "executionsToday": db::executions::count(range).await?,
                "successRate": db::executions::success_rate(range).await?,
            },
            "recentWorkflows": db::workflows::recent_summaries(workflows_limit).await?,
            "recentExecutions": db::executions::recent_summaries(executions_limit).await?,
        },
    })))
}

pub async fn metrics(params: Params) -> Reply {
    let (name, range) = time_range(&params)?;
    let executions = db::executions::count(range).await?;
    Ok(Json(json!({
        "success": true,
        "metrics": {
            "totalWorkflows": db::workflows::count().await?,
            "executionsToday": executions,
            "successRate": db::executions::success_rate(range).await?,
            "avgDurationMs": db::executions::average_duration(range).await?,
            "activeExecutions": db::executions::count_active().await?,
            "totalExecutions": executions,
            "timeRange": name,
        },
    })))
}

pub async fn top_workflows(params: Params) -> Reply {
    let limit = params.int("limit", 1..=100)?.unwrap_or(10);
    let (_, range) = time_range(&params)?;
    let workflows: Vec<Value> = db::workflows::top(limit, range)
        .await?
        .into_iter()
        .map(|w| {
            json!({
                "id": w.id,
                "name": w.name,
                "icon": "account_tree",
                "status": "active",
                "executions": w.executions,
                "successRate": w.success_rate,
            })
        })
        .collect();
    Ok(Json(json!({"success": true, "workflows": workflows, "total": workflows.len()})))
}

pub async fn executions(params: Params) -> Reply {
    let page = params.int("page", 1..=i64::MAX)?.unwrap_or(1);
    let page_size = params.int("page_size", 1..=100)?.unwrap_or(50);
    let data = db::executions::page(page, page_size, params.text("workflow_id"), params.text("status")).await?;
    Ok(Json(json!({"success": true, "data": data})))
}

/// For filter dropdowns.
pub async fn workflow_names() -> Reply {
    let names = db::workflows::names().await?;
    let workflows: Vec<Value> = names.into_iter().map(|(id, name)| json!({"id": id, "name": name})).collect();
    Ok(Json(json!({"success": true, "workflows": workflows})))
}

/// The activity feed, or one execution with its node timeline when `execution_id` is given.
pub async fn activity(params: Params) -> Reply {
    let limit = params.int("limit", 1..=100)?.unwrap_or(20);
    let hours_back = params.int("hours_back", 1..=168)?.unwrap_or(24);
    if let Some(id) = params.int("execution_id", i32::MIN..=i32::MAX)? {
        return execution_detail(id).await;
    }
    let now = Utc::now();
    let recent = db::executions::recent_activity(limit, hours_back).await?;
    let activities: Vec<Value> = recent.into_iter().map(|row| activity_item(row, now)).collect();
    Ok(Json(json!({"success": true, "activities": activities})))
}

async fn execution_detail(id: i32) -> Reply {
    let execution = db::executions::get(id).await?;
    let execution = execution.ok_or_else(|| ApiError::not_found(format!("Execution {id} not found")))?;
    let workflow_name = db::workflows::name(&execution.workflow_id).await?;
    let timeline: Vec<Value> = db::executions::node_executions(id)
        .await?
        .into_iter()
        .map(|node| {
            json!({
                "node_id": node.node_id,
                "node_type": node.node_type,
                "status": node.status,
                "inputs": node.inputs,
                "outputs": node.outputs,
                "error_message": node.error_message,
                "started_at": node.started_at,
                "completed_at": node.completed_at,
                "duration_ms": node.duration_ms,
            })
        })
        .collect();
    let mut execution = json!(execution);
    execution["workflow_name"] = workflow_name.as_deref().unwrap_or("Unknown Workflow").into();
    Ok(Json(json!({"success": true, "execution": execution, "timeline": timeline})))
}

fn activity_item(row: Activity, now: DateTime<Utc>) -> Value {
    let (kind, happened) = match (row.activity_type.as_str(), row.status.as_str()) {
        ("execution", "success") => ("success", "Executed Successfully"),
        ("execution", "failed") => ("error", "Failed"),
        ("execution", _) => ("info", "Started"),
        _ => ("update", "Updated"),
    };
    let ago = match (now - row.timestamp).num_seconds() {
        ..60 => "Just now".to_string(),
        seconds @ 60..3600 => format!("{}m ago", seconds / 60),
        seconds @ 3600..86400 => format!("{}h ago", seconds / 3600),
        seconds => format!("{}d ago", seconds / 86400),
    };
    let source = row.id.map_or(row.workflow_id, |id| id.to_string());
    json!({
        "id": format!("{}_{source}_{:?}", row.activity_type, row.timestamp.timestamp_micros() as f64 / 1e6),
        "type": kind,
        "title": format!("{} {happened}", row.workflow_name),
        "description": ago,
        "time": ago,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_items_say_what_happened_and_when() {
        let now = DateTime::from_timestamp_micros(1_767_225_600_500_000).unwrap();
        let item = |activity_type: &str, id, status: &str, age| {
            let row = Activity {
                activity_type: activity_type.into(),
                id,
                workflow_id: "w1".into(),
                workflow_name: "Nightly".into(),
                status: status.into(),
                timestamp: now - TimeDelta::seconds(age),
            };
            activity_item(row, now)
        };
        assert_eq!(
            item("execution", Some(7), "success", 0),
            json!({"id": "execution_7_1767225600.5", "type": "success", "title": "Nightly Executed Successfully",
                "description": "Just now", "time": "Just now"})
        );
        let update = item("update", None, "active", 200_000);
        assert_eq!((&update["type"], &update["title"]), (&json!("update"), &json!("Nightly Updated")));
        assert!(update["id"].as_str().unwrap().starts_with("update_w1_"));
        for (status, kind, title) in [("failed", "error", "Nightly Failed"), ("running", "info", "Nightly Started")] {
            let shown = item("execution", Some(7), status, 0);
            assert_eq!((&shown["type"], &shown["title"]), (&json!(kind), &json!(title)));
        }
        let ages = [(-5, "Just now"), (59, "Just now"), (310, "5m ago"), (3600, "1h ago"), (176_400, "2d ago")];
        for (age, expected) in ages {
            assert_eq!(item("execution", Some(7), "success", age)["time"], expected);
        }
    }

    #[test]
    fn time_ranges() {
        let params = |name: &str| Params([("time_range".to_string(), name.to_string())].into());
        let (start, end) = time_range(&params("7days")).unwrap().1.unwrap();
        assert_eq!((end - start).num_days(), 7);
        let (start, end) = time_range(&params("today")).unwrap().1.unwrap();
        assert!(start.time() == NaiveTime::MIN && start.date_naive() == end.date_naive());
        assert!(time_range(&params("all")).unwrap().1.is_none());
        assert!(time_range(&params("yesterday")).is_err());
    }
}
