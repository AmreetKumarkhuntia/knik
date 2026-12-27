//! One module per provider. Each speaks its API over HTTP and runs its own tool calls until the model is done.

mod agent;
mod gemini;
mod http;
mod mock;
mod openai;
#[cfg(test)]
mod testing;

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use knik_core::config::AI_MODELS;
use serde::Serialize;
use serde_json::{Map, Value};
use tracing::{debug, info};

use crate::{ClientSettings, Message, StreamEvent, ToolProvider, Usage, tokens};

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
pub fn build(settings: &ClientSettings, tools: Option<Arc<dyn ToolProvider>>) -> Option<Arc<dyn Provider>> {
    let env = |key: &str| std::env::var(key).ok().filter(|value| !value.is_empty());
    let name = settings.provider.to_lowercase();
    let provider: Arc<dyn Provider> = match name.as_str() {
        "custom" => Arc::new(openai::custom(settings, tools, env)),
        "gemini" => Arc::new(gemini::gemini(settings, tools, env)),
        "mock" => Arc::new(mock::Mock::default()),
        "vertex" => Arc::new(gemini::vertex(settings, tools, env)),
        "zai_coding" => Arc::new(openai::zai_coding(settings, tools, env)),
        "zai" => Arc::new(openai::zai(settings, tools, env)),
        "zhipuai" => Arc::new(openai::zhipuai(settings, tools, env)),
        _ => return None,
    };
    if provider.is_configured() {
        info!("{name} initialized with model {}", provider.model());
    }
    Some(provider)
}

/// A setting's value; an empty one counts as unset.
fn set(value: &Option<String>) -> Option<String> {
    value.clone().filter(|value| !value.is_empty())
}

/// The models the API listed, with their context windows registered, else the built-in ones of the provider.
fn known_models(provider: &str, listed: Result<Vec<ModelInfo>>) -> Vec<ModelInfo> {
    match listed {
        Ok(models) if !models.is_empty() => {
            for model in &models {
                tokens::register_context_window(&model.id, model.context_window);
            }
            return models;
        }
        Ok(_) => {}
        Err(e) => debug!("{provider} model discovery failed: {e}"),
    }
    let prefix = match provider {
        "gemini" | "vertex" => "gemini",
        "zai" | "zai_coding" | "zhipuai" => "glm",
        _ => "",
    };
    AI_MODELS
        .iter()
        .filter(|(id, _)| id.starts_with(prefix))
        .map(|(id, description)| ModelInfo {
            id: id.to_string(),
            name: id.to_string(),
            description: description.to_string(),
            context_window: Some(tokens::context_window(id)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_provider_builds_whatever_the_case() {
        for name in PROVIDERS {
            let settings = ClientSettings { provider: name.to_uppercase(), ..Default::default() };
            assert!(build(&settings, None).is_some(), "{name}");
        }
        assert!(build(&ClientSettings { provider: "nope".into(), ..Default::default() }, None).is_none());
    }

    #[test]
    fn built_in_models_stand_in_for_a_failed_or_empty_list() {
        let glm = known_models("zai", Err(anyhow::anyhow!("offline")));
        assert!(glm.iter().all(|m| m.id.starts_with("glm")));
        assert_eq!(glm[0].id, "glm-5");
        assert_eq!(glm[0].context_window, Some(128_000));
        assert_eq!(known_models("custom", Ok(vec![])).len(), AI_MODELS.len());
    }
}
