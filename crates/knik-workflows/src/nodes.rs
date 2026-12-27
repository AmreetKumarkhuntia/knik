//! What each kind of node does. A node gets `{"input": <the run's inputs>, "<predecessor id>": <its output>, ...}`.

use std::sync::LazyLock;

use knik_ai::{ChatRequest, ClientSettings, tokens};
use knik_core::config::Config;
use knik_core::expression::{evaluate, is_truthy, to_text};
use regex::{Captures, Regex};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::{AiClientFactory, functions, python_code};

static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([^{}]+)\}").expect("a valid pattern"));

/// Tokens `tokens::count` does not see: 8 for a message's role and delimiters and the start of a reply.
const MESSAGE_OVERHEAD: i64 = 8;

/// Run one node of a canonical definition. The error is what the execution record shows.
pub(crate) async fn execute(
    id: &str,
    node: &Value,
    inputs: &Map<String, Value>,
    ai_client_factory: &AiClientFactory,
    cancel: &CancellationToken,
) -> Result<Map<String, Value>, String> {
    match node["type"].as_str() {
        Some("FunctionExecutionNode") => tokio::select! {
            biased;
            () = cancel.cancelled() => Err("cancelled".into()),
            output = run_function(id, node, inputs) => output,
        },
        // It watches for the cancellation itself, to clean up its tools.
        Some("AIExecutionNode") => ask_ai(id, node, inputs, ai_client_factory, cancel).await,
        Some("ConditionalBranchNode") => Ok(evaluate_condition(id, node["condition"].as_str().unwrap_or(""), inputs)),
        Some("FlowMergeNode") => {
            let strategy = node["merge_strategy"].as_str().unwrap_or("concat");
            tracing::info!("[{id}] Merging inputs with strategy {strategy}");
            Ok(merge(strategy, inputs))
        }
        // StartNode and EndNode only mark where the builder's flow begins and ends.
        _ => Ok(Map::new()),
    }
}

fn success(output: Value) -> Map<String, Value> {
    Map::from_iter([("status".to_string(), "success".into()), ("output".to_string(), output)])
}

/// The node's own code when it has any, else its registered function.
async fn run_function(id: &str, node: &Value, inputs: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    let name = node["function_name"].as_str().unwrap_or_default();
    tracing::info!("[{id}] Executing FunctionExecutionNode: {name}");
    let params = resolve_params(node["params"].as_object(), inputs);

    if let Some(code) = node["code"].as_str().filter(|code| !code.is_empty()) {
        return python_code::run(code, &params, inputs).await.map(success).map_err(|e| {
            tracing::error!("[{id}] Python code execution failed: {e}");
            format!("Python code evaluation failed: {e}")
        });
    }

    let result = match functions::call(name, params).await {
        Ok(result) => match result.get("error") {
            Some(error) => Err(to_text(error)),
            None => Ok(result),
        },
        Err(e) => Err(e),
    };
    match result {
        Ok(Value::Object(fields)) => {
            let mut output = Map::from_iter([("status".to_string(), "success".into())]);
            output.extend(fields);
            Ok(output)
        }
        Ok(value) => Ok(success(value)),
        Err(e) => {
            tracing::error!("[{id}] Function {name} execution failed: {e}");
            Err(format!("Function {name} execution failed: {e}"))
        }
    }
}

/// Params with each value that is one whole placeholder, such as `"{fetch.output}"`, replaced by what it points at.
fn resolve_params(params: Option<&Map<String, Value>>, inputs: &Map<String, Value>) -> Map<String, Value> {
    let resolve = |value: &Value| {
        let mut keys = value.as_str()?.strip_prefix('{')?.strip_suffix('}')?.split('.');
        let first = inputs.get(keys.next()?)?;
        keys.try_fold(first, |found, key| found.as_object()?.get(key)).cloned()
    };
    let params = params.into_iter().flatten();
    params.map(|(name, value)| (name.clone(), resolve(value).unwrap_or_else(|| value.clone()))).collect()
}

/// `template` with each `{node_id.key}` and `{input.name}` that exists replaced by its text.
fn fill(template: &str, inputs: &Map<String, Value>) -> String {
    let replaced = PLACEHOLDER.replace_all(template, |placeholder: &Captures| {
        let path = &placeholder[1];
        let found =
            path.match_indices('.').find_map(|(dot, _)| inputs.get(&path[..dot])?.as_object()?.get(&path[dot + 1..]));
        found.map_or_else(|| placeholder[0].to_string(), to_text)
    });
    replaced.into_owned()
}

