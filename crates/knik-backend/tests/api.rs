//! Every route over HTTP, with the mock AI provider and a real Postgres. Skipped unless KNIK_TEST_DATABASE_URL names a
//! database that may be wiped: the test drops its whole public schema. One test function, since the settings under test
//! come from the process environment and the pool belongs to one runtime.

#[path = "api/http.rs"]
mod http;

use std::time::Duration;

use knik_core::config::Config;
use knik_core::db;
use reqwest::Method;
use serde_json::{Value, json};
use sqlx::Connection;

use http::{Api, answer, keys, stream, text};

const MASK: &str = "••••••";

#[test]
fn api() {
    let Ok(url) = std::env::var("KNIK_TEST_DATABASE_URL") else {
        eprintln!("skipped: KNIK_TEST_DATABASE_URL is not set");
        return;
    };
    for setting in Config::user_settings() {
        remove_env(setting.env);
    }
    for name in ["KNIK_WEB_CORS_ORIGINS", "KNIK_WEB_TOOL_CONSENT", "KNIK_WEB_REQUIRE_API_KEY"] {
        remove_env(name);
    }
    set_env("KNIK_AI_PROVIDER", "mock");
    set_env("KNIK_AI_MODEL", "mock-model");
    // Nothing listens there, so a machine without the voice model answers without audio instead of downloading it.
    set_env("HTTPS_PROXY", "http://127.0.0.1:1");
    set_env("ALL_PROXY", "http://127.0.0.1:1");

    let key = block_on(async {
        let mut admin = sqlx::PgConnection::connect(&url).await.unwrap();
        sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public").execute(&mut admin).await.unwrap();
        db::connect_to(&url).await.unwrap();
        db::migrations::run().await.unwrap();

        let api = Api::start().await;
        open_routes_and_errors(&api).await;
        cross_origin(&api).await;
        settings(&api).await;
        tool_groups(&api).await;
        conversations(&api).await;
        chat(&api).await;
        chat_stream(&api).await;
        let workflow_id = workflows(&api).await;
        cron(&api, &workflow_id).await;
        analytics(&api, &workflow_id).await;
        let key = api_keys(&api).await;
        api.stop().await;
        key
    });

    set_env("KNIK_WEB_REQUIRE_API_KEY", "true");
    block_on(async {
        db::connect_to(&url).await.unwrap();
        let api = Api::start().await;
        stored_settings_survive_a_restart(&api, &key).await;
        required_key(&api, &key).await;
        api.stop().await;
    });

    remove_env("KNIK_WEB_REQUIRE_API_KEY");
    set_env("KNIK_DB_HOST", "127.0.0.1");
    set_env("KNIK_DB_PORT", "1");
    set_env("KNIK_DB_CONNECT_TIMEOUT", "1");
    block_on(async {
        let api = Api::start().await;
        without_a_database(&api).await;
        api.stop().await;
    });
}

// SAFETY (both): called between runtimes, while this test's thread is the only one running.
fn set_env(name: &str, value: &str) {
    unsafe { std::env::set_var(name, value) }
}

fn remove_env(name: &str) {
    unsafe { std::env::remove_var(name) }
}

fn block_on<T>(test: impl Future<Output = T>) -> T {
    tokio::runtime::Runtime::new().unwrap().block_on(test)
}

