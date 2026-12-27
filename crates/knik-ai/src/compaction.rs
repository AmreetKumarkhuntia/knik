//! Compaction of a conversation that nears its model's context limit: the model summarises it, and the summary
//! becomes the first message of the context from then on. The older messages stay in the database.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};

use knik_core::config::Config;
use knik_core::db::{ConversationMessage, DbResult, conversations};
use serde_json::{Value, json};

use crate::model::Model;
use crate::{Message, tokens};

const SYSTEM_PROMPT: &str = r#"You are summarizing a conversation for context compaction.
Produce a structured summary using EXACTLY these markdown sections:

## Goal
- Single-sentence description of what the user is trying to accomplish.

## Constraints & Preferences
- Any user-stated constraints, preferences, or style requirements. Write "(none)" if none.

## Progress
### Done
- Bullet points of completed tasks and key findings.

### In Progress
- What is currently being worked on.

### Blocked
- Any blockers or unresolved issues. Write "(none)" if none.

## Key Decisions
- Important technical decisions made and why.

## Tool Activity
- Brief recap of major tool calls (file edits, searches, shell commands) and their outcomes.

## Next Steps
- What should happen next to continue the work.

Rules:
- Be detailed but concise. Preserve specific file paths, function names, error messages.
- Include verbatim any user requests to prevent goal drift.
- Summarize tool outputs briefly — focus on outcomes, not raw content.
- If the conversation was in a non-English language, write the summary in that language."#;

const USER_PROMPT: &str = "Summarize the conversation above using the structured format specified. \
Preserve all important details needed to continue this work seamlessly.";

const MESSAGE_MAX_CHARS: usize = 2000;
const TOOL_RESULT_MAX_CHARS: usize = 500;

/// One lock per conversation being compacted; it goes with the last compaction that holds it.
static LOCKS: Mutex<BTreeMap<String, Weak<tokio::sync::Mutex<()>>>> = Mutex::new(BTreeMap::new());

fn lock_for(conversation_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut locks = LOCKS.lock().unwrap();
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(conversation_id).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::default();
    locks.insert(conversation_id.to_string(), Arc::downgrade(&lock));
    lock
}

/// Whether a context of this size has reached the configured share of the model's window.
pub fn is_due(context_tokens: i64, model: &str) -> bool {
    let config = Config::current();
    let threshold = tokens::context_window(model) as f64 * config.compaction_threshold;
    config.compaction_enabled && context_tokens >= threshold as i64
}

/// Summarise the conversation and move its context to the summary. A failure is logged and counted, and after
/// `compaction_circuit_breaker` failures in a row the conversation is not tried again.
pub async fn compact(model: &Model, conversation_id: &str) {
    let lock = lock_for(conversation_id);
    if lock.try_lock().is_err() {
        tracing::info!("Compaction already in progress for {conversation_id}, waiting...");
    }
    let _one_at_a_time = lock.lock().await;
    if let Err(e) = summarize_and_save(model, conversation_id).await {
        tracing::warn!("Compaction skipped for {conversation_id}, database unavailable: {e}");
    }
}

async fn summarize_and_save(model: &Model, conversation_id: &str) -> DbResult<()> {
    let config = Config::current();
    let (_, failures) = conversations::compaction_state(conversation_id).await?;
    if i64::from(failures) >= config.compaction_circuit_breaker {
        tracing::warn!(
            "Circuit breaker triggered for {conversation_id}: {failures} consecutive failures. Skipping compaction."
        );
        return Ok(());
    }
    let messages = conversations::messages(conversation_id).await?;
    if messages.is_empty() {
        return Ok(());
    }
    let Some(summary) = summarize(model, &messages, config.compaction_prompt_buffer).await else {
        let failures = conversations::increment_compacted_count(conversation_id).await?;
        tracing::error!("Compaction failed for {conversation_id} (consecutive failures: {failures})");
        return Ok(());
    };

    let summary_id = uuid::Uuid::new_v4().to_string();
    let metadata = [("message_id".to_string(), json!(summary_id)), ("is_compaction_summary".to_string(), json!(true))];
    conversations::append_message(conversation_id, "assistant", &summary, metadata.into_iter().collect(), 0).await?;
    conversations::set_compaction_state(conversation_id, &summary_id, 0).await?;
    tracing::info!(
        "Compaction complete for {conversation_id}: summarised {} messages into {} chars \
         (summary_message_id={summary_id})",
        messages.len(),
        summary.chars().count()
    );
    Ok(())
}