/// `{"result": bool}`; a condition that cannot be evaluated is false.
fn evaluate_condition(id: &str, condition: &str, inputs: &Map<String, Value>) -> Map<String, Value> {
    tracing::info!("[{id}] Evaluating condition: {condition}");
    let variables = Map::from_iter([("inputs".to_string(), Value::Object(inputs.clone()))]);
    let result = evaluate(&fill(condition, inputs), &variables).map(|value| is_truthy(&value)).unwrap_or_else(|e| {
        tracing::error!("[{id}] Condition evaluation failed: {e}");
        false
    });
    Map::from_iter([("result".to_string(), result.into())])
}

/// `concat` and `overwrite` flatten the inputs into one object, a later key replacing an earlier one; `merge` keeps
/// each input under its node id.
fn merge(strategy: &str, inputs: &Map<String, Value>) -> Map<String, Value> {
    if strategy == "merge" {
        return Map::from_iter([("merged_inputs".to_string(), Value::Object(inputs.clone()))]);
    }
    inputs.values().filter_map(Value::as_object).flatten().map(|(key, value)| (key.clone(), value.clone())).collect()
}

async fn ask_ai(
    id: &str,
    node: &Value,
    inputs: &Map<String, Value>,
    ai_client_factory: &AiClientFactory,
    cancel: &CancellationToken,
) -> Result<Map<String, Value>, String> {
    let template = node["prompt"].as_str().unwrap_or_default();
    tracing::info!("[{id}] Executing AI Node with prompt: {template}");
    let prompt = with_context(fill(template, inputs), inputs);

    let settings = node_settings(node, &Config::current());
    let temperature = settings.temperature;
    let client = ai_client_factory(settings, node["use_tools"].as_bool().unwrap_or(true)).await;
    let request = ChatRequest { prompt: prompt.clone(), temperature, ..Default::default() };
    let reply = tokio::select! {
        biased;
        () = cancel.cancelled() => Err("cancelled".to_string()),
        reply = client.chat(request) => reply.map_err(|e| format!("{e:#}")),
    };
    if let Some(tools) = client.tools() {
        tools.cleanup().await;
    }
    let reply = reply.map_err(|e| {
        tracing::error!("[{id}] AI execution failed: {e}");
        format!("AI execution failed: {e}")
    })?;

    let (input, output, total, estimated) = match reply.usage {
        Some(usage) => (usage.input_tokens, usage.output_tokens, usage.total_tokens, false),
        None => {
            let count = |text| tokens::count(text, &client.model_name()) + MESSAGE_OVERHEAD;
            let (input, output) = (count(&prompt), count(&reply.text));
            (input, output, input + output, true)
        }
    };
    let note = if estimated { " (estimated)" } else { "" };
    tracing::info!("[{id}] Token usage: {input} in / {output} out / {total} total{note}");
    let mut result = success(reply.text.into());
    let tokens = json!({"input_tokens": input, "output_tokens": output, "total_tokens": total, "estimated": estimated});
    result.insert("tokens".into(), tokens);
    Ok(result)
}

/// The process's client settings with the node's own on top. An empty model or provider counts as unset: the builder
/// sends one until a model is picked.
fn node_settings(node: &Value, config: &Config) -> ClientSettings {
    let own = |field: &str| node[field].as_str().filter(|text| !text.is_empty()).map(str::to_string);
    let defaults = ClientSettings::from_config(config);
    ClientSettings {
        provider: own("provider").unwrap_or(defaults.provider),
        model: own("model").or(defaults.model),
        temperature: node["temperature"].as_f64().or(defaults.temperature),
        system_instruction: None,
        ..defaults
    }
}

