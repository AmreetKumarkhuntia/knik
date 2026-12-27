use anyhow::Result;
use futures::stream::BoxStream;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MessageResult {
    pub success: bool,
    pub message_id: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct IncomingMessage {
    pub chat_id: String,
    pub text: String,
    pub message_id: Option<String>,
    pub sender_id: Option<String>,
    pub sender_name: Option<String>,
}

/// An entry in the bot's Telegram command menu.
#[derive(Clone, Debug, PartialEq)]
pub struct BotCommand {
    pub name: String,
    pub description: String,
}

pub struct TelegramClient {}

#[allow(unused_variables)]
impl TelegramClient {
    /// `None` uses the KNIK_TELEGRAM_BOT_TOKEN setting.
    pub fn new(token: Option<String>) -> Self {
        todo!()
    }

    /// Start long polling; each message is sent to `messages`. Fails when there is no token or Telegram refuses it.
    pub async fn start(&self, messages: UnboundedSender<IncomingMessage>) -> Result<()> {
        todo!()
    }

    pub async fn stop(&self) {
        todo!()
    }

    /// Send text, in several messages when it is too long for one.
    pub async fn send_message(&self, chat_id: &str, text: &str, reply_to: Option<&str>) -> MessageResult {
        todo!()
    }

    /// Show the text while it is produced, then send it.
    pub async fn send_stream(&self, chat_id: &str, text: BoxStream<'static, String>) -> MessageResult {
        todo!()
    }

    pub async fn register_commands(&self, commands: &[BotCommand]) {
        todo!()
    }
}
