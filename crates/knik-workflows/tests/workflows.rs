//! Workflows, schedules and the scheduler against a real Postgres. Skipped unless KNIK_TEST_DATABASE_URL names a
//! database that may be wiped: the test deletes every workflow. One test function, since the pool belongs to one runtime.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{TimeDelta, Utc};
use knik_core::config::Config;
use knik_core::db::{self, ExecutionRecord, executions, schedules::NewSchedule};
use knik_workflows::{AiClientFactory, Scheduler, WorkflowError, schedule_service, workflow_service};
use serde_json::{Map, Value, json};
use tokio::time::{sleep, timeout};

#[tokio::test]
async fn workflows_and_schedules() {
    let Ok(url) = std::env::var("KNIK_TEST_DATABASE_URL") else {
        eprintln!("skipped: KNIK_TEST_DATABASE_URL is not set");
        return;
    };
    db::connect_to(&url).await.unwrap();
    db::migrations::run().await.unwrap();
    for workflow in workflow_service::list().await.unwrap() {
        workflow_service::delete(&workflow.id).await.unwrap();
    }
    Config::install(Config { scheduler_check_interval: 1, scheduler_max_concurrent: 1, ..Config::from_env() });

    services().await;
    runs().await;
    failing_runs().await;
    a_due_schedule_runs_once().await;
    stopping().await;
    abandoned_runs().await;
    db::close().await;
}

fn scheduler() -> Arc<Scheduler> {
    let factory: AiClientFactory = Arc::new(|_, _| Box::pin(async { unreachable!("no AI nodes here") }));
    Scheduler::new(factory)
}

async fn save(id: &str, nodes: Value, connections: Value) {
    let definition = json!({"nodes": nodes, "connections": connections});
    workflow_service::create(id, &definition, None, Some(id)).await.unwrap();
}

/// A schedule that was due a second ago.
async fn due(workflow_id: &str, recurrence_seconds: Option<i32>) -> i32 {
    let schedule = NewSchedule {
        target_workflow_id: workflow_id,
        timezone: "UTC",
        schedule_description: "test",
        next_run_at: Utc::now() - TimeDelta::seconds(1),
        recurrence_seconds,
    };
    db::schedules::create(schedule).await.unwrap()
}

/// Asks until there is an answer, for at most 10 seconds.
async fn wait_for<T, F: Future<Output = Option<T>>>(mut ask: impl FnMut() -> F) -> T {
    let started = Instant::now();
    loop {
        if let Some(answer) = ask().await {
            return answer;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "waited too long");
        sleep(Duration::from_millis(50)).await;
    }
}

/// The only execution of a workflow, once it has this status.
async fn execution(workflow_id: &str, status: &str) -> ExecutionRecord {
    wait_for(async || {
        let mut history = executions::history(workflow_id).await.unwrap();
        assert!(history.len() <= 1, "{workflow_id} ran more than once");
        history.pop().filter(|execution| execution.status == status)
    })
    .await
}

async fn services() {
    let legacy =
        json!({"nodes": {"a": {"type": "FunctionExecutionNode", "function": "uuid_generate"}}, "connections": []});
    let created = workflow_service::create("First", &legacy, Some("d"), None).await.unwrap();
    let id = created["workflow_id"].as_str().unwrap();
    assert!(id.starts_with("workflow_") && id.len() == 21, "{id}");
    let stored = workflow_service::get(id).await.unwrap().unwrap();
    assert_eq!(
        stored.definition["nodes"]["a"],
        json!({"type": "FunctionExecutionNode", "function_name": "uuid_generate"})
    );

    let updated = workflow_service::update(id, "Second", &legacy, None).await.unwrap();
    assert_eq!(updated, json!({"success": true, "workflow_id": id, "name": "Second", "description": "d"}));
    let broken = workflow_service::update(id, "x", &json!({}), None).await.unwrap_err();
    assert!(matches!(broken, WorkflowError::Invalid { .. }));
    // An unknown id is reported before the definition is looked at.
    let missing = workflow_service::update("nope", "x", &json!({}), None).await.unwrap_err();
    assert_eq!(missing.to_value(), json!({"error": "Workflow nope not found", "workflow_id": "nope"}));

    let schedule = schedule_service::create(id, "daily at 9am", "America/New_York").await.unwrap();
    let schedule_id = schedule["schedule_id"].as_i64().unwrap() as i32;
    assert_eq!(schedule["recurrence_seconds"], 86_400);
    let message = schedule["message"].as_str().unwrap();
    assert!(message.starts_with("Schedule created successfully. Next run at 20"), "{message}");
    assert!(message.ends_with(" 09:00:00 EST") || message.ends_with(" 09:00:00 EDT"), "{message}");
    assert!(!schedule_service::toggle(schedule_id, false).await.unwrap().unwrap().enabled);
    assert!(schedule_service::toggle(-1, false).await.unwrap().is_none());
    assert!(schedule_service::list(true).await.unwrap().is_empty());
    let listed = schedule_service::list(false).await.unwrap();
    assert_eq!(listed[0].next_run_at.unwrap().to_rfc3339()[..19], shown_in_utc(&schedule["next_run_at"]));
    let other = schedule_service::create(id, "hourly", "UTC").await.unwrap()["schedule_id"].as_i64().unwrap() as i32;
    schedule_service::delete(other).await.unwrap();

    let deleted = workflow_service::delete(id).await.unwrap();
    assert_eq!(deleted["message"], "Workflow removed with 1 associated schedules");
    assert!(
        workflow_service::get(id).await.unwrap().is_none() && schedule_service::list(false).await.unwrap().is_empty()
    );
    assert!(matches!(workflow_service::delete(id).await.unwrap_err(), WorkflowError::NotFound { .. }));
}

