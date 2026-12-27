//! The repositories against a real Postgres. Skipped unless KNIK_TEST_DATABASE_URL names a database that may be wiped:
//! the test drops its whole public schema. One test function, since the pool belongs to one runtime.

use chrono::{Duration, SubsecRound, Utc};
use knik_core::db::{self, ConversationScope, executions::Outcome, schedules::NewSchedule};
use serde_json::{Map, Value, json};
use sqlx::Connection;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

#[tokio::test]
async fn repositories() {
    let Ok(url) = std::env::var("KNIK_TEST_DATABASE_URL") else {
        eprintln!("skipped: KNIK_TEST_DATABASE_URL is not set");
        return;
    };
    let mut admin = sqlx::PgConnection::connect(&url).await.unwrap();
    sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public").execute(&mut admin).await.unwrap();
    db::connect_to(&url).await.unwrap();

    assert!(db::settings::get_all().await.unwrap_err().is_undefined_table());
    assert_eq!(db::migrations::run().await.unwrap().len(), 15);
    assert!(db::migrations::run().await.unwrap().is_empty());
    // Like an install that predates schema_migrations: every file runs again over the migrated schema.
    sqlx::query("DROP TABLE schema_migrations").execute(&mut admin).await.unwrap();
    assert_eq!(db::migrations::run().await.unwrap().len(), 15);

    settings_and_keys().await;
    conversations().await;
    workflows_and_executions(&mut admin).await;
    db::close().await;
}

async fn settings_and_keys() {
    db::settings::set_many(&object(json!({"temperature": 0.5, "ai_model": null}))).await.unwrap();
    db::settings::set_many(&object(json!({"temperature": 1, "username": "x"}))).await.unwrap();
    let stored = db::settings::get_all().await.unwrap();
    assert_eq!(Value::Object(stored), json!({"temperature": 1, "ai_model": null, "username": "x"}));
    assert!(db::settings::delete("username").await.unwrap());
    assert!(!db::settings::delete("username").await.unwrap());

    db::tool_groups::set_enabled("shell", false).await.unwrap();
    db::tool_groups::set_enabled("file", false).await.unwrap();
    db::tool_groups::set_enabled("file", true).await.unwrap();
    let overrides = db::tool_groups::get_overrides().await.unwrap();
    assert_eq!((overrides.get("shell"), overrides.get("file")), (Some(&false), Some(&true)));

    let key = db::api_keys::create("mine", vec!["chat".into()]).await.unwrap();
    assert!(key.key.starts_with(&key.key_prefix) && key.key.len() == 58);
    assert_eq!(db::api_keys::find_id(&key.key).await.unwrap(), Some(key.id.clone()));
    assert_eq!(db::api_keys::find_id(&format!("{}x", key.key_prefix)).await.unwrap(), None);
    db::api_keys::mark_used(&key.id).await.unwrap();
    assert!(db::api_keys::list().await.unwrap()[0].last_used_at.is_some());
    assert!(db::api_keys::delete(&key.id).await.unwrap());
}

async fn conversations() {
    let user = db::users::get_or_create("telegram", "42", Some("Ann")).await.unwrap();
    let again = db::users::get_or_create("telegram", "42", None).await.unwrap();
    assert_eq!((again.id.as_str(), again.display_name.as_deref()), (user.id.as_str(), Some("Ann")));

    let web = db::conversations::create(Some("web"), None, Some("web")).await.unwrap();
    let legacy = db::conversations::create(None, None, None).await.unwrap();
    let bot = db::conversations::create(None, Some(&user.id), Some("telegram")).await.unwrap();

    let (local, owned) = (ConversationScope::local(), ConversationScope::owned_by(&user.id));
    let ids = |list: Vec<db::Conversation>| list.into_iter().map(|c| c.id).collect::<Vec<_>>();
    assert_eq!(ids(db::conversations::list(&local, 10, 0).await.unwrap()), [legacy, web.clone()]);
    assert_eq!(ids(db::conversations::list(&owned, 10, 0).await.unwrap()), std::slice::from_ref(&bot));
    assert!(db::conversations::list(&ConversationScope::default(), 10, 0).await.unwrap().is_empty());
    assert_eq!(db::conversations::in_scope(&bot, &local).await.unwrap(), Some(false));
    assert_eq!(db::conversations::in_scope(&web, &local).await.unwrap(), Some(true));
    assert_eq!(db::conversations::in_scope("none", &local).await.unwrap(), None);
    assert!(db::conversations::get(&bot, &local).await.unwrap().is_none());

    let usage = json!({"usage": {"input_tokens": 3, "output_tokens": 4, "total_tokens": 7}, "message_id": "m2"});
    db::conversations::append_message(&web, "user", "hi\0", object(json!({"message_id": "m1"})), 0).await.unwrap();
    db::conversations::append_message(&web, "assistant", "hello", object(usage), 7).await.unwrap();
    let full = db::conversations::get(&web, &local).await.unwrap().unwrap();
    assert_eq!((full.message_count, full.total_tokens, full.preview.as_deref()), (2, 7, Some("hello")));
    assert_eq!(full.messages[0].content, "hi");
    assert_eq!(db::conversations::recent_messages(&web, 1).await.unwrap().len(), 1);
    assert_eq!(db::conversations::messages_from(&web, "m2").await.unwrap().len(), 1);
    assert_eq!(db::conversations::messages_from(&web, "gone").await.unwrap().len(), 2);
    assert_eq!(db::conversations::count_messages(&web, "assistant").await.unwrap(), 1);
    let usage = db::conversations::token_usage(&web).await.unwrap();
    assert_eq!((usage.total, usage.db_total, usage.partial_data), (7, 7, false));

    assert_eq!(db::conversations::increment_compacted_count(&web).await.unwrap(), 1);
    db::conversations::set_compaction_state(&web, "m2", 0).await.unwrap();
    assert_eq!(db::conversations::compaction_state(&web).await.unwrap(), (Some("m2".into()), 0));
    assert!(db::conversations::update_title(&web, "new").await.unwrap());
    assert!(db::conversations::delete(&web).await.unwrap());
    assert!(db::conversations::messages(&web).await.unwrap().is_empty());
}

