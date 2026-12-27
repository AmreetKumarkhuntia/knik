//! The bot's slash commands: the shared ones plus its own /new, /revoke and /help.

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use knik_ai::AiClient;
use knik_ai::commands::{self, CommandContext, SHARED_COMMANDS};
use knik_core::db::ConversationScope;
use knik_services::telegram::{BotCommand, IncomingMessage};
use tracing::info;

use crate::clients::UserClients;
use crate::identity::UserIdentities;

/// Listed after the shared commands. /new is a shared one, which the bot handles itself.
const OWN_COMMANDS: &[(&str, &str)] = &[("revoke", "Revoke all tool approvals"), ("help", "Show available commands")];

const WELCOME_MESSAGE: &str = "New session started.

Available commands:
  /new - Start fresh conversation
  /resume <id> - Resume a conversation
  /sessions - List recent conversations
  /model [name] - Show or switch model
  /provider [name] - Show or switch provider
  /status - Current configuration
  /revoke - Revoke all tool approvals
  /help - Show this message";

const HELP_MESSAGE: &str = "Available commands:

  /new - Start a fresh conversation
  /resume [id|#number] - Resume a previous conversation
  /sessions - List recent conversations
  /model [name] - Show current or switch AI model
  /provider [name] - Show current or switch AI provider
  /status - Show current configuration
  /revoke - Revoke all tool approvals
  /help - Show this message
";

const REVOKED_MESSAGE: &str = "All tool approvals revoked. Each tool will ask for permission again.";

pub struct BotCommands {
    pub clients: Arc<UserClients>,
    pub identities: Arc<UserIdentities>,
}

/// The entries of Telegram's command menu.
pub fn menu() -> Vec<BotCommand> {
    let entries = SHARED_COMMANDS.iter().chain(OWN_COMMANDS);
    entries
        .map(|(name, description)| BotCommand { name: name.to_string(), description: description.to_string() })
        .collect()
}

/// The name and arguments when the message is one of the bot's commands. A command acts on its sender's session, so
/// a message without a sender is none.
pub fn recognize(incoming: &IncomingMessage) -> Option<(String, String)> {
    if incoming.sender_id.is_none() || !incoming.text.starts_with('/') {
        return None;
    }
    let (name, args) = commands::parse(&incoming.text)?;
    let name = canonical(&name);
    let known = SHARED_COMMANDS.iter().chain(OWN_COMMANDS).any(|(command, _)| *command == name);
    known.then(|| (name.to_string(), args))
}

/// In group chats Telegram appends the bot's username (/status@knik_bot), and it sends /start on first contact.
fn canonical(name: &str) -> &str {
    match name.split('@').next().unwrap_or_default() {
        "start" => "new",
        name => name,
    }
}

impl BotCommands {
    /// The reply to a recognized command.
    pub async fn run(&self, name: &str, args: &str, user_id: &str) -> Option<String> {
        match name {
            "new" => {
                self.identities.set_conversation_id(user_id, None);
                // A fresh conversation starts with fresh tools: an open browser is closed and "yes all" approvals go.
                if let Some(tools) = self.clients.tools(user_id) {
                    tools.cleanup().await;
                }
                Some(WELCOME_MESSAGE.into())
            }
            "revoke" => {
                if let Some(tools) = self.clients.tools(user_id) {
                    tools.revoke_approvals();
                    info!("Revoked tool approvals for user {user_id}");
                }
                Some(REVOKED_MESSAGE.into())
            }
            "help" => Some(HELP_MESSAGE.into()),
            _ => commands::run(self, name, args, user_id).await.map(|result| result.message),
        }
    }
}

#[async_trait]
impl CommandContext for BotCommands {
    async fn client(&self, user_id: &str) -> Result<Arc<AiClient>> {
        Ok(self.clients.get_or_create(user_id).await)
    }

    fn conversation_id(&self, user_id: &str) -> Option<String> {
        self.identities.conversation_id(user_id)
    }

    fn set_conversation_id(&self, user_id: &str, conversation_id: &str) {
        self.identities.set_conversation_id(user_id, Some(conversation_id));
    }

    fn clear_conversation_id(&self, user_id: &str) {
        self.identities.set_conversation_id(user_id, None);
    }

    /// A bot user lists and resumes only the conversations they started.
    fn conversation_scope(&self, user_id: &str) -> ConversationScope {
        ConversationScope::owned_by(user_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_names_lose_the_bot_name_and_start_means_new() {
        assert_eq!(canonical("status@knik_bot"), "status");
        assert_eq!(canonical("start@knik_bot"), "new");
        assert_eq!(canonical("@knik_bot"), "");
    }

    #[test]
    fn plain_text_and_messages_without_a_sender_are_no_commands() {
        let message = |text: &str, sender_id: Option<&str>| IncomingMessage {
            text: text.into(),
            sender_id: sender_id.map(String::from),
            ..Default::default()
        };
        assert_eq!(recognize(&message("hello /new", Some("42"))), None);
        assert_eq!(recognize(&message("/status", None)), None);
    }
}