fn shown_in_utc(moment: &Value) -> String {
    let moment = chrono::DateTime::parse_from_rfc3339(moment.as_str().unwrap()).unwrap();
    moment.to_utc().format("%Y-%m-%dT%H:%M:%S").to_string()
}

async fn runs() {
    let nodes = json!({
        "start": {"type": "StartNode"},
        "shout": {"type": "FunctionExecutionNode", "function_name": "string_to_upper", "params": {"text": "{input.name}"}},
        "check": {"type": "ConditionalBranchNode", "condition": "'{shout.output}' == 'ADA'"},
        "yes": {"type": "FunctionExecutionNode", "function_name": "json_parse", "params": {"data": "{\"answer\": 1}"}},
        "no": {"type": "FunctionExecutionNode", "function_name": "json_parse", "params": {"data": "{\"answer\": 2}"}},
        "merge": {"type": "FlowMergeNode"},
    });
    let connections = json!([
        {"from_id": "start", "to_id": "shout"},
        {"from_id": "shout", "to_id": "check"},
        {"from_id": "check", "to_id": "yes", "condition": "true"},
        {"from_id": "check", "to_id": "no", "condition": "false"},
        {"from_id": "yes", "to_id": "merge"},
        {"from_id": "no", "to_id": "merge"},
    ]);
    save("branches", nodes, connections).await;
    for (name, branch, answer) in [("ada", "yes", 1), ("bob", "no", 2)] {
        let inputs = json!({"name": name}).as_object().unwrap().clone();
        let outputs = scheduler().run("branches", inputs).await.unwrap();
        let ran: Vec<&str> = outputs.keys().map(String::as_str).collect();
        assert_eq!(ran, ["start", "shout", "check", branch, "merge"]);
        assert_eq!(outputs["merge"], json!({"name": name, "status": "success", "answer": answer}));

        let record = executions::history("branches").await.unwrap().remove(0);
        assert_eq!((record.status.as_str(), &record.inputs), ("success", &json!({"name": name})));
        assert_eq!(record.outputs, Value::Object(outputs));
        assert!(record.duration_ms.is_some() && record.completed_at.is_some());
        let steps = executions::node_executions(record.id).await.unwrap();
        assert_eq!(steps.len(), 5);
        assert_eq!((steps[1].node_type.as_str(), steps[1].status.as_str()), ("FunctionExecutionNode", "success"));
        assert_eq!(steps[1].inputs, json!({"input": {"name": name}, "start": {}}));
    }

    // A run whose caller stops waiting is still finished and recorded.
    save(
        "slow",
        json!({"wait": {"type": "FunctionExecutionNode", "function_name": "sleep", "params": {"seconds": 0.5}}}),
        json!([]),
    )
    .await;
    let caller = scheduler();
    assert!(timeout(Duration::from_millis(100), caller.run("slow", Map::new())).await.is_err());
    execution("slow", "success").await;
}

