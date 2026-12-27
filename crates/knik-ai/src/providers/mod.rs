//! One module per provider. Each speaks its API over HTTP and runs its own tool calls until the model is done.

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{ClientSettings, Message, StreamEvent, ToolProvider, Usage};

/// The provider names, in the order the apps list them.
pub const PROVIDERS: &[&str] = &["custom", "gemini", "mock", "vertex", "zai_coding", "zai", "zhipuai"];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub context_window: Option<i64>,
}

/// What a provider is asked: the history and then the prompt, as the last `Message::User`.
#[derive(Clone, Debug, Default)]
pub struct Turn {
    pub messages: Vec<Message>,
    pub max_tokens: Option<i64>,
    pub temperature: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct ProviderReply {
    /// Everything the model said, across its tool calls.
    pub text: String,
    /// `None` when the API reported none.
    pub usage: Option<Usage>,
    pub tool_runs: Vec<ToolRun>,
    /// The estimated size of the history the turn was sent with.
    pub context_tokens: i64,
}

/// A tool call the model made and its result, in the form saved as `tool_calls` in the reply's metadata.
#[derive(Clone, Debug, Serialize)]
pub struct ToolRun {
    pub tool_name: String,
    pub tool_args: Map<String, Value>,
    pub tool_result: String,
    pub tokens: ToolTokens,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct ToolTokens {
    /// What the model wrote to call the tool.
    pub output_tokens: i64,
    /// What the tool's result adds to the context.
    pub input_tokens: i64,
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn model(&self) -> &str;

    /// Whether it has the credentials it needs.
    fn is_configured(&self) -> bool;

    /// The models of its API, else its built-in list.
    async fn models(&self) -> Vec<ModelInfo>;

    /// Answer the turn, running the tools the model calls. `on_event` gets the text and tool calls as they happen:
    /// only `TextDelta`, `ToolCallStarted` and `ToolCallFinished`.
    async fn run(&self, turn: Turn, on_event: &mut (dyn FnMut(StreamEvent) + Send)) -> Result<ProviderReply>;
}

/// The provider the settings name, or `None` when there is no such provider.
#[allow(unused_variables)]
pub fn build(settings: &ClientSettings, tools: Option<Arc<dyn ToolProvider>>) -> Option<Arc<dyn Provider>> {
    todo!()
}
