//! The slash commands the bot and the console share. They act on the sender's own AI client and conversations.

mod client;
mod sessions;

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use knik_core::db::ConversationScope;

use crate::AiClient;

/// (name, description) of every shared command, in menu order.
pub const SHARED_COMMANDS: &[(&str, &str)] = &[
    ("new", "Start a fresh conversation"),
    ("resume", "Resume a previous conversation"),
    ("sessions", "List recent conversations"),
    ("model", "Show or switch AI model"),
    ("provider", "Show or switch AI provider"),
    ("status", "Show current configuration"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct CommandResult {
    pub success: bool,
    pub message: String,
}

impl CommandResult {
    fn ok(message: impl Into<String>) -> Self {
        CommandResult { success: true, message: message.into() }
    }

    fn failed(message: impl Into<String>) -> Self {
        CommandResult { success: false, message: message.into() }
    }
}

/// What a command needs to know about the user who sent it.
#[async_trait]
pub trait CommandContext: Send + Sync {
    /// The user's client, built on first use.
    async fn client(&self, user_id: &str) -> Result<Arc<AiClient>>;
    fn conversation_id(&self, user_id: &str) -> Option<String>;
    fn set_conversation_id(&self, user_id: &str, conversation_id: &str);
    fn clear_conversation_id(&self, user_id: &str);
    /// The conversations the user may list and resume; any other is reported as not found.
    fn conversation_scope(&self, user_id: &str) -> ConversationScope;
}

/// The lower-case command name and its arguments, or `None` when the text is not a slash command.
pub fn parse(text: &str) -> Option<(String, String)> {
    let command = text.trim().strip_prefix('/')?.trim_start();
    let (name, args) = command.split_once(char::is_whitespace).unwrap_or((command, ""));
    (!name.is_empty()).then(|| (name.to_lowercase(), args.trim().to_string()))
}

/// Run a shared command; `None` when `name` is not one. A failing command is a failed result.
pub async fn run(context: &dyn CommandContext, name: &str, args: &str, user_id: &str) -> Option<CommandResult> {
    if !SHARED_COMMANDS.iter().any(|(command, _)| *command == name) {
        return None;
    }
    tracing::info!("Dispatching command: /{name} (args: {})", args.chars().take(50).collect::<String>());
    let result = match name {
        "new" => {
            context.clear_conversation_id(user_id);
            Ok(CommandResult::ok("New session started. Send a message to begin."))
        }
        "resume" => Ok(sessions::resume(context, args, user_id).await),
        "sessions" => Ok(sessions::list(context, args, user_id).await),
        "model" => client::model(context, args, user_id).await,
        "provider" => client::provider(context, args, user_id).await,
        "status" => client::status(context, user_id).await,
        _ => return None,
    };
    Some(result.unwrap_or_else(|e| {
        tracing::error!("Command handler error for /{name}: {e:#}");
        CommandResult::failed(format!("Error executing command: {e:#}"))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Fake;

    /// A user whose client is a fake one, or cannot be built.
    struct User(Option<Arc<AiClient>>);

    #[async_trait]
    impl CommandContext for User {
        async fn client(&self, _: &str) -> Result<Arc<AiClient>> {
            self.0.clone().ok_or_else(|| anyhow::anyhow!("no client for you"))
        }
        fn conversation_id(&self, _: &str) -> Option<String> {
            None
        }
        fn set_conversation_id(&self, _: &str, _: &str) {}
        fn clear_conversation_id(&self, _: &str) {}
        fn conversation_scope(&self, _: &str) -> ConversationScope {
            ConversationScope::default()
        }
    }

    #[test]
    fn parse_splits_the_name_from_its_arguments() {
        let parsed = |name: &str, args: &str| Some((name.to_string(), args.to_string()));
        assert_eq!(parse("/Model  gemini-2.5-pro "), parsed("model", "gemini-2.5-pro"));
        assert_eq!(parse("  /status"), parsed("status", ""));
        assert_eq!(parse("/resume\n#1  extra"), parsed("resume", "#1  extra"));
        for text in ["hello", "/", "/   ", ""] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[tokio::test]
    async fn every_shared_command_runs_and_no_other() {
        let user = User(None);
        assert_eq!(run(&user, "nope", "", "u").await, None);
        assert_eq!(run(&user, "new", "", "u").await.unwrap().message, "New session started. Send a message to begin.");
        for name in ["model", "provider", "status"] {
            let result = run(&user, name, "", "u").await.unwrap();
            assert_eq!(result, CommandResult::failed("Error executing command: no client for you"), "{name}");
        }
    }

    #[tokio::test]
    async fn an_unknown_provider_is_refused_and_the_known_ones_are_listed() {
        let user = User(Some(Arc::new(AiClient::with_provider(Fake::saying("hi"), None))));
        let result = run(&user, "provider", "Nope", "u").await.unwrap();
        let names = "custom, gemini, mock, vertex, zai_coding, zai, zhipuai";
        assert_eq!(result, CommandResult::failed(format!("Unknown provider: Nope. Available: {names}")));
        let list = run(&user, "provider", "", "u").await.unwrap().message;
        assert!(list.starts_with("Current provider: fake\n\nAvailable providers:\n    custom\n    gemini\n"), "{list}");
        assert!(list.ends_with("    zhipuai\n\nUsage: /provider <name>"), "{list}");
    }
}
