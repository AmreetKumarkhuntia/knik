use async_trait::async_trait;
use futures::stream::BoxStream;
use knik_services::telegram::{MessageResult, TelegramClient};

/// How the bot answers. `TelegramClient` does it in production; the tests record what was sent.
#[async_trait]
pub trait MessagingTransport: Send + Sync {
    async fn send_message(&self, chat_id: &str, text: &str, reply_to: Option<&str>) -> MessageResult;
    /// Show the text while it is produced, then send it.
    async fn send_stream(&self, chat_id: &str, text: BoxStream<'static, String>) -> MessageResult;
}

#[async_trait]
impl MessagingTransport for TelegramClient {
    async fn send_message(&self, chat_id: &str, text: &str, reply_to: Option<&str>) -> MessageResult {
        TelegramClient::send_message(self, chat_id, text, reply_to).await
    }

    async fn send_stream(&self, chat_id: &str, text: BoxStream<'static, String>) -> MessageResult {
        TelegramClient::send_stream(self, chat_id, text).await
    }
}

#[cfg(test)]
pub mod fake {
    use std::sync::Mutex;

    use futures::StreamExt;

    use super::*;

    /// Records everything sent, in order, and reports a failure for any text containing `refuse`.
    #[derive(Default)]
    pub struct FakeTransport {
        pub sent: Mutex<Vec<Sent>>,
        pub refuse: Option<&'static str>,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct Sent {
        pub chat_id: String,
        pub text: String,
        pub reply_to: Option<String>,
    }

    impl FakeTransport {
        pub fn texts(&self) -> Vec<String> {
            self.sent.lock().unwrap().iter().map(|sent| sent.text.clone()).collect()
        }

        fn record(&self, chat_id: &str, text: &str, reply_to: Option<&str>) -> MessageResult {
            if self.refuse.is_some_and(|refused| text.contains(refused)) {
                return MessageResult { error: Some("Forbidden".into()), ..Default::default() };
            }
            let reply_to = reply_to.map(String::from);
            self.sent.lock().unwrap().push(Sent { chat_id: chat_id.into(), text: text.into(), reply_to });
            MessageResult { success: true, ..Default::default() }
        }
    }

    #[async_trait]
    impl MessagingTransport for FakeTransport {
        async fn send_message(&self, chat_id: &str, text: &str, reply_to: Option<&str>) -> MessageResult {
            self.record(chat_id, text, reply_to)
        }

        async fn send_stream(&self, chat_id: &str, text: BoxStream<'static, String>) -> MessageResult {
            let text: String = text.collect().await;
            self.record(chat_id, &text, None)
        }
    }
}
