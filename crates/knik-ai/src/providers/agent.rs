//! The tool loop every real provider shares: ask the model, run the tools it calls, send the results back, repeat.

use std::sync::Arc;

use anyhow::{Result, bail};
use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use serde_json::{Map, Value, json};
use tracing::warn;
use uuid::Uuid;

use super::{ModelInfo, Provider, ProviderReply, ToolRun, ToolTokens, Turn, known_models, set};
use crate::{ClientSettings, Message, StreamEvent, ToolProvider, Usage, tokens};

/// How often the model is asked in one turn, so a model that keeps calling tools comes to an end.
const MAX_ROUNDS: usize = 100;
const PREVIEW_CHARS: usize = 200;
/// Which tokenizer the estimates use, whatever the model.
const ESTIMATE_MODEL: &str = "gpt-4";

/// One provider's API: its message format and a single model call.
#[async_trait]
pub trait Api: Send + Sync {
    /// The history and the prompt in the API's own format.
    fn encode(&self, messages: &[Message]) -> Vec<Value>;

    /// The results of a round's calls, in the same order, in the API's own format.
    fn encode_results(&self, calls: &[Call], results: &[String]) -> Vec<Value>;

    /// Ask the model once, sending its text to `on_event` as it arrives.
    async fn ask(&self, request: &Request, on_event: &mut (dyn FnMut(StreamEvent) + Send)) -> Result<Round>;

    async fn list_models(&self) -> Result<Vec<ModelInfo>>;
}

pub struct Request {
    pub model: String,
    pub system: Option<String>,
    pub messages: Vec<Value>,
    pub tools: Vec<Value>,
    pub temperature: f64,
    pub max_tokens: Option<i64>,
}

/// One answer of the model.
pub struct Round {
    pub text: String,
    pub calls: Vec<Call>,
    pub usage: Option<Usage>,
    /// The answer as the API wants it back with the tool results.
    pub message: Value,
}

pub struct Call {
    /// `None` when the API gave none.
    pub id: Option<String>,
    pub name: String,
    /// An error to show the model when it wrote arguments that cannot be read.
    pub args: Result<Map<String, Value>, String>,
}

pub fn usage(input_tokens: i64, output_tokens: i64) -> Usage {
    Usage { input_tokens, output_tokens, total_tokens: input_tokens + output_tokens }
}

/// A provider with a real API behind it.
pub struct Agent<A> {
    pub api: A,
    name: &'static str,
    model: String,
    /// What has to be set before it can be used.
    missing: Option<&'static str>,
    temperature: f64,
    max_tokens: Option<i64>,
    system_instruction: String,
    tools: Option<Arc<dyn ToolProvider>>,
}

impl<A: Api> Agent<A> {
    pub fn new(
        name: &'static str,
        api: A,
        missing: Option<&'static str>,
        default_model: &str,
        settings: &ClientSettings,
        tools: Option<Arc<dyn ToolProvider>>,
    ) -> Self {
        let role = if name == "zai_coding" { "AI coding assistant" } else { "AI assistant" };
        if let Some(missing) = missing {
            warn!("{name}: {missing}");
        }
        Agent {
            api,
            name,
            model: set(&settings.model).unwrap_or_else(|| default_model.into()),
            missing,
            temperature: settings.temperature.unwrap_or(0.7),
            max_tokens: settings.max_tokens,
            system_instruction: set(&settings.system_instruction)
                .unwrap_or_else(|| format!("You are a helpful {role} with access to tools.")),
            tools,
        }
    }

    /// With tools the turn runs on the provider's own settings and system instruction; without, there is no system
    /// instruction and the turn may set its own limits.
    fn request(&self, turn: &Turn) -> Request {
        let tools = self.tools.as_ref().map(|tools| tools.definitions()).unwrap_or_default();
        let plain = tools.is_empty();
        Request {
            model: self.model.clone(),
            system: (!plain).then(|| self.system_instruction.clone()),
            messages: self.api.encode(&turn.messages),
            tools,
            temperature: turn.temperature.filter(|_| plain).unwrap_or(self.temperature),
            max_tokens: turn.max_tokens.filter(|_| plain).or(self.max_tokens),
        }
    }

    /// Run a round's calls side by side and return their results in the order of the calls.
    async fn run_tools(
        &self,
        calls: &[Call],
        runs: &mut Vec<ToolRun>,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Vec<String> {
        let ids: Vec<String> =
            calls.iter().map(|call| call.id.clone().unwrap_or_else(|| Uuid::new_v4().to_string())).collect();
        for (call, id) in calls.iter().zip(&ids) {
            on_event(StreamEvent::ToolCallStarted {
                tool_name: call.name.clone(),
                tool_call_id: id.clone(),
                tool_args: call.args.clone().unwrap_or_default(),
            });
        }
        let mut running: FuturesUnordered<_> =
            calls.iter().enumerate().map(|(i, call)| async move { (i, self.run_tool(call).await) }).collect();
        let mut results = vec![String::new(); calls.len()];
        while let Some((i, result)) = running.next().await {
            on_event(StreamEvent::ToolCallFinished {
                tool_name: calls[i].name.clone(),
                tool_call_id: ids[i].clone(),
                result_preview: result.chars().take(PREVIEW_CHARS).collect(),
            });
            results[i] = result;
        }
        runs.extend(calls.iter().zip(&results).map(|(call, result)| {
            let tool_args = call.args.clone().unwrap_or_default();
            ToolRun {
                tool_name: call.name.clone(),
                tokens: ToolTokens {
                    output_tokens: tokens::count(&Value::from(tool_args.clone()).to_string(), ESTIMATE_MODEL),
                    input_tokens: tokens::count(result, ESTIMATE_MODEL),
                },
                tool_args,
                tool_result: result.clone(),
            }
        }));
        results
    }

    async fn run_tool(&self, call: &Call) -> String {
        let result = match (&call.args, &self.tools) {
            (Ok(args), Some(tools)) => tools.execute(&call.name, args.clone()).await,
            (Ok(_), None) => json!({"error": "No tools are available"}),
            (Err(error), _) => json!({"error": error}),
        };
        match result {
            Value::String(text) => text,
            other => other.to_string(),
        }
    }
}

#[async_trait]
impl<A: Api> Provider for Agent<A> {
    fn model(&self) -> &str {
        &self.model
    }

