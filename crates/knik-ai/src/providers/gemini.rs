//! Google's Gemini API, reached with an AI Studio key (gemini) or through a Google Cloud project (vertex).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use gcp_auth::TokenProvider;
use reqwest::RequestBuilder;
use serde_json::{Map, Value, json};
use tokio::sync::OnceCell;

use super::agent::{Agent, Api, Call, Request, Round, usage};
use super::{ModelInfo, http, set};
use crate::{ClientSettings, Message, StreamEvent, ToolProvider, tokens};

const SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
/// Finding the credentials may ask a metadata server that never answers.
const TOKEN_TIMEOUT: Duration = Duration::from_secs(30);

/// The application default credentials, which refresh their own tokens.
static CREDENTIALS: OnceCell<Arc<dyn TokenProvider>> = OnceCell::const_new();

pub struct Gemini {
    /// The URL a model's name is added to.
    models_url: String,
    list_url: String,
    auth: Auth,
}

enum Auth {
    ApiKey(String),
    GoogleCloud { project: String },
}

type Tools = Option<Arc<dyn ToolProvider>>;

pub fn gemini(settings: &ClientSettings, tools: Tools, env: impl Fn(&str) -> Option<String>) -> Agent<Gemini> {
    let key = env("GEMINI_API_KEY").unwrap_or_default();
    let missing = key.is_empty().then_some("No API key found. Set GEMINI_API_KEY environment variable.");
    let api = Gemini::with_key("https://generativelanguage.googleapis.com", key);
    Agent::new("gemini", api, missing, "gemini-1.5-flash", settings, tools)
}

pub fn vertex(settings: &ClientSettings, tools: Tools, env: impl Fn(&str) -> Option<String>) -> Agent<Gemini> {
    let project = set(&settings.project_id).or_else(|| env("GOOGLE_CLOUD_PROJECT")).unwrap_or_default();
    let location = set(&settings.location).unwrap_or_else(|| "us-central1".into());
    let missing =
        project.is_empty().then_some("No project_id. Set GOOGLE_CLOUD_PROJECT env var or pass project_id parameter.");
    let host = match location.as_str() {
        "global" => "https://aiplatform.googleapis.com".to_string(),
        _ => format!("https://{location}-aiplatform.googleapis.com"),
    };
    let api = Gemini {
        models_url: format!("{host}/v1beta1/projects/{project}/locations/{location}/publishers/google/models"),
        list_url: format!("{host}/v1beta1/publishers/google/models"),
        auth: Auth::GoogleCloud { project },
    };
    Agent::new("vertex", api, missing, "gemini-2.5-flash", settings, tools)
}

impl Gemini {
    fn with_key(host: &str, key: String) -> Gemini {
        let models_url = format!("{host}/v1beta/models");
        // The default page holds only the first 50 models.
        Gemini { list_url: format!("{models_url}?pageSize=1000"), models_url, auth: Auth::ApiKey(key) }
    }

    async fn authorize(&self, request: RequestBuilder) -> Result<RequestBuilder> {
        match &self.auth {
            Auth::ApiKey(key) => Ok(request.header("x-goog-api-key", key)),
            Auth::GoogleCloud { .. } => Ok(request.bearer_auth(access_token().await?)),
        }
    }

    fn secret(&self) -> &str {
        match &self.auth {
            Auth::ApiKey(key) => key,
            Auth::GoogleCloud { .. } => "",
        }
    }
}

async fn access_token() -> Result<String> {
    let token = async {
        let credentials = CREDENTIALS.get_or_try_init(gcp_auth::provider).await?;
        credentials.token(&[SCOPE]).await
    };
    match tokio::time::timeout(TOKEN_TIMEOUT, token).await {
        Ok(Ok(token)) => Ok(token.as_str().to_string()),
        Ok(Err(e)) => bail!("No Google Cloud access ({e}). Run: gcloud auth application-default login"),
        Err(_) => bail!("Google Cloud gave no access token within {} seconds", TOKEN_TIMEOUT.as_secs()),
    }
}

#[async_trait]
impl Api for Gemini {
    fn encode(&self, messages: &[Message]) -> Vec<Value> {
        let is_result = |message: &Message| matches!(message, Message::ToolResult { .. });
        // Every result of one round of calls goes into one message.
        let groups = messages.chunk_by(|a, b| is_result(a) && is_result(b));
        groups.map(encode_group).collect()
    }

    fn encode_results(&self, calls: &[Call], results: &[String]) -> Vec<Value> {
        let part = |(call, result): (&Call, &String)| function_response(call.id.as_deref(), &call.name, result);
        vec![json!({"role": "user", "parts": calls.iter().zip(results).map(part).collect::<Vec<_>>()})]
    }

