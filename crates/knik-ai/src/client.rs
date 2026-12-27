use std::sync::{Arc, RwLock};

use anyhow::{Result, anyhow, ensure};
use async_stream::try_stream;
use futures::stream::BoxStream;
use serde_json::{Map, Value};
use tokio::sync::mpsc;

use crate::model::Model;
use crate::providers::{self, PROVIDERS, Provider};
use crate::{ClientSettings, Message, ModelInfo, StreamEvent, ToolProvider, Usage, conversation};

/// One chat turn.
#[derive(Clone, Debug, Default)]
pub struct ChatRequest {
    pub prompt: String,
    /// Sent as context. When `None` and the chat is saved, the conversation's stored history is loaded instead.
    pub history: Option<Vec<Message>>,
    /// 1024 when `None`. Only used by a client without tools: one with tools always runs on its own settings.
    pub max_tokens: Option<i64>,
    /// 0.7 when `None`. Only used by a client without tools, like `max_tokens`.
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

pub struct AiClient {
    tools: Option<Arc<dyn ToolProvider>>,
    current: RwLock<Current>,
}

/// `settings.provider` is the name of `provider`.
struct Current {
    settings: ClientSettings,
    provider: Arc<dyn Provider>,
}

impl AiClient {
    /// A client for the settings' provider, or the mock one, with a warning, when it is unknown or not configured.
    pub async fn new(mut settings: ClientSettings, tools: Option<Arc<dyn ToolProvider>>) -> AiClient {
        let name = std::mem::take(&mut settings.provider);
        settings.provider = name.to_lowercase();
        let configured = providers::build(&settings, tools.clone()).filter(|provider| provider.is_configured());
        let provider = configured.unwrap_or_else(|| {
            tracing::warn!("{name} not configured. Using mock provider.");
            settings.provider = "mock".to_string();
            providers::build(&settings, tools.clone()).expect("the mock provider needs nothing")
        });
        // Loads the context windows, which decide when a conversation is compacted.
        provider.models().await;
        AiClient { tools, current: RwLock::new(Current { settings, provider }) }
    }

    #[cfg(test)]
    pub(crate) fn with_provider(provider: Arc<dyn Provider>, tools: Option<Arc<dyn ToolProvider>>) -> AiClient {
        let settings = ClientSettings { provider: "fake".to_string(), ..Default::default() };
        AiClient { tools, current: RwLock::new(Current { settings, provider }) }
    }

    pub fn tools(&self) -> Option<&Arc<dyn ToolProvider>> {
        self.tools.as_ref()
    }

    pub fn provider_name(&self) -> String {
        self.current.read().unwrap().settings.provider.clone()
    }

    pub fn model_name(&self) -> String {
        self.provider().model().to_string()
    }

    /// Swap the model, keeping the tools and every other setting. A chat in progress finishes on the old one.
    pub async fn set_model(&self, model: &str) -> Result<()> {
        self.switch(|settings| settings.model = Some(model.to_string()))?;
        tracing::info!("Model swapped to {model} (provider: {})", self.provider_name());
        Ok(())
    }

    /// Swap the provider like `set_model`; without a `model`, the one in the settings is kept.
    pub async fn set_provider(&self, provider: &str, model: Option<&str>) -> Result<()> {
        self.switch(|settings| {
            settings.provider = provider.to_lowercase();
            if let Some(model) = model {
                settings.model = Some(model.to_string());
            }
        })?;
        // As in `new`: the new provider's models have context windows of their own.
        self.provider().models().await;
        tracing::info!("Provider swapped to {provider}");
        Ok(())
    }

    /// The current provider's models: from its API, else the built-in list.
    pub async fn list_models(&self) -> Vec<ModelInfo> {
        self.provider().models().await
    }

    /// The model's answer at once: what it said after its last tool call. A provider failure is an error, never a
    /// reply.
    pub async fn chat(&self, request: ChatRequest) -> Result<ChatReply> {
        // On its own task, so a caller that goes away (a closed web request) does not lose the reply.
        tokio::spawn(conversation::run(self.model(), request, None)).await?
    }

    /// The reply as it is produced, ending with `StreamEvent::Done`. An `Err` item is a failure outside the provider,
    /// and ends the stream. A stream dropped once it has started still finishes and saves its reply.
    pub fn stream(self: Arc<Self>, request: ChatRequest) -> BoxStream<'static, Result<StreamEvent>> {
        Box::pin(try_stream! {
            let (sender, mut events) = mpsc::unbounded_channel();
            let reply = tokio::spawn(conversation::run(self.model(), request, Some(sender)));
            while let Some(event) = events.recv().await {
                yield event;
            }
            let ChatReply { text, usage, conversation_id } = reply.await??;
            yield StreamEvent::Done { conversation_id, usage, full_response: text };
        })
    }

    fn provider(&self) -> Arc<dyn Provider> {
        self.current.read().unwrap().provider.clone()
    }

    fn model(&self) -> Model {
        let has_tools = self.tools.as_ref().is_some_and(|tools| !tools.definitions().is_empty());
        Model { provider: self.provider(), has_tools }
    }

    fn switch(&self, change: impl FnOnce(&mut ClientSettings)) -> Result<()> {
        let mut current = self.current.write().unwrap();
        let mut settings = current.settings.clone();
        change(&mut settings);
        let provider = providers::build(&settings, self.tools.clone())
            .ok_or_else(|| anyhow!("Unknown provider: {}. Available: {}", settings.provider, PROVIDERS.join(", ")))?;
        ensure!(provider.is_configured(), "{}", missing_setting(&settings.provider));
        *current = Current { settings, provider };
        Ok(())
    }
}

/// What to set for a provider that is not configured, for the user who switches to it.
fn missing_setting(provider: &str) -> String {
    let variable = match provider {
        "vertex" => return "No project_id. Set GOOGLE_CLOUD_PROJECT env var.".to_string(),
        "custom" => return "No API base URL found. Set KNIK_CUSTOM_API_BASE environment variable.".to_string(),
        "gemini" => "GEMINI_API_KEY",
        "zai" => "ZAI_API_KEY",
        "zai_coding" => "ZAI_CODING_API_KEY or ZAI_API_KEY",
        "zhipuai" => "ZHIPUAI_API_KEY",
        other => return format!("{other} is not configured."),
    };
    format!("No API key found. Set {variable} environment variable.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_unknown_provider_is_the_mock_one_at_first_and_an_error_later() {
        let client = AiClient::new(ClientSettings { provider: "Nope".into(), ..Default::default() }, None).await;
        assert_eq!(client.provider_name(), "mock");

        let error = client.set_provider("Other", None).await.unwrap_err().to_string();
        assert_eq!(error, "Unknown provider: other. Available: custom, gemini, mock, vertex, zai_coding, zai, zhipuai");
        assert_eq!(client.provider_name(), "mock");
        client.set_provider("MOCK", Some("m")).await.unwrap();
        assert_eq!(client.provider_name(), "mock");
    }
}