async fn failing_runs() {
    let function =
        |name: &str, params: Value| json!({"type": "FunctionExecutionNode", "function_name": name, "params": params});
    let nodes = json!({
        "bad": function("json_parse", json!({"data": "nope"})),
        "good": function("sleep", json!({"seconds": 0.05})),
        "after": function("uuid_generate", json!({})),
    });
    save("failing", nodes, json!([{"from_id": "bad", "to_id": "after"}])).await;
    let error = scheduler().run("failing", Map::new()).await.unwrap_err();
    assert!(matches!(&error, WorkflowError::Failed(message) if message == "Node(s) failed: bad"), "{error}");
    let record = execution("failing", "failed").await;
    assert_eq!(record.error_message.as_deref(), Some("Node(s) failed: bad"));
    let mut steps = executions::node_executions(record.id).await.unwrap();
    steps.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    // The node beside the failed one is recorded too; the one after it never ran.
    let shown: Vec<_> = steps.iter().map(|step| (step.node_id.as_str(), step.status.as_str())).collect();
    assert_eq!(shown, [("bad", "failed"), ("good", "success")]);
    let message = steps[0].error_message.as_deref().unwrap();
    assert!(message.starts_with("Function json_parse execution failed: JSON parse failed: "), "{message}");

    // Saved before validation existed.
    db::workflows::save("broken", "broken", None, &json!({"nodes": {}})).await.unwrap();
    let error = scheduler().run("broken", Map::new()).await.unwrap_err();
    assert!(matches!(error, WorkflowError::Invalid { .. }));
    let message = execution("broken", "failed").await.error_message.unwrap();
    assert_eq!(message, "Invalid workflow definition: Definition must contain 'connections' key");

    let missing = scheduler().run("nope", Map::new()).await.unwrap_err().to_value();
    assert_eq!(missing, json!({"error": "Workflow nope not found.", "workflow_id": "nope"}));
}

async fn a_due_schedule_runs_once() {
    save("hourly", json!({"id": {"type": "FunctionExecutionNode", "function_name": "uuid_generate"}}), json!([])).await;
    let id = due("hourly", Some(3600)).await;
    let schedulers = [scheduler(), scheduler()];
    for scheduler in &schedulers {
        scheduler.start();
        scheduler.start();
    }
    execution("hourly", "success").await;
    // Long enough for both to poll again.
    sleep(Duration::from_millis(1500)).await;
    execution("hourly", "success").await;
    let schedule = schedule_service::list(true).await.unwrap().into_iter().find(|s| s.id == id).unwrap();
    let ahead = schedule.next_run_at.unwrap() - Utc::now();
    assert!(ahead > TimeDelta::minutes(59) && ahead < TimeDelta::minutes(60), "{ahead}");

    save("once", json!({"id": {"type": "FunctionExecutionNode", "function_name": "uuid_generate"}}), json!([])).await;
    let id = due("once", None).await;
    execution("once", "success").await;
    let schedule = schedule_service::list(false).await.unwrap().into_iter().find(|s| s.id == id).unwrap();
    assert!(!schedule.enabled);
    for scheduler in &schedulers {
        scheduler.stop().await;
    }
}

async fn stopping() {
    let long = json!({"wait": {"type": "FunctionExecutionNode", "function_name": "sleep", "params": {"seconds": 600}}});
    save("long", long.clone(), json!([])).await;
    save("waiting", long, json!([])).await;
    due("long", Some(3600)).await;
    let scheduler = scheduler();
    scheduler.start();
    let running = execution("long", "running").await;
    // The only slot is taken, so this one stays due.
    let waiting = due("waiting", Some(3600)).await;
    sleep(Duration::from_millis(1500)).await;

    let stopping = Instant::now();
    scheduler.stop().await;
    assert!(stopping.elapsed() < Duration::from_secs(5));
    let stopped = executions::get(running.id).await.unwrap().unwrap();
    assert_eq!((stopped.status.as_str(), stopped.error_message.as_deref()), ("failed", Some("cancelled")));
    assert!(executions::node_executions(running.id).await.unwrap().is_empty());
    assert!(executions::history("waiting").await.unwrap().is_empty());
    let left = schedule_service::list(true).await.unwrap().into_iter().find(|s| s.id == waiting).unwrap();
    assert!(left.next_run_at.unwrap() < Utc::now());

    // It can be started again, and then runs what was left.
    scheduler.start();
    execution("waiting", "running").await;
    scheduler.stop().await;
    scheduler.stop().await;
    execution("waiting", "failed").await;
}

async fn abandoned_runs() {
    save("abandoned", json!({"start": {"type": "StartNode"}}), json!([])).await;
    let id = executions::create("abandoned", &json!({})).await.unwrap();
    let recent = scheduler();
    recent.start();
    sleep(Duration::from_millis(500)).await;
    recent.stop().await;
    assert_eq!(executions::get(id).await.unwrap().unwrap().status, "running", "it may still be in progress");

    Config::install(Config { scheduler_stale_execution_seconds: 0, ..Config::clone(&Config::current()) });
    let scheduler = scheduler();
    scheduler.start();
    let message = execution("abandoned", "failed").await.error_message.unwrap();
    assert_eq!(message, "Abandoned: still running at worker startup, more than 0s after it started");
    scheduler.stop().await;
}