async fn open_routes_and_errors(api: &Api) {
    assert_eq!(api.get("/").await, json!({"name": "Knik AI Assistant API", "version": "2.0.0", "status": "running"}));
    assert_eq!(api.get("/health").await, json!({"status": "healthy"}));
    assert_eq!(api.send(Method::GET, "/api/nope", None).await, (404, json!({"detail": "Not Found"})));
    let wrong_method = api.send(Method::DELETE, "/api/admin/settings", None).await;
    assert_eq!(wrong_method, (405, json!({"detail": "Method Not Allowed"})));
    // Both spellings of every path work.
    assert_eq!(api.get("/api/workflows").await, api.get("/api/workflows/").await);
    assert_eq!(api.get("/api/admin/mcp-tools").await, api.get("/api/admin/mcp-tools/").await);

    // A page on another site can send these without a preflight, so they must not write anything.
    for content_type in [None, Some("text/plain")] {
        let mut request = api.request(Method::POST, "/api/admin/settings").body(r#"{"display_name": "pwned"}"#);
        if let Some(content_type) = content_type {
            request = request.header("content-type", content_type);
        }
        let refused = answer(request.send().await.unwrap()).await;
        assert_eq!(refused, (415, json!({"detail": "Content-Type must be application/json"})));
    }
    assert_eq!(api.setting("display_name").await["value"], Value::Null);
}

async fn cross_origin(api: &Api) {
    let ask = async |method: Method, origin: &str| {
        let request = api.request(method, "/api/admin/settings").header("origin", origin);
        let request = request.header("access-control-request-method", "POST");
        request.header("access-control-request-headers", "content-type,x-api-key").send().await.unwrap()
    };
    for origin in ["http://localhost:8020", "http://127.0.0.1:8020", "http://tauri.localhost", "tauri://localhost"] {
        let preflight = ask(Method::OPTIONS, origin).await;
        assert_eq!(preflight.status(), 200);
        assert_eq!(preflight.headers()["access-control-allow-origin"], origin);
        assert_eq!(preflight.headers()["access-control-allow-credentials"], "true");
        assert_eq!(preflight.headers()["access-control-allow-headers"], "content-type,x-api-key");
        assert_eq!(ask(Method::GET, origin).await.headers()["access-control-allow-origin"], origin);
    }
    for method in [Method::OPTIONS, Method::GET] {
        let refused = ask(method, "https://evil.example").await;
        assert!(!refused.headers().contains_key("access-control-allow-origin"));
    }
}

async fn settings(api: &Api) {
    assert_eq!(api.setting("ai_provider").await["value"], "mock");
    assert_eq!(api.setting("ai_provider").await["source"], "env");
    assert_eq!(api.setting("custom_api_key").await["value"], "");

    let change = json!({"temperature": 0.3, "custom_api_base": "http://llm.local/v1", "custom_api_key": "sk-1",
        "voice_name": "am_adam", "display_name": "Ada"});
    let saved = api.post("/api/admin/settings", change).await;
    assert_eq!(saved, json!({"status": "success", "message": "Settings updated"}));
    let temperature = api.setting("temperature").await;
    assert_eq!((&temperature["value"], &temperature["source"]), (&json!(0.3), &json!("db")));
    assert_eq!(api.setting("custom_api_key").await["value"], MASK);
    assert_eq!(Config::current().temperature, 0.3, "library code does not see the new value");

    // The mask posted back keeps the key; a new base without a key drops it.
    api.post("/api/admin/settings", json!({"custom_api_key": MASK})).await;
    assert_eq!(db::settings::get_all().await.unwrap()["custom_api_key"], "sk-1");
    api.post("/api/admin/settings", json!({"custom_api_base": "http://b.local/v1", "custom_api_key": MASK})).await;
    assert_eq!(db::settings::get_all().await.unwrap()["custom_api_key"], Value::Null);
    assert_eq!(api.setting("custom_api_key").await["value"], "");

    // A bad value is refused as a whole and changes nothing.
    let bad = json!({"temperature": "hot", "voice_name": "af_sky"});
    let refused = api.send(Method::POST, "/api/admin/settings", Some(bad)).await;
    assert_eq!(refused, (422, json!({"detail": "temperature must be float"})));
    assert_eq!(api.setting("voice_name").await["value"], "am_adam");

    let reset = api.send(Method::DELETE, "/api/admin/settings/voice_name", None).await;
    assert_eq!(reset, (200, json!({"status": "success", "key": "voice_name"})));
    let voice = api.setting("voice_name").await;
    assert_eq!((&voice["value"], &voice["source"]), (&json!("af_heart"), &json!("default")));
}

async fn tool_groups(api: &Api) {
    let shell = async || {
        let groups = api.get("/api/admin/mcp-tools").await;
        groups["tools"].as_array().unwrap().iter().find(|group| group["name"] == "shell").unwrap().clone()
    };
    let before = shell().await;
    assert_eq!((&before["category"], &before["enabled"]), (&json!("System"), &json!(true)));
    assert!(before["count"].as_u64().unwrap() > 0);
    for enabled in [false, true] {
        let switched = api.send(Method::PUT, "/api/admin/mcp-tools/shell", Some(json!({"enabled": enabled}))).await;
        assert_eq!(switched, (200, json!({"status": "success", "tool_name": "shell", "enabled": enabled})));
        assert_eq!(shell().await["enabled"], enabled);
    }
    let (status, body) = api.send(Method::PUT, "/api/admin/mcp-tools/shell", Some(json!({}))).await;
    assert_eq!((status, &body["detail"][0]["loc"]), (422, &json!(["body", "enabled"])));
}

async fn conversations(api: &Api) {
    let created = api.post("/api/conversations/", json!({"title": "First"})).await;
    let id = text(&created["id"]);
    assert_eq!(created, json!({"id": id, "title": "First", "status": "created"}));
    let path = format!("/api/conversations/{id}");
    // The body is optional.
    let (status, untitled) = api.send(Method::POST, "/api/conversations", None).await;
    assert_eq!((status, &untitled["title"]), (200, &Value::Null));

    let renamed = api.send(Method::PATCH, &path, Some(json!({"title": "Renamed"}))).await;
    assert_eq!(renamed, (200, json!({"status": "updated", "id": id, "title": "Renamed"})));
    let found = api.get(&path).await;
    assert_eq!((&found["title"], &found["source"], &found["messages"]), (&json!("Renamed"), &json!("web"), &json!([])));
    let listed = api.get("/api/conversations/?limit=1").await;
    assert_eq!((&listed["count"], &listed["limit"], &listed["offset"]), (&json!(1), &json!(1), &json!(0)));
    assert_eq!(listed["conversations"][0]["id"], json!(id));
    let (status, body) = api.send(Method::GET, "/api/conversations?limit=x", None).await;
    assert_eq!((status, &body["detail"][0]["loc"]), (422, &json!(["query", "limit"])));

    // A bot user's conversation is not found through any route.
    let user = db::users::get_or_create("telegram", "42", None).await.unwrap();
    let telegram = db::conversations::create(Some("Private"), Some(&user.id), Some("telegram")).await.unwrap();
    let private = format!("/api/conversations/{telegram}");
    let missing = (404, json!({"detail": "Conversation not found"}));
    assert_eq!(api.send(Method::GET, &private, None).await, missing);
    assert_eq!(api.send(Method::GET, &format!("{private}/messages"), None).await, missing);
    assert_eq!(api.send(Method::PATCH, &private, Some(json!({"title": "Mine"}))).await, missing);
    assert_eq!(api.send(Method::DELETE, &private, None).await, missing);
    let hello = json!({"message": "hello", "conversation_id": telegram});
    assert_eq!(api.send(Method::POST, "/api/chat/", Some(hello.clone())).await, missing);
    assert_eq!(api.send(Method::POST, "/api/chat/stream/", Some(hello)).await, missing);
    assert_eq!(api.get("/api/conversations/").await["count"], 2);

    assert_eq!(api.send(Method::DELETE, &path, None).await, (200, json!({"status": "deleted", "id": id})));
    assert_eq!(api.send(Method::GET, &path, None).await, missing);
}

async fn chat(api: &Api) {
    let reply = api.post("/api/chat/", json!({"message": "hello"})).await;
    assert_eq!(keys(&reply), ["text", "audio", "sample_rate", "conversation_id", "usage"]);
    assert!(!text(&reply["text"]).is_empty());
    assert_eq!(reply["sample_rate"], 24000);
    assert_eq!(keys(&reply["usage"]), ["input_tokens", "output_tokens", "total_tokens"]);
    // Speech needs the voice model, which this machine may not have.
    if let Some(audio) = reply["audio"].as_str() {
        assert!(audio.starts_with("UklGR"), "not a WAV file");
    }

    let id = text(&reply["conversation_id"]);
    let again = api.post("/api/chat", json!({"message": "again", "conversation_id": id})).await;
    assert_eq!(again["conversation_id"], json!(id));
    let stored = api.get(&format!("/api/conversations/{id}/messages")).await;
    assert_eq!((&stored["conversation_id"], &stored["count"]), (&json!(id), &json!(4)));
    assert_eq!(stored["messages"][1]["content"].as_str(), Some(text(&reply["text"]).trim()));
    let last = api.get(&format!("/api/conversations/{id}/messages?last_n=1")).await;
    assert_eq!((&last["count"], &last["messages"][0]), (&json!(1), &stored["messages"][3]));

    let unknown = api.post("/api/chat/", json!({"message": "hello", "conversation_id": "gone"})).await;
    assert_ne!(unknown["conversation_id"], "gone");

    for path in ["/api/chat/", "/api/chat/stream/"] {
        let (status, body) = api.send(Method::POST, path, Some(json!({"conversation_id": "c1"}))).await;
        assert_eq!((status, &body["detail"][0]["loc"]), (422, &json!(["body", "message"])));
        assert_eq!(body["detail"][0]["type"], "missing");
    }
}

async fn chat_stream(api: &Api) {
    let events = stream(api, json!({"message": "hello"})).await;
    let names: Vec<&str> = events.iter().map(|(name, _)| name.as_str()).filter(|name| *name != "audio").collect();
    assert_eq!(names[..2], ["conversation_id", "text"]);
    assert_eq!(names[names.len() - 2..], ["usage", "done"]);
    assert!(names[1..names.len() - 2].iter().all(|name| *name == "text"), "{names:?}");
    let audio = events.iter().filter(|(name, _)| name == "audio").count();
    assert_eq!(events.last().unwrap().1, json!({"audio_count": audio}));

    let id = text(&events[0].1["conversation_id"]);
    let reply: String = events.iter().filter(|(name, _)| name == "text").map(|(_, data)| text(&data["text"])).collect();
    let stored = api.get(&format!("/api/conversations/{id}/messages")).await;
    assert_eq!((&stored["count"], stored["messages"][1]["content"].as_str()), (&json!(2), Some(reply.trim())));

    let again = stream(api, json!({"message": "again", "conversation_id": id})).await;
    assert_eq!(again[0], ("conversation_id".to_string(), json!({"conversation_id": id})));
}

/// Returns the id of a workflow that ran once.
async fn workflows(api: &Api) -> String {
    let definition = json!({"nodes": {"a": {"type": "FunctionExecutionNode", "function_name": "uuid_generate"}},
        "connections": []});
    let created = api.post("/api/workflows/", json!({"name": "Nightly", "definition": definition})).await;
    let id = text(&created["workflow_id"]);
    assert_eq!(
        created,
        json!({"success": true, "workflow": definition, "workflow_id": id, "name": "Nightly", "description": null})
    );
    let path = format!("/api/workflows/{id}");
    assert_eq!(api.get(&path).await, json!({"success": true, "workflow": definition}));

    let change = json!({"name": "Renamed", "description": "d"});
    let (status, renamed) = api.send(Method::PATCH, &path, Some(change)).await;
    assert_eq!((status, &renamed["workflow"], &renamed["name"]), (200, &definition, &json!("Renamed")));
    let listed = api.get("/api/workflows/").await;
    let row = json!({"id": id, "name": "Renamed", "description": "d"});
    assert_eq!(listed, json!({"success": true, "workflows": [row], "total": 1}));

    let invalid =
        json!({"nodes": {"a": {"type": "FunctionExecutionNode", "function_name": "nope"}}, "connections": []});
    let message = "Invalid workflow definition: Node a calls unknown function 'nope'";
    let new = json!({"name": "Bad", "definition": invalid});
    for (method, path) in [(Method::POST, "/api/workflows/"), (Method::PATCH, path.as_str())] {
        let (status, body) = api.send(method, path, Some(new.clone())).await;
        assert_eq!((status, &body["detail"]), (400, &json!(message)));
        assert_eq!(body["details"]["node_id"], "a");
    }

    let ghost = (404, json!({"detail": "Workflow ghost not found"}));
    let rename = json!({"name": "x"});
    assert_eq!(api.send(Method::PATCH, "/api/workflows/ghost", Some(rename)).await, ghost);
    assert_eq!(api.send(Method::DELETE, "/api/workflows/ghost", None).await, ghost);
    assert_eq!(
        api.send(Method::GET, "/api/workflows/ghost", None).await,
        (404, json!({"detail": "Workflow not found"}))
    );
    let run = api.send(Method::POST, "/api/workflows/ghost/execute", Some(json!({}))).await;
    assert_eq!(run, (404, json!({"detail": "Workflow ghost not found."})));

    let run = api.post(&format!("{path}/execute"), json!({"inputs": {"n": 1}})).await;
    assert_eq!(run["success"], true);
    assert!(run["result"].get("a").is_some(), "{run}");
    let history = api.get(&format!("{path}/history")).await;
    assert_eq!((&history["total"], &history["history"][0]["status"]), (&json!(1), &json!("success")));
    let run_id = &history["history"][0]["id"];
    let nodes = api.get(&format!("{path}/executions/{run_id}/nodes")).await;
    assert_eq!((&nodes["total"], &nodes["node_executions"][0]["node_id"]), (&json!(1), &json!("a")));
    let (status, _) = api.send(Method::GET, &format!("{path}/executions/x/nodes"), None).await;
    assert_eq!(status, 422);
    id
}

async fn cron(api: &Api, workflow_id: &str) {
    let add = async |change: Value| {
        let mut body = json!({"target_workflow_id": workflow_id, "schedule_description": "every 5 minutes"});
        body.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        api.send(Method::POST, "/api/cron/", Some(body)).await
    };
    let (status, created) = add(json!({})).await;
    assert_eq!((status, &created["success"], &created["recurrence_seconds"]), (200, &json!(true), &json!(300)));
    let id = &created["schedule_id"];

    let missing = add(json!({"target_workflow_id": ""})).await;
    assert_eq!(missing, (400, json!({"detail": {"error": "target_workflow_id is required"}})));
    let (status, body) = add(json!({"schedule_description": "whenever"})).await;
    assert_eq!(status, 400);
    assert!(text(&body["detail"]["error"]).starts_with("Invalid schedule description: "));
    assert!(text(&body["detail"]["hint"]).starts_with("Try formats like"));
    let (status, body) = add(json!({"timezone": "Mars/Base"})).await;
    assert_eq!((status, keys(&body["detail"])), (400, vec!["error"]));

    let toggle = format!("/api/cron/{id}/toggle");
    let (status, toggled) = api.send(Method::PATCH, &toggle, Some(json!({"enabled": false}))).await;
    assert_eq!((status, &toggled["success"], &toggled["schedule"]["enabled"]), (200, &json!(true), &json!(false)));
    let listed = api.get("/api/cron/").await;
    assert_eq!((&listed["total"], &listed["schedules"][0]["id"]), (&json!(1), id));
    let unknown = api.send(Method::PATCH, "/api/cron/9999/toggle", Some(json!({"enabled": true}))).await;
    assert_eq!(unknown, (404, json!({"detail": "Schedule not found"})));

    let (status, deleted) = api.send(Method::DELETE, &format!("/api/cron/{id}"), None).await;
    assert_eq!((status, &deleted["success"], &deleted["schedule_id"]), (200, &json!(true), id));

    // Deleting a workflow takes its schedules along.
    let doomed = json!({"name": "Doomed", "definition": {"nodes": {"a": {"type": "FunctionExecutionNode",
        "function_name": "uuid_generate"}}, "connections": []}});
    let doomed = text(&api.post("/api/workflows/", doomed).await["workflow_id"]);
    add(json!({"target_workflow_id": doomed})).await;
    let (status, deleted) = api.send(Method::DELETE, &format!("/api/workflows/{doomed}"), None).await;
    assert_eq!((status, &deleted["deleted_schedules"]), (200, &json!(1)));
    assert_eq!(api.get("/api/cron/").await["total"], 0);
}

async fn analytics(api: &Api, workflow_id: &str) {
    let dashboard = api.get("/api/analytics/dashboard").await;
    let metrics = json!({"totalWorkflows": 1, "executionsToday": 1, "successRate": 100.0});
    assert_eq!(dashboard["data"]["metrics"], metrics);
    let workflow = &dashboard["data"]["recentWorkflows"][0];
    assert_eq!(keys(workflow), ["id", "name", "lastExecutedAt", "totalExecutions", "status"]);
    let run = &dashboard["data"]["recentExecutions"][0];
    assert_eq!(keys(run), ["id", "workflowId", "workflowName", "status", "startedAt", "durationMs"]);

    let metrics = api.get("/api/analytics/metrics?time_range=all").await;
    assert_eq!(metrics["metrics"]["totalExecutions"], 1);
    assert_eq!(metrics["metrics"]["timeRange"], "all");
    let (status, body) = api.send(Method::GET, "/api/analytics/metrics?time_range=yesterday", None).await;
    let detail = "Invalid time_range. Must be one of: today, 7days, 30days, 90days, all";
    assert_eq!((status, body), (400, json!({"detail": detail})));

    let top = api.get("/api/analytics/top-workflows?limit=5").await;
    let row = json!({"id": workflow_id, "name": "Renamed", "icon": "account_tree", "status": "active",
        "executions": 1, "successRate": 100.0});
    assert_eq!(top, json!({"success": true, "workflows": [row], "total": 1}));
    let (status, _) = api.send(Method::GET, "/api/analytics/top-workflows?limit=101", None).await;
    assert_eq!(status, 422);

    let page = api.get(&format!("/api/analytics/executions?page_size=10&workflow_id={workflow_id}&status=all")).await;
    assert_eq!(keys(&page["data"]), ["executions", "total", "page", "page_size", "total_pages"]);
    assert_eq!((&page["data"]["total"], &page["data"]["page_size"]), (&json!(1), &json!(10)));
    let names = api.get("/api/analytics/workflows/list").await;
    assert_eq!(names, json!({"success": true, "workflows": [{"id": workflow_id, "name": "Renamed"}]}));

    let feed = api.get("/api/analytics/activity").await;
    let titles: Vec<&Value> = feed["activities"].as_array().unwrap().iter().map(|item| &item["title"]).collect();
    assert_eq!(titles, ["Renamed Executed Successfully", "Renamed Updated"]);
    let detail = api.get(&format!("/api/analytics/activity?execution_id={}", run["id"])).await;
    assert_eq!(
        (&detail["execution"]["workflow_name"], &detail["timeline"][0]["node_id"]),
        (&json!("Renamed"), &json!("a"))
    );
    assert_eq!(detail["execution"]["inputs"], json!({"n": 1}));
    let missing = api.send(Method::GET, "/api/analytics/activity?execution_id=9999", None).await;
    assert_eq!(missing, (404, json!({"detail": "Execution 9999 not found"})));
}

/// Returns the full key left behind for the next server.
async fn api_keys(api: &Api) -> String {
    let created = api.post("/api/admin/api-keys", json!({"label": "ci", "scopes": ["read"]})).await;
    assert_eq!(keys(&created), ["id", "label", "key_prefix", "scopes", "key"]);
    let listed = &api.get("/api/admin/api-keys").await["api_keys"][0];
    assert_eq!(keys(listed), ["id", "label", "key_prefix", "scopes", "created_at", "last_used_at"]);
    assert_eq!((&listed["label"], &listed["scopes"]), (&json!("ci"), &json!(["read"])));
    let id = text(&created["id"]);
    let deleted = api.send(Method::DELETE, &format!("/api/admin/api-keys/{id}"), None).await;
    assert_eq!(deleted, (200, json!({"status": "success", "id": id})));
    assert_eq!(api.get("/api/admin/api-keys").await, json!({"api_keys": []}));
    text(&api.post("/api/admin/api-keys", json!({"label": "me"})).await["key"])
}

async fn stored_settings_survive_a_restart(api: &Api, key: &str) {
    let request = api.request(Method::GET, "/api/admin/settings").header("x-api-key", key);
    let (_, settings) = answer(request.send().await.unwrap()).await;
    let temperature =
        settings["settings"].as_array().unwrap().iter().find(|item| item["key"] == "temperature").unwrap();
    assert_eq!((&temperature["value"], &temperature["source"]), (&json!(0.3), &json!("db")));
}

async fn required_key(api: &Api, key: &str) {
    api.get("/").await;
    api.get("/health").await;
    let preflight = api.request(Method::OPTIONS, "/api/chat").header("origin", "http://localhost:8020");
    assert_eq!(preflight.send().await.unwrap().status(), 200);

    let paths = [
        (Method::POST, "/api/chat/"),
        (Method::POST, "/api/chat/stream/"),
        (Method::GET, "/api/admin/settings"),
        (Method::GET, "/api/conversations/"),
        (Method::GET, "/api/cron/"),
        (Method::GET, "/api/workflows/"),
        (Method::GET, "/api/analytics/dashboard"),
    ];
    for (method, path) in paths {
        let refused = api.request(method, path).json(&json!({"message": "hi"})).send().await.unwrap();
        assert_eq!(refused.headers()["www-authenticate"], "APIKey");
        assert_eq!(answer(refused).await, (401, json!({"detail": "Missing API key"})));
    }
    let with_key = async |key: &str| {
        let request = api.request(Method::GET, "/api/admin/api-keys").header("x-api-key", key);
        answer(request.send().await.unwrap()).await
    };
    for wrong in [&key[..16], "not-a-key", &format!("{key}0")] {
        assert_eq!(with_key(wrong).await, (401, json!({"detail": "Invalid API key"})));
    }
    assert_eq!(with_key(key).await.0, 200);
    // The use is recorded without the request waiting for it.
    for _ in 0..50 {
        if with_key(key).await.1["api_keys"][0]["last_used_at"].is_string() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the use of the key was never recorded");
}

async fn without_a_database(api: &Api) {
    api.get("/health").await;
    assert_ne!(api.setting("temperature").await["source"], "db");
    let groups = api.get("/api/admin/mcp-tools").await;
    assert!(groups["tools"].as_array().unwrap().iter().all(|group| group["enabled"] == true));
    let paths = [
        (Method::GET, "/api/conversations/"),
        (Method::POST, "/api/conversations/"),
        (Method::GET, "/api/workflows/"),
        (Method::GET, "/api/workflows/some-id/history"),
        (Method::GET, "/api/cron/"),
        (Method::GET, "/api/analytics/dashboard"),
        (Method::GET, "/api/admin/api-keys"),
        (Method::DELETE, "/api/admin/settings/voice_name"),
    ];
    for (method, path) in paths {
        let unavailable = (503, json!({"detail": "Database unavailable"}));
        assert_eq!(api.send(method, path, None).await, unavailable, "{path}");
    }

    let hello = json!({"message": "hello", "conversation_id": "some-id"});
    let reply = api.post("/api/chat/", hello.clone()).await;
    assert!(!text(&reply["text"]).is_empty());
    assert_eq!(reply["conversation_id"], Value::Null);
    let events = stream(api, hello).await;
    assert!(events.iter().all(|(name, _)| name != "conversation_id"));
    assert_eq!(events.last().unwrap().0, "done");
}
