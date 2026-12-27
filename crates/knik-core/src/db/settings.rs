//! The `settings` table: one row per overridden Config key, its value as JSON (so its type survives).

use serde_json::{Map, Value};
use sqlx::{Postgres, QueryBuilder};

use super::pool::{DbResult, pool};

pub async fn get_all() -> DbResult<Map<String, Value>> {
    let rows: Vec<(String, Value)> =
        sqlx::query_as("SELECT key, value FROM settings").fetch_all(&pool().await?).await?;
    Ok(rows.into_iter().collect())
}

/// The stored settings an app starts with: none, with a warning, when they cannot be read, so it runs on its env ones.
pub async fn load_or_warn() -> Map<String, Value> {
    match get_all().await {
        Ok(overrides) => overrides,
        Err(e) if e.is_undefined_table() => {
            tracing::warn!("Settings table missing, run `knik migrate`; continuing with env settings: {e}");
            Map::new()
        }
        Err(e) => {
            tracing::warn!("Could not load stored settings, env settings apply: {e}");
            Map::new()
        }
    }
}

/// Insert or replace every given key in one statement, so a failure writes nothing.
pub async fn set_many(values: &Map<String, Value>) -> DbResult<()> {
    if values.is_empty() {
        return Ok(());
    }
    let mut query = QueryBuilder::<Postgres>::new("INSERT INTO settings (key, value, updated_at) ");
    query.push_values(values, |mut row, (key, value)| {
        row.push_bind(key).push_bind(value).push("CURRENT_TIMESTAMP");
    });
    query.push(" ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = CURRENT_TIMESTAMP");
    query.build().execute(&pool().await?).await?;
    Ok(())
}

pub async fn delete(key: &str) -> DbResult<bool> {
    let done = sqlx::query("DELETE FROM settings WHERE key = $1").bind(key).execute(&pool().await?).await?;
    Ok(done.rows_affected() > 0)
}
