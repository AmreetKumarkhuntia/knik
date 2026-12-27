//! The OpenAI chat completions API, as the custom provider's server, Z.AI and ZhipuAI speak it.

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use reqwest::RequestBuilder;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::agent::{Agent, Api, Call, Request, Round, usage};
use super::{ModelInfo, http, set};
use crate::{ClientSettings, Message, StreamEvent, ToolProvider, Usage, tokens};

pub struct OpenAi {
    api_base: String,
    /// Empty when the server wants none.
    api_key: String,
    dialect: Dialect,
}

#[derive(Clone, Copy, PartialEq)]
enum Dialect {
    /// Any server that follows OpenAI's own API.
    OpenAi,
    Zai,
    ZhipuAi,
}

type Tools = Option<Arc<dyn ToolProvider>>;

pub fn custom(settings: &ClientSettings, tools: Tools, env: impl Fn(&str) -> Option<String>) -> Agent<OpenAi> {
    let api = OpenAi {
        api_base: set(&settings.api_base).or_else(|| env("KNIK_CUSTOM_API_BASE")).unwrap_or_default(),
        // Not from the environment: the settings clear the key when the API base changes, so it never goes to a new host.
        api_key: set(&settings.api_key).unwrap_or_default(),
        dialect: Dialect::OpenAi,
    };
    let missing = api.api_base.is_empty().then_some(
        "No API base URL found. Set KNIK_CUSTOM_API_BASE environment variable or pass api_base when creating the \
         provider.",
    );
    let model = env("KNIK_AI_MODEL").unwrap_or_else(|| "gpt-3.5-turbo".into());
    Agent::new("custom", api, missing, &model, settings, tools)
}

pub fn zai(settings: &ClientSettings, tools: Tools, env: impl Fn(&str) -> Option<String>) -> Agent<OpenAi> {
    let api = OpenAi {
        api_base: env("ZAI_API_BASE").unwrap_or_else(|| "https://api.z.ai/api/paas/v4".into()),
        api_key: env("ZAI_API_KEY").unwrap_or_default(),
        dialect: Dialect::Zai,
    };
    let missing = api.api_key.is_empty().then_some("No API key found. Set ZAI_API_KEY environment variable.");
    Agent::new("zai", api, missing, "glm-5", settings, tools)
}

pub fn zai_coding(settings: &ClientSettings, tools: Tools, env: impl Fn(&str) -> Option<String>) -> Agent<OpenAi> {
    let api = OpenAi {
        api_base: env("ZAI_CODING_API_BASE").unwrap_or_else(|| "https://api.z.ai/api/coding/paas/v4".into()),
        api_key: env("ZAI_CODING_API_KEY").or_else(|| env("ZAI_API_KEY")).unwrap_or_default(),
        dialect: Dialect::Zai,
    };
    let missing = api
        .api_key
        .is_empty()
        .then_some("No API key found. Set ZAI_CODING_API_KEY or ZAI_API_KEY environment variable.");
    Agent::new("zai_coding", api, missing, "glm-4.7", settings, tools)
}

pub fn zhipuai(settings: &ClientSettings, tools: Tools, env: impl Fn(&str) -> Option<String>) -> Agent<OpenAi> {
    let api = OpenAi {
        api_base: "https://open.bigmodel.cn/api/paas/v4".into(),
        api_key: env("ZHIPUAI_API_KEY").unwrap_or_default(),
        dialect: Dialect::ZhipuAi,
    };
    let missing = api.api_key.is_empty().then_some("No API key found. Set ZHIPUAI_API_KEY environment variable.");
    Agent::new("zhipuai", api, missing, "glm-4.5-flash", settings, tools)
}

