//! A scripted provider for the tests.

use std::sync::{Arc, Mutex};

use anyhow::Result;
use async_trait::async_trait;
use serde_json::json;

use crate::providers::{ModelInfo, Provider, ProviderReply, ToolRun, ToolTokens, Turn};
use crate::{Message, StreamEvent};

type Answer = dyn Fn(&str) -> Result<ProviderReply> + Send + Sync;

/// Answers each prompt with what `answer` returns for it, and keeps the turns it was sent.
pub struct Fake {
    pub answer: Box<Answer>,
    pub turns: Mutex<Vec<Turn>>,
}

impl Fake {
    pub fn new(answer: impl Fn(&str) -> Result<ProviderReply> + Send + Sync + 'static) -> Arc<Fake> {
        Arc::new(Fake { answer: Box::new(answer), turns: Mutex::default() })
    }

    pub fn saying(text: &'static str) -> Arc<Fake> {
        Fake::new(move |_| Ok(ProviderReply { text: text.into(), ..Default::default() }))
    }
}

#[async_trait]
impl Provider for Fake {
    fn model(&self) -> &str {
        "fake-model"
    }

    fn is_configured(&self) -> bool {
        true
    }

    async fn models(&self) -> Vec<ModelInfo> {
        Vec::new()
    }

    /// The tool runs come first, after a word about them, then the text.
    async fn run(&self, turn: Turn, on_event: &mut (dyn FnMut(StreamEvent) + Send)) -> Result<ProviderReply> {
        let Some(Message::User(prompt)) = turn.messages.last().cloned() else {
            anyhow::bail!("no prompt");
        };
        self.turns.lock().unwrap().push(turn);
        let reply = (self.answer)(&prompt)?;
        for run in &reply.tool_runs {
            let (tool_name, tool_call_id) = (run.tool_name.clone(), "call_1".to_string());
            on_event(StreamEvent::TextDelta("Looking. ".into()));
            on_event(StreamEvent::ToolCallStarted {
                tool_name: tool_name.clone(),
                tool_call_id: tool_call_id.clone(),
                tool_args: run.tool_args.clone(),
            });
            let result_preview = run.tool_result.clone();
            on_event(StreamEvent::ToolCallFinished { tool_name, tool_call_id, result_preview });
        }
        on_event(StreamEvent::TextDelta(reply.text.clone()));
        Ok(reply)
    }
}

pub fn tool_run() -> ToolRun {
    ToolRun {
        tool_name: "ls".into(),
        tool_args: json!({"path": "."}).as_object().cloned().unwrap(),
        tool_result: "a b".into(),
        tokens: ToolTokens { output_tokens: 3, input_tokens: 5 },
    }
}