    async fn ask(&self, request: &Request, on_event: &mut (dyn FnMut(StreamEvent) + Send)) -> Result<Round> {
        let mut body = json!({
            "contents": request.messages,
            "generationConfig": {"temperature": request.temperature},
        });
        if let Some(max_tokens) = request.max_tokens {
            body["generationConfig"]["maxOutputTokens"] = max_tokens.into();
        }
        if let Some(system) = &request.system {
            body["systemInstruction"] = json!({"parts": [{"text": system}]});
        }
        if !request.tools.is_empty() {
            body["tools"] =
                json!([{"functionDeclarations": request.tools.iter().map(declaration).collect::<Vec<_>>()}]);
        }
        let model = request.model.trim_start_matches("models/");
        let url = format!("{}/{model}:streamGenerateContent?alt=sse", self.models_url);
        let request = self.authorize(http::client().post(url).json(&body)).await?;

        let mut answer = Answer::default();
        let response = http::send(request, self.secret()).await?;
        http::read_events(response, self.secret(), |event| {
            for text in answer.add(event) {
                on_event(StreamEvent::TextDelta(text));
            }
        })
        .await?;
        answer.finish()
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let mut request = self.authorize(http::client().get(&self.list_url)).await?;
        if let Auth::GoogleCloud { project } = &self.auth {
            // The URL names no project, and a user's own credentials need one to bill.
            request = request.header("x-goog-user-project", project);
        }
        let list = http::get_json(request, self.secret()).await?;
        let models = list.get("models").or(list.get("publisherModels")).and_then(Value::as_array);
        Ok(models.into_iter().flatten().filter_map(|model| self.model_info(model)).collect())
    }
}

impl Gemini {
    /// `None` for a model that cannot chat.
    fn model_info(&self, model: &Value) -> Option<ModelInfo> {
        // "models/<id>", or "publishers/google/models/<id>" on Vertex.
        let id = model["name"].as_str()?.rsplit('/').next().filter(|id| !id.is_empty())?;
        let chats = match self.auth {
            Auth::ApiKey(_) => {
                model["supportedGenerationMethods"].as_array().is_some_and(|m| m.iter().any(|m| m == "generateContent"))
            }
            Auth::GoogleCloud { .. } => id.to_lowercase().contains("gemini"),
        };
        let limit = model.get("inputTokenLimit").unwrap_or(&model["modelSpec"]["inputTokenLimit"]);
        let limit = limit.as_i64().or_else(|| limit.as_str()?.parse().ok()).filter(|limit| *limit > 0);
        chats.then(|| ModelInfo {
            id: id.into(),
            name: model["displayName"].as_str().unwrap_or(id).into(),
            description: String::new(),
            context_window: Some(limit.unwrap_or_else(|| tokens::context_window(id))),
        })
    }
}

fn declaration(tool: &Value) -> Value {
    json!({
        "name": tool["name"],
        "description": tool["description"],
        "parametersJsonSchema": tool["parameters"],
    })
}

/// One message, or a run of tool results.
fn encode_group(group: &[Message]) -> Value {
    match &group[0] {
        Message::User(text) => json!({"role": "user", "parts": [{"text": text}]}),
        Message::Assistant { text, tool_calls } => {
            let calls = tool_calls.iter().map(|c| json!({"functionCall": {"name": c.name, "args": c.args}}));
            let text = (!text.is_empty() || tool_calls.is_empty()).then(|| json!({"text": text}));
            json!({"role": "model", "parts": text.into_iter().chain(calls).collect::<Vec<_>>()})
        }
        Message::ToolResult { .. } => {
            let part = |message: &Message| match message {
                Message::ToolResult { tool_name, content, .. } => Some(function_response(None, tool_name, content)),
                _ => None,
            };
            json!({"role": "user", "parts": group.iter().filter_map(part).collect::<Vec<_>>()})
        }
    }
}

/// The API takes only an object as a result, so anything else is wrapped in one.
fn function_response(id: Option<&str>, name: &str, content: &str) -> Value {
    let response = match serde_json::from_str(content) {
        Ok(Value::Object(object)) => Value::Object(object),
        Ok(other) => json!({"output": other}),
        Err(_) => json!({"output": content}),
    };
    let mut part = json!({"functionResponse": {"name": name, "response": response}});
    if let Some(id) = id {
        part["functionResponse"]["id"] = id.into();
    }
    part
}