impl OpenAi {
    fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.api_base.trim_end_matches('/'))
    }

    fn authorize(&self, request: RequestBuilder) -> RequestBuilder {
        if self.api_key.is_empty() { request } else { request.bearer_auth(&self.api_key) }
    }

    fn body(&self, request: &Request) -> Value {
        let system = request.system.iter().map(|text| json!({"role": "system", "content": text}));
        let mut body = json!({
            "model": request.model,
            "messages": system.chain(request.messages.iter().cloned()).collect::<Vec<_>>(),
            "stream": true,
        });
        if !request.tools.is_empty() {
            body["tools"] = request.tools.iter().map(|tool| json!({"type": "function", "function": tool})).collect();
        }
        if let Some(max_tokens) = request.max_tokens {
            // OpenAI's newer models refuse the old name, the GLM APIs document only that one.
            let key = if self.dialect == Dialect::OpenAi { "max_completion_tokens" } else { "max_tokens" };
            body[key] = max_tokens.into();
        }
        let model = request.model.to_lowercase();
        // GPT-5 takes no temperature but its default.
        if !(self.dialect == Dialect::OpenAi && model.starts_with("gpt-5") && !model.contains("chat")) {
            body["temperature"] = match self.dialect {
                // Its range leaves out both ends.
                Dialect::ZhipuAi => request.temperature.clamp(0.01, 0.99).into(),
                _ => request.temperature.into(),
            };
        }
        // ZhipuAI reports the usage without being asked.
        if self.dialect != Dialect::ZhipuAi {
            body["stream_options"] = json!({"include_usage": true});
        }
        body
    }
}

#[async_trait]
impl Api for OpenAi {
    fn encode(&self, messages: &[Message]) -> Vec<Value> {
        let encode = |message: &Message| match message {
            Message::User(text) => json!({"role": "user", "content": text}),
            Message::Assistant { text, tool_calls } => {
                let calls =
                    tool_calls.iter().map(|c| tool_call(&c.id, &c.name, &Value::from(c.args.clone()).to_string()));
                assistant(text, calls.collect())
            }
            Message::ToolResult { call_id, content, .. } => tool_result(call_id, content),
        };
        messages.iter().map(encode).collect()
    }

    fn encode_results(&self, calls: &[Call], results: &[String]) -> Vec<Value> {
        calls.iter().zip(results).map(|(call, result)| tool_result(call.id.as_deref().unwrap_or(""), result)).collect()
    }

    async fn ask(&self, request: &Request, on_event: &mut (dyn FnMut(StreamEvent) + Send)) -> Result<Round> {
        let mut body = self.body(request);
        let send = |body: &Value| {
            let request = self.authorize(http::client().post(self.url("chat/completions"))).json(body);
            async move { http::send(request, &self.api_key).await }
        };
        let response = match send(&body).await {
            // An older server may know streaming but not this option; it then reports no usage.
            // shortcut: found out again on every round, remember it if such servers turn out to be common
            Err(e) if e.to_string().contains("stream_options") => {
                body.as_object_mut().map(|body| body.remove("stream_options"));
                send(&body).await?
            }
            response => response?,
        };
        let mut answer = Answer::default();
        http::read_events(response, &self.api_key, |event| {
            if let Some(text) = answer.add(event) {
                on_event(StreamEvent::TextDelta(text));
            }
        })
        .await?;
        Ok(answer.finish())
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let list = http::get_json(self.authorize(http::client().get(self.url("models"))), &self.api_key).await?;
        let ids = list["data"].as_array().into_iter().flatten().filter_map(|model| model["id"].as_str());
        let info = |id: &str| ModelInfo {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            context_window: Some(tokens::context_window(id)),
        };
        Ok(ids.filter(|id| !id.is_empty()).map(info).collect())
    }
}

fn assistant(text: &str, tool_calls: Vec<Value>) -> Value {
    if tool_calls.is_empty() {
        return json!({"role": "assistant", "content": text});
    }
    let content = if text.is_empty() { Value::Null } else { text.into() };
    json!({"role": "assistant", "content": content, "tool_calls": tool_calls})
}

fn tool_call(id: &str, name: &str, arguments: &str) -> Value {
    json!({"id": id, "type": "function", "function": {"name": name, "arguments": arguments}})
}

fn tool_result(id: &str, content: &str) -> Value {
    json!({"role": "tool", "tool_call_id": id, "content": content})
}

