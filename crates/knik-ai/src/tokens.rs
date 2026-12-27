//! Token estimates and context window sizes.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, PoisonError};

use knik_core::config::AI_MODELS_CONTEXT_WINDOWS;

use crate::Message;

const DEFAULT_CONTEXT_WINDOW: i64 = 8192;

/// The context windows the providers' APIs reported.
static REPORTED: Mutex<BTreeMap<String, i64>> = Mutex::new(BTreeMap::new());

/// The tokens in a text, counted with OpenAI's tokenizer for the model, or cl100k for a model it does not know.
pub fn count(text: &str, model: &str) -> i64 {
    let encoder = tiktoken_rs::bpe_for_model(model).unwrap_or_else(|_| tiktoken_rs::cl100k_base_singleton());
    // The tokenizer gives up on extreme texts, such as a million spaces in a row.
    encoder.count(text, &HashSet::new()).unwrap_or_else(|_| text.chars().count() / 4) as i64
}

/// The estimated size of a list of messages, with what the chat format adds around them.
pub fn count_messages(messages: &[Message], model: &str) -> i64 {
    let count = |text: &str| count(text, model);
    let total: i64 = messages
        .iter()
        .map(|message| match message {
            Message::User(text) => count("user") + count(text),
            Message::Assistant { text, tool_calls } => {
                let calls = match tool_calls.as_slice() {
                    [] => 0,
                    calls => count(&serde_json::to_string(calls).unwrap_or_default()),
                };
                count("assistant") + count(text) + calls
            }
            Message::ToolResult { tool_name, content, .. } => {
                let name = if tool_name.is_empty() { 0 } else { count(tool_name) + 1 };
                count("tool") + count(content) + name
            }
        })
        .map(|tokens| tokens + 4)
        .sum();
    total + 3
}

/// The model's context window in tokens: from the provider's API when known, else the built-in table, else 8192.
pub fn context_window(model: &str) -> i64 {
    let reported = REPORTED.lock().unwrap_or_else(PoisonError::into_inner).get(model).copied();
    let built_in = || AI_MODELS_CONTEXT_WINDOWS.iter().find(|(id, _)| *id == model).map(|(_, window)| *window);
    reported.or_else(built_in).unwrap_or(DEFAULT_CONTEXT_WINDOW)
}

/// Remember a context window a provider's API reported.
pub(crate) fn register_context_window(model: &str, window: Option<i64>) {
    if let Some(window) = window.filter(|window| *window > 0) {
        REPORTED.lock().unwrap_or_else(PoisonError::into_inner).insert(model.to_string(), window);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Map;

    use super::*;
    use crate::ToolCall;

    #[test]
    fn counts_known_and_unknown_models_and_special_tokens_as_text() {
        assert_eq!(count("hello world", "gpt-4o"), 2);
        assert_eq!(count("hello world", "glm-5"), 2);
        assert_eq!(count("", "gpt-4"), 0);
        assert!(count("<|endoftext|>", "gpt-4") > 1);
    }

    #[test]
    fn a_text_the_tokenizer_gives_up_on_is_still_counted() {
        assert!(count(&format!("{}x", " ".repeat(3_000_000)), "gpt-4") > 0);
    }

    #[test]
    fn messages_cost_their_text_role_and_overhead() {
        assert_eq!(count_messages(&[], "gpt-4"), 3);
        assert_eq!(count_messages(&[Message::User("hello world".into())], "gpt-4"), 3 + 4 + 1 + 2);
        let calls = vec![ToolCall { id: "1".into(), name: "echo".into(), args: Map::new() }];
        let call_tokens = count(&serde_json::to_string(&calls).unwrap(), "gpt-4");
        let messages = [
            Message::Assistant { text: String::new(), tool_calls: calls },
            Message::ToolResult { call_id: "1".into(), tool_name: "echo".into(), content: "hello world".into() },
        ];
        let echo = count("echo", "gpt-4");
        assert_eq!(count_messages(&messages, "gpt-4"), 3 + (4 + 1 + call_tokens) + (4 + 1 + 2 + echo + 1));
    }

    #[test]
    fn a_reported_context_window_wins_over_the_table() {
        assert_eq!(context_window("glm-4"), 128_000);
        assert_eq!(context_window("never-heard-of-it"), 8192);
        register_context_window("test-model", Some(32_000));
        register_context_window("test-model", Some(0));
        register_context_window("test-model", None);
        assert_eq!(context_window("test-model"), 32_000);
    }
}
