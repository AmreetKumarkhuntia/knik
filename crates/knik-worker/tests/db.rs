//! The worker against a real Postgres. Skipped unless KNIK_TEST_DATABASE_URL is set.

use std::time::Duration;

use knik_core::config::Config;
use knik_core::db;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "needs knik-workflows and knik-tools, which are other branches"]
async fn it_runs_on_the_stored_settings_until_cancelled_and_leaves_the_pool_open() {
    let Ok(url) = std::env::var("KNIK_TEST_DATABASE_URL") else {
        eprintln!("skipped: KNIK_TEST_DATABASE_URL is not set");
        return;
    };
    db::connect_to(&url).await.unwrap();
    db::migrations::run().await.unwrap();
    let stored = serde_json::Map::from_iter([("username".to_string(), "worker-test".into())]);
    db::settings::set_many(&stored).await.unwrap();

    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(knik_worker::run(shutdown.clone()));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!worker.is_finished());
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(10), worker).await.unwrap().unwrap().unwrap();

    assert_eq!(Config::current().username.as_deref(), Some("worker-test"));
    // A closed pool would be reopened from the KNIK_DB_* settings, which name another server.
    assert!(db::settings::delete("username").await.unwrap());
    db::close().await;
}