/// An answer put together from its stream.
#[derive(Default)]
struct Answer {
    text: String,
    /// The parts exactly as sent: the API wants its thought signatures back.
    parts: Vec<Value>,
    counts: Option<(i64, i64)>,
    /// Why the model stopped, or why the prompt was blocked.
    reason: Option<String>,
}

impl Answer {
    /// Take in one event; returns the pieces of text it adds.
    fn add(&mut self, event: &Value) -> Vec<String> {
        let count = |key: &str| event["usageMetadata"][key].as_i64().unwrap_or(0);
        // Each count is the total so far.
        let input = count("promptTokenCount") + count("toolUsePromptTokenCount");
        let output = count("candidatesTokenCount") + count("thoughtsTokenCount");
        if input + output > 0 {
            self.counts = Some((input, output));
        }
        let candidate = &event["candidates"][0];
        if let Some(reason) = event["promptFeedback"]["blockReason"].as_str().or(candidate["finishReason"].as_str()) {
            self.reason = Some(reason.into());
        }
        let mut added = Vec::new();
        for part in candidate["content"]["parts"].as_array().into_iter().flatten() {
            let text = part["text"].as_str().unwrap_or("");
            if part["text"] == "" && part.get("thoughtSignature").is_none() {
                continue; // The API refuses an empty part when it gets it back.
            }
            self.parts.push(part.clone());
            if !text.is_empty() && part["thought"] != true {
                self.text += text;
                added.push(text.to_string());
            }
        }
        added
    }

