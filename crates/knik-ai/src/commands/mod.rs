//! The slash commands the bot and the console share. They act on the sender's own AI client and conversations.

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use knik_core::db::ConversationScope;

use crate::AiClient;

/// (name, description) of every shared command, in menu order.
pub const SHARED_COMMANDS: &[(&str, &str)] = &[];

#[derive(Clone, Debug, PartialEq)]
pub struct CommandResult {
    pub success: bool,
    pub message: String,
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
#[allow(unused_variables)]
pub fn parse(text: &str) -> Option<(String, String)> {
    todo!()
}

/// Run a shared command; `None` when `name` is not one. A failing command is a failed result.
#[allow(unused_variables)]
pub async fn run(context: &dyn CommandContext, name: &str, args: &str, user_id: &str) -> Option<CommandResult> {
    todo!()
}
