//! Canned replies, for tests and for when no real provider is configured.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use tracing::debug;

use super::{ModelInfo, Provider, ProviderReply, Turn};
use crate::{Message, StreamEvent, Usage};

const MODEL: &str = "mock-model";
const REPLIES: [&str; 3] = [
    "Mock AI response. Configure Vertex AI for real responses.",
    "I'm a mock assistant. Set GOOGLE_CLOUD_PROJECT to use real AI.",
    "Mock response. Install and configure Vertex AI for actual answers.",
];

#[derive(Default)]
pub struct Mock {
    next: AtomicUsize,
}

#[async_trait]
impl Provider for Mock {
    fn model(&self) -> &str {
        MODEL
    }

    fn is_configured(&self) -> bool {
        true
    }

    async fn models(&self) -> Vec<ModelInfo> {
        vec![ModelInfo {
            id: MODEL.into(),
            name: "Mock Model".into(),
            description: String::new(),
            context_window: Some(8192),
        }]
    }

    async fn run(&self, turn: Turn, on_event: &mut (dyn FnMut(StreamEvent) + Send)) -> Result<ProviderReply> {
        let reply = REPLIES[self.next.fetch_add(1, Ordering::Relaxed) % REPLIES.len()];
        if let Some(Message::User(prompt)) = turn.messages.last() {
            debug!("[MOCK] Chat: {prompt:.60}...");
        }
        for word in reply.split_inclusive(' ') {
            tokio::time::sleep(Duration::from_millis(50)).await;
            on_event(StreamEvent::TextDelta(word.into()));
        }
        Ok(ProviderReply {
            text: reply.into(),
            usage: Some(Usage { input_tokens: 10, output_tokens: 15, total_tokens: 25 }),
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn streams_each_reply_in_turn_and_starts_over() {
        let mock = Mock { next: AtomicUsize::new(2) };
        for expected in [REPLIES[2], REPLIES[0]] {
            let mut streamed = String::new();
            let mut on_event = |event| {
                if let StreamEvent::TextDelta(text) = event {
                    streamed += &text;
                }
            };
            let reply = mock.run(Turn::default(), &mut on_event).await.unwrap();
            assert_eq!((reply.text.as_str(), streamed.as_str()), (expected, expected));
        }
    }
}