async fn summarize(model: &Model, messages: &[ConversationMessage], buffer: i64) -> Option<String> {
    let name = model.provider.model();
    let prompt = build_prompt(messages, name, tokens::context_window(name) - buffer)?;
    match model.ask(prompt, None, 0.3).await {
        Ok(summary) => Some(summary.trim().to_string()).filter(|summary| !summary.is_empty()),
        Err(e) => {
            tracing::error!("Compaction LLM call failed: {e:#}");
            None
        }
    }
}

/// The prompt with as many of the newest messages as fit in `max_tokens`, at least one.
fn build_prompt(messages: &[ConversationMessage], model: &str, max_tokens: i64) -> Option<String> {
    let instructions = [Message::User(SYSTEM_PROMPT.to_string()), Message::User(USER_PROMPT.to_string())];
    let mut available = max_tokens - tokens::count_messages(&instructions, model);
    if available <= 0 {
        tracing::warn!("Context window too small for compaction prompt.");
        return None;
    }
    let mut included: Vec<String> = Vec::new();
    for message in messages.iter().rev() {
        let text = format_message(message);
        // One more for the line break after it.
        available -= tokens::count(&text, model) + 1;
        if available < 0 && !included.is_empty() {
            break;
        }
        included.push(text);
    }
    included.reverse();
    Some(format!("{SYSTEM_PROMPT}\n\nConversation to summarize:\n{}\n\n{USER_PROMPT}", included.join("\n")))
}

fn format_message(message: &ConversationMessage) -> String {
    let mut role = message.role.clone();
    if let Some(initial) = role.get_mut(..1) {
        initial.make_ascii_uppercase();
    }
    let mut text = format!("{role}: {}", truncate(&message.content, MESSAGE_MAX_CHARS));
    for run in message.metadata.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
        let name = run["tool_name"].as_str().unwrap_or("unknown");
        let args: Vec<String> =
            run["tool_args"].as_object().into_iter().flatten().map(|(k, v)| format!("{k}={}", plain(v))).collect();
        let result = plain(&run["tool_result"]);
        let result = truncate(&result, TOOL_RESULT_MAX_CHARS);
        text += &format!("\n  [Tool: {name}({}) -> {result}]", args.join(", "));
    }
    text
}

/// A string without its quotes; anything else as JSON.
fn plain(value: &Value) -> Cow<'_, str> {
    match value {
        Value::String(text) => text.into(),
        Value::Null => "".into(),
        other => other.to_string().into(),
    }
}

fn truncate(text: &str, max_chars: usize) -> Cow<'_, str> {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}... [truncated]", &text[..end]).into(),
        None => text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(messages: Value) -> Vec<ConversationMessage> {
        serde_json::from_value(messages).unwrap()
    }

    #[test]
    fn long_texts_are_cut_and_tool_calls_listed() {
        let message = &messages(json!([{"role": "assistant", "content": "é".repeat(2001), "metadata": {"tool_calls": [
            {"tool_name": "ls", "tool_args": {"path": ".", "all": true}, "tool_result": "é".repeat(501)},
        ]}}]))[0];
        let expected = format!(
            "Assistant: {}... [truncated]\n  [Tool: ls(path=., all=true) -> {}... [truncated]]",
            "é".repeat(2000),
            "é".repeat(500)
        );
        assert_eq!(format_message(message), expected);
    }

    #[test]
    fn the_oldest_messages_are_left_out_of_a_prompt_that_is_too_long() {
        let line = "many words that take some tokens ".repeat(20);
        let stored: Vec<Value> = (0..50).map(|i| json!({"role": "user", "content": format!("m{i} {line}")})).collect();
        let stored = messages(json!(stored));

        let all = build_prompt(&stored, "gpt-4", 1_000_000).unwrap();
        assert!(all.starts_with(SYSTEM_PROMPT) && all.ends_with(USER_PROMPT));
        assert!(all.contains("User: m0 ") && all.contains("User: m49 "));

        let instructions =
            tokens::count_messages(&[Message::User(SYSTEM_PROMPT.into()), Message::User(USER_PROMPT.into())], "gpt-4");
        let cut = build_prompt(&stored, "gpt-4", instructions + 1000).unwrap();
        assert!(!cut.contains("User: m0 ") && cut.contains("User: m49 "));
        // The newest message is sent even when it alone is too long.
        let one = build_prompt(&stored, "gpt-4", instructions + 1).unwrap();
        assert!(!one.contains("User: m48 ") && one.contains("User: m49 "));
        assert_eq!(build_prompt(&stored, "gpt-4", instructions), None);
    }

    #[test]
    fn a_conversation_has_one_lock_that_does_not_outlive_its_use() {
        let lock = lock_for("lock-test");
        assert!(Arc::ptr_eq(&lock, &lock_for("lock-test")));
        drop(lock);
        drop(lock_for("other"));
        assert!(!LOCKS.lock().unwrap().contains_key("lock-test"));
    }
}