async fn workflows_and_executions(admin: &mut sqlx::PgConnection) {
    db::workflows::save("w1", "One", None, &json!({"nodes": {}})).await.unwrap();
    db::workflows::save("w1", "First", Some("d"), &json!({"nodes": {}, "connections": []})).await.unwrap();
    assert_eq!(db::workflows::get("w1").await.unwrap().unwrap().name, "First");
    assert_eq!(db::workflows::names().await.unwrap(), [("w1".to_string(), "First".to_string())]);

    let ok = db::executions::create("w1", &json!({"a": 1})).await.unwrap();
    let outcome =
        Outcome { status: "success", outputs: Some(json!({"b": 2})), duration_ms: Some(10), ..Outcome::default() };
    db::executions::log_node(ok, "n", "function", &json!({}), outcome.clone()).await.unwrap();
    db::executions::complete(ok, outcome).await.unwrap();
    let stale = db::executions::create("w1", &json!({})).await.unwrap();
    assert_eq!(db::executions::count_active().await.unwrap(), 1);
    assert_eq!(db::executions::fail_stale(60, "gone").await.unwrap(), 0);
    sqlx::query("UPDATE executions SET started_at = now() - interval '2 hours' WHERE id = $1")
        .bind(stale)
        .execute(admin)
        .await
        .unwrap();
    assert_eq!(db::executions::fail_stale(60, "gone").await.unwrap(), 1);
    assert_eq!(db::executions::get(stale).await.unwrap().unwrap().error_message.as_deref(), Some("gone"));

    let range = Some((Utc::now() - Duration::hours(1), Utc::now() + Duration::minutes(1)));
    assert_eq!((db::executions::count(None).await.unwrap(), db::executions::count(range).await.unwrap()), (2, 1));
    assert_eq!(db::executions::success_rate(None).await.unwrap(), 50.0);
    assert_eq!(db::executions::success_rate(range).await.unwrap(), 100.0);
    assert_eq!(db::executions::average_duration(None).await.unwrap(), 10.0);
    assert_eq!(db::executions::node_executions(ok).await.unwrap()[0].outputs, json!({"b": 2}));
    assert_eq!(db::executions::history("w1").await.unwrap().len(), 2);
    let page = db::executions::page(1, 1, Some("w1"), Some("ALL")).await.unwrap();
    assert_eq!((page.total, page.total_pages, page.executions[0].id), (2, 2, ok));
    assert_eq!(db::executions::page(1, 50, None, Some("failed")).await.unwrap().total, 1);
    assert_eq!(db::executions::recent_activity(10, 1).await.unwrap().len(), 2);
    assert_eq!(db::workflows::top(5, None).await.unwrap()[0].success_rate, 50.0);
    assert_eq!(db::workflows::recent_summaries(5).await.unwrap()[0].status, "active");

    // Postgres keeps microseconds.
    let due = Utc::now().trunc_subsecs(6);
    let schedule = NewSchedule {
        target_workflow_id: "w1",
        timezone: "UTC",
        schedule_description: "every hour",
        next_run_at: due,
        recurrence_seconds: Some(3600),
    };
    let id = db::schedules::create(schedule).await.unwrap();
    let next = due + Duration::hours(1);
    let claimed = db::schedules::claim_due_run(id, due, Some(next)).await.unwrap().unwrap();
    assert_eq!((claimed.next_run_at, claimed.enabled), (Some(next), true));
    assert!(db::schedules::claim_due_run(id, due, Some(next)).await.unwrap().is_none(), "claimed twice");
    assert!(!db::schedules::claim_due_run(id, next, None).await.unwrap().unwrap().enabled);
    assert!(db::schedules::list(true).await.unwrap().is_empty());
    assert!(db::schedules::toggle(id, true).await.unwrap().unwrap().enabled);
    assert_eq!(db::schedules::delete_by_workflow("w1").await.unwrap(), 1);
    assert!(db::workflows::delete("w1").await.unwrap());
    assert_eq!(db::executions::count(None).await.unwrap(), 0);
}
