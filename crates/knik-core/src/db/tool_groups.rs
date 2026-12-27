//! Enable/disable overrides for the built-in tool groups; a group without one is enabled.

use std::collections::HashMap;

use super::pool::{DbResult, pool};

/// {group: enabled} for the tool groups that have an explicit override.
pub async fn get_overrides() -> DbResult<HashMap<String, bool>> {
    let rows: Vec<(String, bool)> =
        sqlx::query_as("SELECT tool_name, enabled FROM mcp_tools_state").fetch_all(&pool().await?).await?;
    Ok(rows.into_iter().collect())
}

pub async fn set_enabled(group: &str, enabled: bool) -> DbResult<()> {
    sqlx::query(
        "INSERT INTO mcp_tools_state (tool_name, enabled, updated_at)
         VALUES ($1, $2, CURRENT_TIMESTAMP)
         ON CONFLICT (tool_name) DO UPDATE SET enabled = EXCLUDED.enabled, updated_at = CURRENT_TIMESTAMP",
    )
    .bind(group)
    .bind(enabled)
    .execute(&pool().await?)
    .await?;
    Ok(())
}
