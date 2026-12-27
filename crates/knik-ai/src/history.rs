//! A stored conversation as the context for its next turn.

use knik_core::config::Config;
use knik_core::db::{ConversationMessage, conversations};
use serde_json::Value;

use crate::{Message, ToolCall};

/// The messages from the last compaction summary on, or the last few turns when there is none. Empty when the
/// database is unavailable.
pub async fn load(conversation_id: &str) -> Vec<Message> {
    let turns = usize::try_from(Config::current().history_context_size).unwrap_or(0);
    let messages = async {
        match conversations::compaction_state(conversation_id).await?.0 {
            Some(summary_id) => conversations::messages_from(conversation_id, &summary_id).await,
            None => conversations::recent_messages(conversation_id, turns.saturating_mul(2)).await,
        }
    };
    match messages.await {
        Ok(messages) => rebuild(&messages),
        Err(e) => {
            tracing::warn!("History not loaded for {conversation_id}, database unavailable: {e}");
            Vec::new()
        }
    }
}

/// A reply that used tools becomes the calls, their results and then its text, so the model remembers what it did.
fn rebuild(messages: &[ConversationMessage]) -> Vec<Message> {
    let mut history = Vec::new();
    for (i, message) in messages.iter().enumerate() {
        let text = message.content.clone();
        let is_summary = message.metadata.get("is_compaction_summary").is_some_and(|v| v == true);
        // The summary the context starts with is what the model is told, not something it said.
        if message.role == "user" || (i == 0 && is_summary) {
            history.push(Message::User(text));
            continue;
        }
        if message.role != "assistant" {
            continue;
        }
        let runs = message.metadata.get("tool_calls").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        if runs.is_empty() {
            history.push(Message::Assistant { text, tool_calls: Vec::new() });
            continue;
        }
        let name = |run: &Value| run["tool_name"].as_str().unwrap_or("unknown").to_string();
        let id = |j: usize| format!("hist_tc_{i}_{j}");
        let calls = runs.iter().enumerate().map(|(j, run)| ToolCall {
            id: id(j),
            name: name(run),
            args: run["tool_args"].as_object().cloned().unwrap_or_default(),
        });
        history.push(Message::Assistant { text: String::new(), tool_calls: calls.collect() });
        history.extend(runs.iter().enumerate().map(|(j, run)| Message::ToolResult {
            call_id: id(j),
            tool_name: name(run),
            content: match &run["tool_result"] {
                Value::String(result) => result.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            },
        }));
        if !text.trim().is_empty() {
            history.push(Message::Assistant { text, tool_calls: Vec::new() });
        }
    }
    // The window can open in the middle of a turn, and Gemini refuses a history that starts with a tool call.
    let start = history.iter().position(|message| matches!(message, Message::User(_))).unwrap_or(history.len());
    history.split_off(start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rebuilt(messages: Value) -> Vec<Message> {
        rebuild(&serde_json::from_value::<Vec<ConversationMessage>>(messages).unwrap())
    }

    fn assistant(text: &str, tool_calls: Vec<ToolCall>) -> Message {
        Message::Assistant { text: text.into(), tool_calls }
    }

    #[test]
    fn tool_calls_become_calls_and_results() {
        let history = rebuilt(json!([
            {"role": "user", "content": "list"},
            {"role": "assistant", "content": "Two files.", "metadata": {"tool_calls": [
                {"tool_name": "ls", "tool_args": {"path": "."}, "tool_result": "a b"},
                {"tool_result": {"error": "gone"}},
            ]}},
            {"role": "assistant", "content": " ", "metadata": {"tool_calls": [{"tool_name": "ls"}]}},
        ]));
        let call = |id: &str, name: &str, args: Value| ToolCall {
            id: id.into(),
            name: name.into(),
            args: args.as_object().unwrap().clone(),
        };
        let result = |id: &str, name: &str, content: &str| Message::ToolResult {
            call_id: id.into(),
            tool_name: name.into(),
            content: content.into(),
        };
        assert_eq!(
            history,
            [
                Message::User("list".into()),
                assistant(
                    "",
                    vec![call("hist_tc_1_0", "ls", json!({"path": "."})), call("hist_tc_1_1", "unknown", json!({}))]
                ),
                result("hist_tc_1_0", "ls", "a b"),
                result("hist_tc_1_1", "unknown", r#"{"error":"gone"}"#),
                assistant("Two files.", vec![]),
                assistant("", vec![call("hist_tc_2_0", "ls", json!({}))]),
                result("hist_tc_2_0", "ls", ""),
            ]
        );
    }

    #[test]
    fn a_window_that_opens_mid_turn_starts_at_the_next_user_message() {
        let history = rebuilt(json!([
            {"role": "assistant", "content": "Done.", "metadata": {"tool_calls": [{"tool_name": "ls"}]}},
            {"role": "user", "content": "next"},
        ]));
        assert_eq!(history, [Message::User("next".into())]);
    }

    #[test]
    fn only_a_leading_summary_is_told_to_the_model() {
        let summary = json!({"role": "assistant", "content": "s", "metadata": {"is_compaction_summary": true}});
        assert_eq!(rebuilt(json!([summary, summary])), [Message::User("s".into()), assistant("s", vec![])]);
    }
}