/// The prompt followed by what the nodes before this one gave, except empty outputs.
fn with_context(prompt: String, inputs: &Map<String, Value>) -> String {
    let outputs: Vec<String> = inputs
        .iter()
        .filter(|(id, output)| *id != "input" && is_truthy(output))
        .map(|(id, output)| format!("<node id=\"{id}\">\n{output:#}\n</node>"))
        .collect();
    if outputs.is_empty() {
        return prompt;
    }
    format!("{prompt}\n\n<previous_execution>\n{}\n</previous_execution>", outputs.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::{evaluate_condition, fill, merge, node_settings, resolve_params, run_function, with_context};
    use knik_core::config::Config;
    use serde_json::{Map, Value, json};

    fn inputs() -> Map<String, Value> {
        let inputs = json!({
            "input": {"topic": "tides", "tricky": "{a.output}"},
            "a": {"status": "success", "output": ["x", 1.0, null]},
            "b": {"status": "ok", "extra": {"k.v": 1}},
            "end": {},
        });
        inputs.as_object().unwrap().clone()
    }

    #[test]
    fn whole_placeholders_keep_their_type_and_others_stay_as_written() {
        let params =
            json!({"list": "{a.output}", "all": "{b}", "deep": "{b.extra.nope}", "text": "Hi {input.topic}", "n": 5});
        let resolved = resolve_params(params.as_object(), &inputs());
        let expected = json!({"list": ["x", 1.0, null], "all": {"status": "ok", "extra": {"k.v": 1}},
                              "deep": "{b.extra.nope}", "text": "Hi {input.topic}", "n": 5});
        assert_eq!(Value::Object(resolved), expected);
    }

    #[test]
    fn placeholders_in_text_are_filled_once() {
        assert_eq!(fill("{input.topic}: {a.output} {a.none} {x}", &inputs()), "tides: ['x', 1.0, None] {a.none} {x}");
        // A value that looks like a placeholder is data.
        assert_eq!(fill("{input.tricky}", &inputs()), "{a.output}");
    }

    #[test]
    fn conditions() {
        let result = |condition| evaluate_condition("c", condition, &inputs())["result"].as_bool().unwrap();
        assert!(result("'{b.status}' == 'ok'"));
        assert!(result("len({a.output}) == 3 and {a.output}[1] > 0.5"));
        assert!(result("inputs['input']['topic'].startswith('ti')"));
        assert!(result("true"));
        for condition in ["", "'{b.status}' == 'no'", "0", "{missing.key} > 1", "open('x')"] {
            assert!(!result(condition), "{condition}");
        }
    }

    #[test]
    fn merge_strategies() {
        let flat = json!({"topic": "tides", "tricky": "{a.output}", "status": "ok", "output": ["x", 1.0, null],
                          "extra": {"k.v": 1}});
        assert_eq!(Value::Object(merge("concat", &inputs())), flat);
        assert_eq!(Value::Object(merge("overwrite", &inputs())), flat);
        assert_eq!(Value::Object(merge("merge", &inputs())), json!({"merged_inputs": inputs()}));
    }

    #[test]
    fn a_prompt_carries_the_outputs_that_are_not_empty() {
        let inputs = json!({"input": {"a": 1}, "x": {"output": "é"}, "end": {}});
        assert_eq!(
            with_context("Hi".into(), inputs.as_object().unwrap()),
            "Hi\n\n<previous_execution>\n<node id=\"x\">\n{\n  \"output\": \"é\"\n}\n</node>\n</previous_execution>"
        );
        assert_eq!(with_context("Hi".into(), json!({"input": {"a": 1}}).as_object().unwrap()), "Hi");
    }

    #[test]
    fn an_ai_node_overrides_the_configured_client() {
        let mut config = Config::from_env();
        config.ai_provider = "custom".into();
        config.ai_model = Some("configured".into());
        config.custom_api_key = Some("sk-1".into());
        config.temperature = 0.4;
        let own = node_settings(&json!({"model": "", "provider": "zai", "temperature": 0.2}), &config);
        assert_eq!(
            (own.provider.as_str(), own.model.as_deref(), own.temperature),
            ("zai", Some("configured"), Some(0.2))
        );
        let unset = node_settings(&json!({}), &config);
        assert_eq!(
            (unset.provider.as_str(), unset.temperature, unset.api_key.as_deref()),
            ("custom", Some(0.4), Some("sk-1"))
        );
        assert_eq!(unset.system_instruction, None);
    }

    #[tokio::test]
    async fn function_results_become_outputs() {
        let run = async |name: &str, params: Value| {
            let node = json!({"function_name": name, "params": params});
            run_function("f", &node, &inputs()).await.map(Value::Object)
        };
        assert_eq!(
            run("string_to_upper", json!({"text": "{input.topic}"})).await,
            Ok(json!({"status": "success", "output": "TIDES"}))
        );
        assert_eq!(run("json_parse", json!({"data": "{\"a\": 1}"})).await, Ok(json!({"status": "success", "a": 1})));
        assert_eq!(
            run("dict_get_path", json!({"data": {}, "path": "a"})).await,
            Ok(json!({"status": "success", "output": null}))
        );
        assert_eq!(
            run("json_parse", json!({"data": {"error": "bad"}})).await,
            Err("Function json_parse execution failed: bad".into())
        );
    }
}
