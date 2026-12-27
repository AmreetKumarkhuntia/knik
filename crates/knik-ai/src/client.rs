use std::sync::Arc;

use anyhow::Result;
use futures::stream::BoxStream;
use serde_json::{Map, Value};

use crate::{ClientSettings, Message, ModelInfo, StreamEvent, ToolProvider, Usage};

/// One chat turn.
#[derive(Clone, Debug, Default)]
pub struct ChatRequest {
    pub prompt: String,
    /// Sent as context. When `None` and the chat is saved, the conversation's stored history is loaded instead.
    pub history: Option<Vec<Message>>,
    pub max_tokens: Option<i64>,
    pub temperature: Option<f64>,
    /// Keep the turn in a stored conversation. `None` answers without touching the database.
    pub save: Option<SaveTo>,
}

#[derive(Clone, Debug, Default)]
pub struct SaveTo {
    /// The conversation to continue; `None`, or an id no conversation has, starts a new one.
    pub conversation_id: Option<String>,
    /// The owner (a users row) recorded on a conversation this chat creates.
    pub user_id: Option<String>,
    /// The app recorded on a conversation this chat creates: web, telegram or console.
    pub source: Option<String>,
    /// `{"provider", "model"}`, written into the messages' metadata for auditing.
    pub meta: Map<String, Value>,
}

#[derive(Clone, Debug, Default)]
pub struct ChatReply {
    pub text: String,
    pub usage: Option<Usage>,
    /// `None` when the chat was not saved.
    pub conversation_id: Option<String>,
}

pub struct AiClient {}

#[allow(unused_variables)]
impl AiClient {
    /// A client for the settings' provider, or the mock one, with a warning, when it is unknown or not configured.
    pub async fn new(settings: ClientSettings, tools: Option<Arc<dyn ToolProvider>>) -> AiClient {
        todo!()
    }

    pub fn tools(&self) -> Option<&Arc<dyn ToolProvider>> {
        todo!()
    }

    pub fn provider_name(&self) -> String {
        todo!()
    }

    pub fn model_name(&self) -> String {
        todo!()
    }

    /// Swap the model, keeping the tools and every other setting. A chat in progress finishes on the old one.
    pub async fn set_model(&self, model: &str) -> Result<()> {
        todo!()
    }

    pub async fn set_provider(&self, provider: &str, model: Option<&str>) -> Result<()> {
        todo!()
    }

    /// The current provider's models: from its API, else the built-in list.
    pub async fn list_models(&self) -> Vec<ModelInfo> {
        todo!()
    }

    /// The whole reply at once. A provider failure is an error, never a reply.
    pub async fn chat(&self, request: ChatRequest) -> Result<ChatReply> {
        todo!()
    }

    /// The reply as it is produced, ending with `StreamEvent::Done`. An `Err` item is a failure outside the provider,
    /// such as one while saving, and ends the stream.
    pub fn stream(self: Arc<Self>, request: ChatRequest) -> BoxStream<'static, Result<StreamEvent>> {
        todo!()
    }
}
