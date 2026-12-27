//! Conversations and their JSONB message history, and which callers may see which conversations.

use serde_json::{Map, Value, json};
use sqlx::types::Json;
use sqlx::{Postgres, QueryBuilder};

use super::models::{Conversation, ConversationMessage, ConversationTokenUsage, now_text};
use super::pool::{DbResult, pool};

/// The conversations a caller may list and open: those any of the fields admits. The default admits nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConversationScope {
    /// Admits this user's own conversations.
    pub user_id: Option<String>,
    /// Admits those started from these apps.
    pub sources: Vec<String>,
    /// Admits the rows from before conversations recorded an owner, which have neither owner nor source.
    pub legacy: bool,
}

impl ConversationScope {
    /// A bot user's: only the conversations they started.
    pub fn owned_by(user_id: &str) -> Self {
        ConversationScope { user_id: Some(user_id.to_string()), ..Default::default() }
    }

    /// The web app's and the console's: what the web started plus the legacy rows, never a bot user's.
    pub fn local() -> Self {
        ConversationScope { sources: vec!["web".to_string()], legacy: true, ..Default::default() }
    }

    fn push_condition(&self, query: &mut QueryBuilder<Postgres>) {
        // FALSE first, so the default scope admits nothing and every other condition can start with OR.
        query.push("(FALSE");
        if let Some(user_id) = &self.user_id {
            query.push(" OR user_id = ").push_bind(user_id.clone());
        }
        if !self.sources.is_empty() {
            query.push(" OR source = ANY(").push_bind(self.sources.clone()).push(")");
        }
        if self.legacy {
            query.push(" OR (source IS NULL AND user_id IS NULL)");
        }
        query.push(")");
    }
}

/// `user_id` is the owner (a users row) and `source` the app it is started from: web, telegram or console.
pub async fn create(title: Option<&str>, user_id: Option<&str>, source: Option<&str>) -> DbResult<String> {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO conversations (id, title, messages, user_id, source) VALUES ($1, $2, '[]'::jsonb, $3, $4)",
    )
    .bind(&id)
    .bind(title)
    .bind(user_id)
    .bind(source)
    .execute(&pool().await?)
    .await?;
    tracing::info!("Created conversation: {id}");
    Ok(id)
}

/// `None` as well when the conversation is outside `scope`.
pub async fn get(id: &str, scope: &ConversationScope) -> DbResult<Option<Conversation>> {
    let mut query = QueryBuilder::new(
        "SELECT id, title, COALESCE(messages, '[]'::jsonb) AS messages, created_at, updated_at, summary_message_id,
             COALESCE(compacted_count, 0) AS compacted_count, COALESCE(total_tokens, 0) AS total_tokens,
             messages -> -1 ->> 'content' AS preview, COALESCE(jsonb_array_length(messages), 0) AS message_count,
             user_id, source
         FROM conversations WHERE id = ",
    );
    query.push_bind(id).push(" AND ");
    scope.push_condition(&mut query);
    Ok(query.build_query_as().fetch_optional(&pool().await?).await?)
}

/// Whether `scope` admits the conversation, `None` when there is none; reads no messages.
pub async fn in_scope(id: &str, scope: &ConversationScope) -> DbResult<Option<bool>> {
    let mut query = QueryBuilder::new("SELECT ");
    scope.push_condition(&mut query);
    // The condition is NULL rather than FALSE when a column it compares is NULL.
    query.push(" IS TRUE FROM conversations WHERE id = ").push_bind(id);
    Ok(query.build_query_scalar().fetch_optional(&pool().await?).await?)
}

/// The conversations in `scope`, most recently updated first, without message bodies (only a preview and the count).
pub async fn list(scope: &ConversationScope, limit: i64, offset: i64) -> DbResult<Vec<Conversation>> {
    let mut query = QueryBuilder::new(
        "SELECT id, title, '[]'::jsonb AS messages, created_at, updated_at, NULL AS summary_message_id,
             0 AS compacted_count, 0 AS total_tokens, LEFT(messages -> -1 ->> 'content', 200) AS preview,
             COALESCE(jsonb_array_length(messages), 0) AS message_count, user_id, source
         FROM conversations WHERE ",
    );
    scope.push_condition(&mut query);
    query.push(" ORDER BY updated_at DESC LIMIT ").push_bind(limit).push(" OFFSET ").push_bind(offset);
    Ok(query.build_query_as().fetch_all(&pool().await?).await?)
}

