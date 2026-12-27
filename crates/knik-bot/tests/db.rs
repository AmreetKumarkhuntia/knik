//! Bot user ids against a real Postgres. Skipped unless KNIK_TEST_DATABASE_URL is set.

use knik_bot::identity::UserIdentities;
use knik_core::db;

#[tokio::test]
async fn a_sender_gets_a_stand_in_id_without_postgres_and_a_lasting_one_with_it() {
    let Ok(url) = std::env::var("KNIK_TEST_DATABASE_URL") else {
        eprintln!("skipped: KNIK_TEST_DATABASE_URL is not set");
        return;
    };
    // SAFETY: the only test of this binary, and nothing else runs yet. Nothing listens on port 1.
    unsafe {
        std::env::set_var("KNIK_DB_HOST", "127.0.0.1");
        std::env::set_var("KNIK_DB_PORT", "1");
        std::env::set_var("KNIK_DB_CONNECT_TIMEOUT", "1");
    }
    let identities = UserIdentities::default();
    let stand_in = identities.resolve("42", Some("Ada")).await;
    assert_eq!(identities.resolve("42", Some("Ada")).await, stand_in);

    db::connect_to(&url).await.unwrap();
    db::migrations::run().await.unwrap();
    let stored = identities.resolve("42", Some("Ada")).await;
    assert_ne!(stored.user_id, stand_in.user_id);
    let after_restart = UserIdentities::default().resolve("42", None).await;
    assert_eq!(after_restart.user_id, stored.user_id);
    db::close().await;
}