/// An answer put together from its stream.
#[derive(Default)]
struct Answer {
    text: String,
    calls: Vec<PartialCall>,
    usage: Option<Usage>,
}

#[derive(Default)]
struct PartialCall {
    index: Option<i64>,
    id: String,
    name: String,
    arguments: String,
}

impl Answer {
    /// Take in one event; returns the text it adds.
    fn add(&mut self, event: &Value) -> Option<String> {
        let count = |key: &str| event["usage"][key].as_i64().unwrap_or(0);
        if event["usage"].is_object() {
            self.usage = Some(usage(count("prompt_tokens"), count("completion_tokens")));
        }
        let choice = &event["choices"][0];
        // A reply that is not streamed has the whole message instead.
        let delta = choice.get("delta").unwrap_or(&choice["message"]);
        for part in delta["tool_calls"].as_array().into_iter().flatten() {
            self.add_call(part);
        }
        let text = delta["content"].as_str().filter(|text| !text.is_empty())?;
        self.text += text;
        Some(text.to_string())
    }

    fn add_call(&mut self, part: &Value) {
        let index = part["index"].as_i64();
        let id = part["id"].as_str().unwrap_or("");
        // Some servers leave the index out, or give every call the same one, so a new id is a new call too.
        let same = |call: &PartialCall| {
            (index.is_none() || call.index == index) && (id.is_empty() || call.id.is_empty() || call.id == id)
        };
        let position = self.calls.iter().rposition(same).unwrap_or_else(|| {
            self.calls.push(PartialCall { index, ..Default::default() });
            self.calls.len() - 1
        });
        let call = &mut self.calls[position];
        if call.id.is_empty() {
            call.id = id.into();
        }
        if call.name.is_empty() {
            call.name = part["function"]["name"].as_str().unwrap_or("").into();
        }
        call.arguments += part["function"]["arguments"].as_str().unwrap_or("");
    }

    fn finish(self) -> Round {
        let mut message_calls = Vec::new();
        let mut calls = Vec::new();
        for call in self.calls {
            let id = if call.id.is_empty() { format!("call_{}", Uuid::new_v4().simple()) } else { call.id };
            let args = parse_arguments(&call.arguments);
            // Some servers refuse a history whose arguments are not valid JSON.
            let arguments = Value::from(args.clone().unwrap_or_default()).to_string();
            message_calls.push(tool_call(&id, &call.name, &arguments));
            calls.push(Call { id: Some(id), name: call.name, args });
        }
        Round { message: assistant(&self.text, message_calls), text: self.text, calls, usage: self.usage }
    }
}