pub async fn delete(id: &str) -> DbResult<bool> {
    let done = sqlx::query("DELETE FROM conversations WHERE id = $1").bind(id).execute(&pool().await?).await?;
    tracing::info!("Deleted conversation: {id}");
    Ok(done.rows_affected() > 0)
}

pub async fn update_title(id: &str, title: &str) -> DbResult<bool> {
    let done = sqlx::query("UPDATE conversations SET title = $1, updated_at = CURRENT_TIMESTAMP WHERE id = $2")
        .bind(title)
        .bind(id)
        .execute(&pool().await?)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// The number of messages whose role is `role`; 0 for a missing conversation.
pub async fn count_messages(id: &str, role: &str) -> DbResult<i64> {
    let count = sqlx::query_scalar(
        "SELECT count(*) FROM conversations, jsonb_array_elements(messages) AS message
         WHERE id = $1 AND message ->> 'role' = $2",
    )
    .bind(id)
    .bind(role)
    .fetch_one(&pool().await?)
    .await?;
    Ok(count)
}

/// `tokens` is added to the conversation's total_tokens in the same statement, so a turn and its cost are saved
/// together and concurrent turns cannot lose each other's count.
pub async fn append_message(
    id: &str,
    role: &str,
    content: &str,
    metadata: Map<String, Value>,
    tokens: i64,
) -> DbResult<()> {
    let message = json!([{"role": role, "content": content, "timestamp": now_text(), "metadata": metadata}]);
    sqlx::query(
        "UPDATE conversations
         SET messages = COALESCE(messages, '[]'::jsonb) || $1,
             total_tokens = COALESCE(total_tokens, 0) + $2::int,
             updated_at = CURRENT_TIMESTAMP
         WHERE id = $3",
    )
    .bind(without_nul(message))
    .bind(tokens)
    .bind(id)
    .execute(&pool().await?)
    .await?;
    Ok(())
}

/// Postgres cannot store NUL characters in JSONB; a tool result may contain them.
pub(super) fn without_nul(value: Value) -> Value {
    match value {
        Value::String(text) if text.contains('\0') => text.replace('\0', "").into(),
        Value::Array(items) => items.into_iter().map(without_nul).collect(),
        Value::Object(map) => map.into_iter().map(|(k, v)| (k.replace('\0', ""), without_nul(v))).collect(),
        other => other,
    }
}

/// Every message; none for a missing conversation.
pub async fn messages(id: &str) -> DbResult<Vec<ConversationMessage>> {
    let row: Option<Option<Json<Vec<ConversationMessage>>>> =
        sqlx::query_scalar("SELECT messages FROM conversations WHERE id = $1")
            .bind(id)
            .fetch_optional(&pool().await?)
            .await?;
    Ok(row.flatten().map(|messages| messages.0).unwrap_or_default())
}

pub async fn recent_messages(id: &str, last_n: usize) -> DbResult<Vec<ConversationMessage>> {
    let mut messages = messages(id).await?;
    Ok(messages.split_off(messages.len().saturating_sub(last_n)))
}

/// Messages from the one whose metadata.message_id matches (inclusive); all messages if none matches.
pub async fn messages_from(id: &str, message_id: &str) -> DbResult<Vec<ConversationMessage>> {
    let mut messages = messages(id).await?;
    let start = messages.iter().position(|m| m.metadata.get("message_id").is_some_and(|v| v == message_id));
    Ok(messages.split_off(start.unwrap_or(0)))
}

/// All zeros for a missing conversation.
pub async fn token_usage(id: &str) -> DbResult<ConversationTokenUsage> {
    type Row = (Option<Json<Vec<ConversationMessage>>>, Option<i32>, Option<String>);
    let row: Option<Row> =
        sqlx::query_as("SELECT messages, total_tokens, summary_message_id FROM conversations WHERE id = $1")
            .bind(id)
            .fetch_optional(&pool().await?)
            .await?;
    let Some((messages, db_total, summary_message_id)) = row else {
        return Ok(ConversationTokenUsage::default());
    };
    let mut usage = sum_usage(&messages.map(|m| m.0).unwrap_or_default());
    usage.db_total = db_total.unwrap_or(0).into();
    usage.had_summarization = summary_message_id.is_some();
    Ok(usage)
}

fn sum_usage(messages: &[ConversationMessage]) -> ConversationTokenUsage {
    let mut totals = ConversationTokenUsage::default();
    for message in messages.iter().filter(|m| m.role == "assistant") {
        let Some(Value::Object(usage)) = message.metadata.get("usage").filter(|u| *u != &json!({})) else {
            totals.partial_data = true;
            continue;
        };
        let tokens = |key: &str| usage.get(key).and_then(Value::as_i64).unwrap_or(0);
        totals.total_input += tokens("input_tokens") + tokens("tool_input_tokens");
        totals.total_output += tokens("output_tokens") + tokens("tool_output_tokens");
        totals.total += tokens("total_tokens");
        totals.has_estimates |= usage.get("estimated").is_some_and(|e| e == true);
        totals.total_context_tokens += tokens("context_tokens");
        totals.last_input_tokens = tokens("input_tokens");
    }
    totals
}

/// (summary_message_id, compacted_count); (None, 0) when never compacted or the conversation is missing.
pub async fn compaction_state(id: &str) -> DbResult<(Option<String>, i32)> {
    let row =
        sqlx::query_as("SELECT summary_message_id, COALESCE(compacted_count, 0) FROM conversations WHERE id = $1")
            .bind(id)
            .fetch_optional(&pool().await?)
            .await?;
    Ok(row.unwrap_or((None, 0)))
}

pub async fn set_compaction_state(id: &str, summary_message_id: &str, compacted_count: i32) -> DbResult<()> {
    sqlx::query(
        "UPDATE conversations
         SET summary_message_id = $1, compacted_count = $2, updated_at = CURRENT_TIMESTAMP WHERE id = $3",
    )
    .bind(summary_message_id)
    .bind(compacted_count)
    .bind(id)
    .execute(&pool().await?)
    .await?;
    tracing::info!("Compaction state updated for {id} (summary_msg={summary_message_id}, count={compacted_count})");
    Ok(())
}

/// Bump the consecutive-compaction-failure counter (the circuit breaker); returns the new value.
pub async fn increment_compacted_count(id: &str) -> DbResult<i32> {
    let count: Option<i32> = sqlx::query_scalar(
        "UPDATE conversations SET compacted_count = COALESCE(compacted_count, 0) + 1
         WHERE id = $1 RETURNING compacted_count",
    )
    .bind(id)
    .fetch_optional(&pool().await?)
    .await?;
    Ok(count.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_sums_assistant_messages_and_flags_gaps() {
        let messages: Vec<ConversationMessage> = serde_json::from_value(json!([
            {"role": "user", "content": "hi"},
            {"role": "assistant", "metadata": {"usage": {"input_tokens": 5, "output_tokens": 2, "total_tokens": 7,
                "tool_input_tokens": 1, "context_tokens": 6, "estimated": true}}},
            {"role": "assistant", "content": "old"},
        ]))
        .unwrap();
        let usage = sum_usage(&messages);
        assert_eq!((usage.total_input, usage.total_output, usage.total), (6, 2, 7));
        assert_eq!((usage.total_context_tokens, usage.last_input_tokens), (6, 5));
        assert!(usage.has_estimates && usage.partial_data);
    }

    #[test]
    fn nul_characters_are_dropped() {
        assert_eq!(without_nul(json!({"a\0": ["x\0y", 1]})), json!({"a": ["xy", 1]}));
    }
}
