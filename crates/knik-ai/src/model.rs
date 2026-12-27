use std::sync::Arc;

use anyhow::Result;

use crate::providers::{Provider, ProviderReply, Turn};
use crate::{Message, StreamEvent};

const DEFAULT_MAX_TOKENS: i64 = 1024;
const DEFAULT_TEMPERATURE: f64 = 0.7;

/// The provider one chat runs on, held to its end while /model or /provider may swap the client's.
#[derive(Clone)]
pub struct Model {
    pub provider: Arc<dyn Provider>,
    pub has_tools: bool,
}

impl Model {
    pub async fn run(
        &self,
        messages: Vec<Message>,
        max_tokens: Option<i64>,
        temperature: Option<f64>,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<ProviderReply> {
        let mut turn = Turn { messages, ..Turn::default() };
        // With tools the client's settings apply: a title's 20 tokens would cut a tool call short.
        if !self.has_tools {
            turn.max_tokens = Some(max_tokens.unwrap_or(DEFAULT_MAX_TOKENS));
            turn.temperature = Some(temperature.unwrap_or(DEFAULT_TEMPERATURE));
        }
        self.provider.run(turn, on_event).await
    }

    /// The answer to a single prompt: what the model said after its last tool call.
    pub async fn ask(&self, prompt: String, max_tokens: Option<i64>, temperature: f64) -> Result<String> {
        let mut answer = String::new();
        let mut on_event = |event| match event {
            StreamEvent::TextDelta(text) => answer.push_str(&text),
            _ => answer.clear(),
        };
        self.run(vec![Message::User(prompt)], max_tokens, Some(temperature), &mut on_event).await?;
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Fake;

    #[tokio::test]
    async fn the_limits_of_a_call_count_only_without_tools() {
        let fake = Fake::saying("hi");
        let mut model = Model { provider: fake.clone(), has_tools: false };
        model.run(vec![Message::User("hi".into())], None, None, &mut |_| {}).await.unwrap();
        model.ask("title?".into(), Some(20), 0.3).await.unwrap();
        model.has_tools = true;
        model.ask("title?".into(), Some(20), 0.3).await.unwrap();

        let limits: Vec<_> = fake.turns.lock().unwrap().iter().map(|t| (t.max_tokens, t.temperature)).collect();
        assert_eq!(limits, [(Some(1024), Some(0.7)), (Some(20), Some(0.3)), (None, None)]);
    }
}