/// The arguments as an object; none at all (`""` or `null`) is an empty one.
fn parse_arguments(arguments: &str) -> Result<Map<String, Value>, String> {
    if arguments.trim().is_empty() {
        return Ok(Map::new());
    }
    serde_json::from_str::<Option<Map<String, Value>>>(arguments)
        .map(Option::unwrap_or_default)
        .map_err(|e| format!("The tool was not run: its arguments are not a valid JSON object ({e}): {arguments}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ToolCall;
    use crate::providers::testing::{FakeServer, FakeTools, Reply};
    use crate::providers::{Provider, Turn};

    fn settings(api_base: &str) -> ClientSettings {
        ClientSettings {
            model: Some("m".into()),
            api_base: Some(api_base.into()),
            api_key: Some("sk-secret".into()),
            system_instruction: Some("Be brief.".into()),
            max_tokens: Some(256),
            ..Default::default()
        }
    }

    fn turn() -> Turn {
        let args = Map::from_iter([("q".to_string(), json!("old"))]);
        Turn {
            messages: vec![
                Message::User("before".into()),
                Message::Assistant {
                    text: String::new(),
                    tool_calls: vec![ToolCall { id: "h1".into(), name: "echo".into(), args }],
                },
                Message::ToolResult { call_id: "h1".into(), tool_name: "echo".into(), content: "old".into() },
                Message::User("hi".into()),
            ],
            ..Default::default()
        }
    }

    const FINAL: &[&str] = &[
        r#"{"choices":[{"delta":{"role":"assistant","content":"日本"}}],"usage":null}"#,
        r#"{"choices":[{"delta":{"content":" done"},"finish_reason":"stop"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":50,"completion_tokens":7,"total_tokens":57}}"#,
        "[DONE]",
    ];

    #[tokio::test]
    async fn a_tool_round_runs_the_calls_and_sends_the_results_back() {
        let first = Reply::events(&[
            r#"{"choices":[{"delta":{"content":"Look"}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"echo","arguments":"{\"q\":"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"c2","function":{"name":"echo","arguments":"{oops"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"é\"}"}}]}}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":40,"completion_tokens":5}}"#,
            "[DONE]",
        ]);
        let server = FakeServer::start(vec![first, Reply::events(FINAL)]).await;
        let tools = Arc::new(FakeTools::default());
        let agent = custom(&settings(&server.url), Some(tools.clone()), |_| None);
        let mut events = Vec::new();
        let reply = agent.run(turn(), &mut |event| events.push(event)).await.unwrap();

        assert_eq!(reply.text, "Look日本 done");
        assert_eq!(reply.usage, Some(Usage { input_tokens: 50, output_tokens: 12, total_tokens: 62 }));
        assert!(reply.context_tokens > 0);
        assert_eq!(*tools.calls.lock().unwrap(), [("echo".to_string(), json!({"q": "é"}))]);
        assert_eq!(reply.tool_runs.len(), 2);
        assert_eq!(reply.tool_runs[0].tool_result, r#"{"echo":{"q":"é"}}"#);
        assert!(reply.tool_runs[0].tokens.output_tokens > 0 && reply.tool_runs[0].tokens.input_tokens > 0);
        assert!(reply.tool_runs[1].tool_result.contains("not a valid JSON object"));

        assert_eq!(events[0], StreamEvent::TextDelta("Look".into()));
        let args = Map::from_iter([("q".to_string(), json!("é"))]);
        let started = |id: &str, tool_args| StreamEvent::ToolCallStarted {
            tool_name: "echo".into(),
            tool_call_id: id.into(),
            tool_args,
        };
        assert_eq!(events[1..3], [started("c1", args), started("c2", Map::new())]);
        let finished = |e: &&StreamEvent| matches!(e, StreamEvent::ToolCallFinished { .. });
        assert_eq!(events[3..5].iter().filter(finished).count(), 2);

        let requests = server.requests();
        assert!(requests[0].head.starts_with("post /chat/completions http"));
        assert!(requests[0].head.contains("authorization: bearer sk-secret"));
        let body = &requests[0].body;
        assert_eq!(body["messages"][0], json!({"role": "system", "content": "Be brief."}));
        assert_eq!(body["messages"][2]["tool_calls"][0]["function"]["arguments"], r#"{"q":"old"}"#);
        assert_eq!(body["messages"][3], json!({"role": "tool", "tool_call_id": "h1", "content": "old"}));
        assert_eq!((&body["max_completion_tokens"], &body["temperature"]), (&json!(256), &json!(0.7)));
        assert_eq!(body["stream_options"], json!({"include_usage": true}));
        assert_eq!(body["tools"][0]["function"]["name"], "echo");
        let sent_back = requests[1].body["messages"].as_array().unwrap();
        assert_eq!(sent_back[5]["content"], "Look");
        assert_eq!(sent_back[5]["tool_calls"][0]["function"]["arguments"], r#"{"q":"é"}"#);
        assert_eq!(sent_back[5]["tool_calls"][1]["function"]["arguments"], "{}");
        assert_eq!(sent_back[6]["tool_call_id"], "c1");
        assert_eq!(sent_back[7]["tool_call_id"], "c2");
    }

    #[tokio::test]
    async fn a_server_without_stream_options_or_streaming_still_answers() {
        let refusal = Reply::json(400, r#"{"error":{"message":"Unknown field: stream_options"}}"#);
        let whole = Reply::json(200, r#"{"choices":[{"message":{"content":"Hello"}}]}"#);
        let server = FakeServer::start(vec![refusal, whole]).await;
        let reply = custom(&settings(&server.url), None, |_| None).run(turn(), &mut |_| {}).await.unwrap();
        assert_eq!((reply.text.as_str(), reply.usage), ("Hello", None));
        let requests = server.requests();
        assert_eq!(requests[1].body.get("stream_options"), None);
        // No tools, no system instruction.
        assert_eq!(requests[1].body["messages"][0]["role"], "user");
    }

    #[tokio::test]
    async fn models_come_from_the_api() {
        let list = Reply::json(200, r#"{"data":[{"id":"glm-5"},{"id":""},{"id":"mystery"}]}"#);
        let server = FakeServer::start(vec![list]).await;
        let models = custom(&settings(&server.url), None, |_| None).models().await;
        let found: Vec<_> = models.iter().map(|m| (m.id.as_str(), m.context_window)).collect();
        assert_eq!(found, [("glm-5", Some(128_000)), ("mystery", Some(8192))]);
        assert!(server.requests()[0].head.starts_with("get /models http"));
    }

    #[test]
    fn calls_are_told_apart_without_a_usable_index() {
        let call = |index: Value, id: &str, args: &str| {
            json!({"choices": [{"delta": {"tool_calls": [
                {"index": index, "id": id, "function": {"name": "echo", "arguments": args}}
            ]}}]})
        };
        for index in [Value::Null, json!(0)] {
            let mut answer = Answer::default();
            for event in [call(index.clone(), "a", "{}"), call(index.clone(), "b", "{\"x\""), call(index, "b", ":1}")] {
                answer.add(&event);
            }
            let calls = answer.finish().calls;
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[1].args.as_ref().unwrap()["x"], 1);
        }
    }

    #[test]
    fn arguments_must_be_an_object_or_absent() {
        assert_eq!(parse_arguments(""), Ok(Map::new()));
        assert_eq!(parse_arguments("null"), Ok(Map::new()));
        assert!(parse_arguments("[1]").is_err());
        assert!(parse_arguments("{\"a\":").unwrap_err().ends_with("{\"a\":"));
    }

    #[test]
    fn each_provider_reads_only_its_own_settings() {
        let env = |key: &str| (key == "ZAI_API_KEY").then(|| "env-key".to_string());
        let settings = settings("http://ignored");
        let coding = zai_coding(&settings, None, env);
        assert!(coding.is_configured());
        let blank = ClientSettings::default();
        assert_eq!(zai(&blank, None, env).model(), "glm-5");
        assert!(!zhipuai(&settings, None, env).is_configured());
        assert!(!custom(&blank, None, env).is_configured());
        let model = |key: &str| (key == "KNIK_AI_MODEL").then(|| "from-env".to_string());
        assert_eq!(custom(&blank, None, model).model(), "from-env");
    }

    #[test]
    fn each_dialect_gets_the_fields_it_knows() {
        let request = |model: &str| Request {
            model: model.into(),
            system: None,
            messages: vec![],
            tools: vec![],
            temperature: 1.5,
            max_tokens: Some(9),
        };
        let body =
            |dialect, model| OpenAi { api_base: String::new(), api_key: String::new(), dialect }.body(&request(model));
        assert_eq!(body(Dialect::OpenAi, "GPT-5-mini").get("temperature"), None);
        assert_eq!(body(Dialect::OpenAi, "gpt-5-chat")["temperature"], 1.5);
        assert_eq!(body(Dialect::Zai, "glm-5")["max_tokens"], 9);
        let zhipu = body(Dialect::ZhipuAi, "glm-5");
        assert_eq!((zhipu["temperature"].as_f64(), zhipu.get("stream_options")), (Some(0.99), None));
        assert_eq!(zhipu.get("tools"), None);
    }

    #[tokio::test]
    async fn an_unconfigured_provider_says_what_is_missing() {
        let error = zhipuai(&ClientSettings::default(), None, |_| None).run(turn(), &mut |_| {}).await.unwrap_err();
        assert_eq!(error.to_string(), "No API key found. Set ZHIPUAI_API_KEY environment variable.");
    }
}
