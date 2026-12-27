//! Users of the apps that tell their users apart, one row per (source, external id).

use super::models::User;
use super::pool::{DbResult, pool};

/// The user with this id in `source`, created the first time it is seen; either way last seen now.
///
/// A display name replaces the stored one, since people rename themselves; `None` keeps it.
pub async fn get_or_create(source: &str, external_id: &str, display_name: Option<&str>) -> DbResult<User> {
    let user = sqlx::query_as(
        "INSERT INTO users (id, source, external_id, display_name)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (source, external_id) DO UPDATE
         SET last_seen_at = CURRENT_TIMESTAMP,
             display_name = COALESCE(EXCLUDED.display_name, users.display_name)
         RETURNING *",
    )
    .bind(new_user_id())
    .bind(source)
    .bind(external_id)
    .bind(display_name)
    .fetch_one(&pool().await?)
    .await?;
    Ok(user)
}

/// `usr_` and 12 hex digits. Also what a bot gives a sender it cannot look up.
pub fn new_user_id() -> String {
    format!("usr_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}