    fn is_configured(&self) -> bool {
        self.missing.is_none()
    }

    async fn models(&self) -> Vec<ModelInfo> {
        let listed = match self.missing {
            Some(_) => Ok(Vec::new()),
            None => self.api.list_models().await,
        };
        known_models(self.name, listed)
    }

    async fn run(&self, turn: Turn, on_event: &mut (dyn FnMut(StreamEvent) + Send)) -> Result<ProviderReply> {
        if let Some(missing) = self.missing {
            bail!(missing);
        }
        let history = &turn.messages[..turn.messages.len().saturating_sub(1)];
        let mut reply = ProviderReply::default();
        if !history.is_empty() {
            reply.context_tokens = tokens::count_messages(history, ESTIMATE_MODEL);
        }
        let mut request = self.request(&turn);
        for rounds_left in (0..MAX_ROUNDS).rev() {
            let round = self.api.ask(&request, on_event).await?;
            reply.text += &round.text;
            if let Some(now) = round.usage {
                let earlier = reply.usage.map_or(0, |usage| usage.output_tokens);
                reply.usage = Some(usage(now.input_tokens, earlier + now.output_tokens));
            }
            if round.calls.is_empty() {
                return Ok(reply);
            }
            if rounds_left == 0 {
                break;
            }
            let results = self.run_tools(&round.calls, &mut reply.tool_runs, on_event).await;
            request.messages.push(round.message);
            request.messages.extend(self.api.encode_results(&round.calls, &results));
        }
        bail!("Stopped after {MAX_ROUNDS} rounds of tool calls without a final answer")
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::providers::testing::FakeTools;

    /// The system instruction, temperature and max tokens of a request.
    type Asked = (Option<String>, f64, Option<i64>);

    /// Calls `echo` with id-less calls until it runs out of `calls`, and records what it was asked.
    #[derive(Default)]
    struct Script {
        calls: usize,
        asked: Mutex<Vec<Asked>>,
    }

    #[async_trait]
    impl Api for Script {
        fn encode(&self, messages: &[Message]) -> Vec<Value> {
            vec![Value::Null; messages.len()]
        }

        fn encode_results(&self, _: &[Call], results: &[String]) -> Vec<Value> {
            results.iter().map(|result| json!(result)).collect()
        }

        async fn ask(&self, request: &Request, _: &mut (dyn FnMut(StreamEvent) + Send)) -> Result<Round> {
            let mut asked = self.asked.lock().unwrap();
            asked.push((request.system.clone(), request.temperature, request.max_tokens));
            let calls = if asked.len() > self.calls {
                vec![]
            } else {
                vec![Call { id: None, name: "echo".into(), args: Ok(Map::new()) }]
            };
            Ok(Round { text: "a".into(), calls, usage: Some(usage(10, 3)), message: Value::Null })
        }

        async fn list_models(&self) -> Result<Vec<ModelInfo>> {
            Ok(vec![])
        }
    }

    fn agent(calls: usize, tools: bool) -> Agent<Script> {
        let settings = ClientSettings {
            temperature: Some(0.2),
            max_tokens: Some(900),
            system_instruction: Some("Be brief.".into()),
            ..Default::default()
        };
        let tools = tools.then(|| Arc::new(FakeTools::default()) as Arc<dyn ToolProvider>);
        Agent::new("custom", Script { calls, ..Default::default() }, None, "m", &settings, tools)
    }

    fn turn() -> Turn {
        Turn { messages: vec![Message::User("hi".into())], max_tokens: Some(20), temperature: Some(0.9) }
    }

    #[tokio::test]
    async fn usage_keeps_the_last_input_and_adds_up_the_output() {
        let reply = agent(2, true).run(turn(), &mut |_| {}).await.unwrap();
        assert_eq!(reply.usage, Some(Usage { input_tokens: 10, output_tokens: 9, total_tokens: 19 }));
        assert_eq!((reply.text.as_str(), reply.tool_runs.len(), reply.context_tokens), ("aaa", 2, 0));
    }

    #[tokio::test]
    async fn a_model_that_never_stops_calling_tools_is_stopped() {
        let agent = agent(usize::MAX, true);
        let error = agent.run(turn(), &mut |_| {}).await.unwrap_err();
        assert_eq!(error.to_string(), "Stopped after 100 rounds of tool calls without a final answer");
        assert_eq!(agent.api.asked.lock().unwrap().len(), MAX_ROUNDS);
    }

    #[tokio::test]
    async fn only_a_turn_without_tools_sets_its_own_limits() {
        for (tools, expected) in
            [(true, (Some("Be brief.".to_string()), 0.2, Some(900))), (false, (None, 0.9, Some(20)))]
        {
            let agent = agent(0, tools);
            agent.run(turn(), &mut |_| {}).await.unwrap();
            assert_eq!(agent.api.asked.lock().unwrap()[0], expected);
        }
    }
}