    fn finish(self) -> Result<Round> {
        let read_call = |call: &Value| {
            Ok(Call {
                id: call["id"].as_str().map(Into::into),
                name: call["name"].as_str().context("Gemini called a tool without a name")?.into(),
                args: match call.get("args") {
                    Some(Value::Object(args)) => Ok(args.clone()),
                    None | Some(Value::Null) => Ok(Map::new()),
                    Some(other) => Err(format!("The tool was not run: its arguments are not an object: {other}")),
                },
            })
        };
        let calls =
            self.parts.iter().filter_map(|part| part.get("functionCall")).map(read_call).collect::<Result<Vec<_>>>()?;
        if let Some(reason) = &self.reason
            && self.text.is_empty()
            && calls.is_empty()
            && !matches!(reason.as_str(), "STOP" | "MAX_TOKENS")
        {
            bail!("Gemini gave no answer: {reason}");
        }
        Ok(Round {
            text: self.text,
            calls,
            usage: self.counts.map(|(input, output)| usage(input, output)),
            message: json!({"role": "model", "parts": self.parts}),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::testing::{FakeServer, FakeTools, Reply};
    use crate::providers::{Provider, Turn};
    use crate::{ToolCall, Usage};

    fn agent(url: &str, tools: Tools) -> Agent<Gemini> {
        let settings = ClientSettings { model: Some("g".into()), max_tokens: Some(256), ..Default::default() };
        Agent::new("gemini", Gemini::with_key(url, "g-secret".into()), None, "", &settings, tools)
    }

    fn turn() -> Turn {
        let call = |id: &str| ToolCall { id: id.into(), name: "echo".into(), args: Map::new() };
        let result = |id: &str, content: &str| Message::ToolResult {
            call_id: id.into(),
            tool_name: "echo".into(),
            content: content.into(),
        };
        Turn {
            messages: vec![
                Message::User("before".into()),
                Message::Assistant { text: String::new(), tool_calls: vec![call("h1"), call("h2")] },
                result("h1", "plain"),
                result("h2", r#"{"ok":true}"#),
                Message::Assistant { text: "done".into(), tool_calls: vec![] },
                Message::User("hi".into()),
            ],
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_tool_round_returns_the_models_own_parts_with_the_results() {
        let called = r#"{"functionCall":{"id":"f1","name":"echo","args":{"q":"é"}},"thoughtSignature":"c2ln"}"#;
        let first = Reply::events(&[
            r#"{"candidates":[{"content":{"parts":[{"text":"hm","thought":true},{"text":"Lóok"}]}}],"usageMetadata":{"promptTokenCount":40}}"#,
            &format!(
                r#"{{"candidates":[{{"content":{{"parts":[{called},{{"functionCall":{{"name":"nope"}}}},{{"text":""}}]}},"finishReason":"STOP"}}],
                "usageMetadata":{{"promptTokenCount":40,"candidatesTokenCount":3,"thoughtsTokenCount":2}}}}"#
            )
            .replace('\n', ""),
        ]);
        let last = Reply::events(&[
            r#"{"candidates":[{"content":{"parts":[{"text":" done"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":60,"candidatesTokenCount":4}}"#,
        ]);
        let server = FakeServer::start(vec![first, last]).await;
        let tools = Arc::new(FakeTools::default());
        let mut events = Vec::new();
        let reply = agent(&server.url, Some(tools.clone())).run(turn(), &mut |event| events.push(event)).await.unwrap();

        assert_eq!(reply.text, "Lóok done");
        assert_eq!(reply.usage, Some(Usage { input_tokens: 60, output_tokens: 9, total_tokens: 69 }));
        assert_eq!(tools.calls.lock().unwrap().len(), 2);
        assert_eq!(reply.tool_runs[1].tool_result, r#"{"error":"No implementation found for tool: nope"}"#);
        assert!(matches!(&events[1], StreamEvent::ToolCallStarted { tool_call_id, .. } if tool_call_id == "f1"));
        assert!(matches!(&events[2], StreamEvent::ToolCallStarted { tool_call_id, .. } if !tool_call_id.is_empty()));

        let requests = server.requests();
        assert!(requests[0].head.starts_with("post /v1beta/models/g:streamgeneratecontent?alt=sse http"));
        assert!(requests[0].head.contains("x-goog-api-key: g-secret"));
        let body = &requests[0].body;
        assert_eq!(
            body["systemInstruction"]["parts"][0]["text"],
            "You are a helpful AI assistant with access to tools."
        );
        assert_eq!(body["generationConfig"], json!({"temperature": 0.7, "maxOutputTokens": 256}));
        assert_eq!(body["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"]["type"], "object");
        let contents = body["contents"].as_array().unwrap();
        assert_eq!(contents.len(), 5);
        assert_eq!(
            contents[2],
            json!({"role": "user", "parts": [
                {"functionResponse": {"name": "echo", "response": {"output": "plain"}}},
                {"functionResponse": {"name": "echo", "response": {"ok": true}}},
            ]})
        );
        let sent_back = requests[1].body["contents"].as_array().unwrap();
        assert_eq!(sent_back[5]["role"], "model");
        assert_eq!(sent_back[5]["parts"].as_array().unwrap().len(), 4);
        assert_eq!(sent_back[5]["parts"][2], serde_json::from_str::<Value>(called).unwrap());
        assert_eq!(
            sent_back[6]["parts"][0]["functionResponse"],
            json!({"name": "echo", "response": {"echo": {"q": "é"}}, "id": "f1"})
        );
        assert_eq!(sent_back[6]["parts"][1]["functionResponse"].get("id"), None);
    }

    #[tokio::test]
    async fn a_blocked_prompt_is_an_error() {
        let server = FakeServer::start(vec![Reply::events(&[r#"{"promptFeedback":{"blockReason":"SAFETY"}}"#])]).await;
        let error = agent(&server.url, None).run(turn(), &mut |_| {}).await.unwrap_err();
        assert_eq!(error.to_string(), "Gemini gave no answer: SAFETY");
    }

    #[tokio::test]
    async fn only_chat_models_are_listed_with_their_context_window() {
        let list = r#"{"models":[
            {"name":"models/gemini-x","displayName":"Gemini X","inputTokenLimit":4096,"supportedGenerationMethods":["generateContent"]},
            {"name":"models/embedder","supportedGenerationMethods":["embedContent"]}]}"#;
        let server = FakeServer::start(vec![Reply::json(200, list)]).await;
        let models = agent(&server.url, None).models().await;
        assert_eq!(models.len(), 1);
        assert_eq!((models[0].id.as_str(), models[0].name.as_str()), ("gemini-x", "Gemini X"));
        assert_eq!(tokens::context_window("gemini-x"), 4096);
        assert!(!server.requests()[0].head.contains("g-secret http"));
    }

    #[test]
    fn vertex_reads_its_project_and_location() {
        let env = |key: &str| (key == "GOOGLE_CLOUD_PROJECT").then(|| "env-project".to_string());
        let mut settings = ClientSettings { location: Some("global".into()), ..Default::default() };
        let global = vertex(&settings, None, env);
        assert_eq!((global.model(), global.is_configured()), ("gemini-2.5-flash", true));
        assert_eq!(
            global.api.models_url,
            "https://aiplatform.googleapis.com/v1beta1/projects/env-project/locations/global/publishers/google/models"
        );
        settings = ClientSettings { project_id: Some("mine".into()), ..Default::default() };
        let regional = vertex(&settings, None, env);
        assert!(
            regional.api.models_url.starts_with(
                "https://us-central1-aiplatform.googleapis.com/v1beta1/projects/mine/locations/us-central1/"
            )
        );
        assert!(!vertex(&ClientSettings::default(), None, |_| None).is_configured());
    }
}
