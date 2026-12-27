//! Applies the `db/migrations/*.sql` files, which are built into the binary so an installed app can create its schema.

use sqlx::AssertSqlSafe;

use super::pool::{DbResult, pool};

macro_rules! migrations {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("../../../../db/migrations/", $name)))),*]
    };
}

/// Every migration, in the order they run. A test checks that no file is missing here.
const MIGRATIONS: &[(&str, &str)] = migrations![
    "001_initial_scheduler_schema.sql",
    "002_add_trigger_workflow_id.sql",
    "003_add_analytics_indexes.sql",
    "004_remove_workflow_id_from_schedules.sql",
    "005_simplify_workflow_scheduling.sql",
    "006_add_recurrence_tracking.sql",
    "007_add_conversations.sql",
    "008_add_conversation_summary.sql",
    "009_add_compaction_columns.sql",
    "010_add_settings.sql",
    "011_settings_api_base_key.sql",
    "012_backfill_schedule_recurrence.sql",
    "013_backfill_conversation_total_tokens.sql",
    "014_add_users_and_conversation_owners.sql",
    "015_settings_key_value.sql",
];

/// Apply every migration not yet recorded in `schema_migrations`; returns the names of those applied now.
///
/// Each file runs in its own transaction together with its `schema_migrations` row, so a failing file leaves no trace
/// and the next run retries it.
pub async fn run() -> DbResult<Vec<&'static str>> {
    let pool = pool().await?;
    // Silences the "already exists, skipping" notices of files that run again over a migrated schema.
    let quiet = "SET LOCAL client_min_messages = warning";
    let mut tx = pool.begin().await?;
    sqlx::query(quiet).execute(&mut *tx).await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS schema_migrations (name TEXT PRIMARY KEY, applied_at TIMESTAMPTZ DEFAULT now())",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let done: Vec<String> = sqlx::query_scalar("SELECT name FROM schema_migrations").fetch_all(&pool).await?;
    let mut applied = Vec::new();
    for (name, sql) in MIGRATIONS.iter().filter(|(name, _)| !done.iter().any(|d| d == name)) {
        tracing::info!("Applying migration {name}");
        let mut tx = pool.begin().await?;
        sqlx::query(quiet).execute(&mut *tx).await?;
        sqlx::raw_sql(AssertSqlSafe(*sql)).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO schema_migrations (name) VALUES ($1)").bind(name).execute(&mut *tx).await?;
        tx.commit().await?;
        applied.push(*name);
    }
    Ok(applied)
}

#[cfg(test)]
mod tests {
    #[test]
    fn lists_every_migration_file_in_order() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../db/migrations");
        let mut files: Vec<String> =
            std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        files.sort();
        let listed: Vec<&str> = super::MIGRATIONS.iter().map(|(name, _)| *name).collect();
        assert_eq!(listed, files);
    }
}
