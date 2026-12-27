//! The functions a workflow's function nodes can run.

mod format;
mod http;

use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Map, Value, json};

/// Their names, in the order they are listed.
pub const NAMES: &[&str] = &[
    "http_get",
    "http_post",
    "http_request",
    "json_parse",
    "json_stringify",
    "dict_get_path",
    "dict_merge",
    "dict_filter",
    "dict_set_path",
    "string_format",
    "string_replace",
    "string_concat",
    "string_join",
    "string_split",
    "string_to_lower",
    "string_to_upper",
    "string_strip",
    "string_length",
    "sleep",
    "current_timestamp",
    "uuid_generate",
    "base64_encode",
    "base64_decode",
    "run_shell_command",
];

/// How deep a path may reach: `dict_set_path` creates what is missing, and JSON nested much deeper cannot be stored.
const MAX_PATH: usize = 100;

/// Run a function with a node's params as its named arguments.
pub(crate) async fn call(name: &str, params: Map<String, Value>) -> Result<Value, String> {
    let mut args = Args { function: name, params };
    Ok(match name {
        "http_get" => {
            let ([url], [headers, timeout, method]) = args.take(["url"], ["headers", "timeout", "method"])?;
            if let Some(Value::String(method)) = method
                && !method.is_empty()
                && !method.eq_ignore_ascii_case("GET")
            {
                tracing::warn!(
                    "http_get called with method='{method}' - parameter ignored. Use http_request() for non-GET methods."
                );
            }
            http::get(url, headers, timeout).await?
        }
        "http_post" => {
            let ([url], [data, headers, timeout]) = args.take(["url"], ["data", "headers", "timeout"])?;
            http::request("POST", url, data, headers, timeout).await?
        }
        "http_request" => {
            let ([method, url], [data, headers, timeout]) =
                args.take(["method", "url"], ["data", "headers", "timeout"])?;
            http::request(&text("method", method)?.to_uppercase(), url, data, headers, timeout).await?
        }
        "json_parse" => match args.take(["data"], [])?.0 {
            [data @ Value::Object(_)] => data,
            [data] => {
                let data = text("data", data).map_err(|e| format!("JSON parse failed: {e}"))?;
                serde_json::from_str(&data).map_err(|e| format!("JSON parse failed: {e}"))?
            }
        },
        "json_stringify" => {
            let ([data], [indent]) = args.take(["data"], ["indent"])?;
            let indent = match indent {
                None => Some("  ".to_string()),
                Some(Value::Null) => None,
                Some(Value::String(unit)) => Some(unit),
                Some(spaces) => Some(" ".repeat(number("indent", &spaces)?.clamp(0.0, 100.0) as usize)),
            };
            let mut out = String::new();
            write_json(&data, indent.as_deref(), 0, &mut out);
            out.into()
        }
        "dict_get_path" => {
            let ([data, path], [default]) = args.take(["data", "path"], ["default"])?;
            let path = text("path", path)?;
            let found = path.split('.').try_fold(&data, |current, key| current.as_object()?.get(key));
            found.cloned().unwrap_or(default.unwrap_or_default())
        }
        "dict_merge" => {
            let ([dicts], []) = args.take(["dicts"], [])?;
            let mut merged = Map::new();
            for dict in list("dicts", dicts)? {
                if let Value::Object(dict) = dict {
                    merged.extend(dict);
                }
            }
            merged.into()
        }
        "dict_filter" => {
            let ([data, keys], []) = args.take(["data", "keys"], [])?;
            let keys = list("keys", keys)?;
            let kept = dict("data", data)?.into_iter().filter(|(key, _)| keys.iter().any(|k| k == key));
            Value::Object(kept.collect())
        }
        "dict_set_path" => {
            let ([data, path, value], []) = args.take(["data", "path", "value"], [])?;
            set_path(dict("data", data)?, &text("path", path)?, value)?
        }
        "string_format" => {
            let ([template], []) = args.take_required(["template"])?;
            let formatted = format::format(&text("template", template)?, &args.params);
            formatted.map_err(|e| format!("String format failed: {e}"))?.into()
        }
        "string_replace" => {
            let ([subject, old, new], []) = args.take(["text", "old", "new"], [])?;
            text("text", subject)?.replace(&text("old", old)?, &text("new", new)?).into()
        }
        "string_concat" => {
            let ([strings], []) = args.take(["strings"], [])?;
            texts(strings)?.concat().into()
        }
        "string_join" => {
            let ([separator, strings], []) = args.take(["separator", "strings"], [])?;
            texts(strings)?.join(&text("separator", separator)?).into()
        }
        "string_split" => {
            let ([subject, separator], []) = args.take(["text", "separator"], [])?;
            let subject = text("text", subject)?;
            if separator.is_null() {
                return Ok(subject.split_whitespace().collect());
            }
            match text("separator", separator)?.as_str() {
                "" => return Err("empty separator".into()),
                separator => subject.split(separator).collect(),
            }
        }
        "string_to_lower" => args.only_text()?.to_lowercase().into(),
        "string_to_upper" => args.only_text()?.to_uppercase().into(),
        "string_strip" => args.only_text()?.trim().into(),
        "string_length" => {
            let length = match args.take(["text"], [])?.0 {
                [Value::Array(items)] => items.len(),
                [Value::Object(map)] => map.len(),
                [other] => text("text", other)?.chars().count(),
            };
            length.to_string().into()
        }
        "sleep" => {
            let ([seconds], []) = args.take(["seconds"], [])?;
            let duration = Duration::try_from_secs_f64(number("seconds", &seconds)?.max(0.0));
            tokio::time::sleep(duration.map_err(|e| e.to_string())?).await;
            json!({"slept": seconds})
        }
        "current_timestamp" => {
            args.take([], [])?;
            chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.6f").to_string().into()
        }
        "uuid_generate" => {
            args.take([], [])?;
            uuid::Uuid::new_v4().to_string().into()
        }
        "base64_encode" => {
            let ([data], []) = args.take(["data"], [])?;
            BASE64_STANDARD.encode(text("data", data)?).into()
        }
        "base64_decode" => {
            let ([data], []) = args.take(["data"], [])?;
            // Line breaks and other characters outside the alphabet are skipped, as in MIME.
            let digits: String =
                text("data", data)?.chars().filter(|c| c.is_ascii_alphanumeric() || "+/=".contains(*c)).collect();
            let bytes = BASE64_STANDARD.decode(digits).map_err(|e| e.to_string())?;
            String::from_utf8(bytes).map_err(|e| e.to_string())?.into()
        }
        "run_shell_command" => {
            let ([command], [timeout]) = args.take(["command"], ["timeout"])?;
            let timeout = timeout.map_or(Ok(30.0), |t| number("timeout", &t))?;
            knik_services::shell::run(&text("command", command)?, timeout as u64).await
        }
        _ => return Err(format!("function '{name}' is not registered")),
    })
}

/// The named arguments of a call, taken one function's parameters at a time.
struct Args<'a> {
    function: &'a str,
    params: Map<String, Value>,
}

type Taken<const R: usize, const O: usize> = Result<([Value; R], [Option<Value>; O]), String>;

impl Args<'_> {
    /// The values of the required and the optional parameters; an error when one is missing or another was passed.
    fn take<const R: usize, const O: usize>(&mut self, required: [&str; R], optional: [&str; O]) -> Taken<R, O> {
        let optional = optional.map(|name| self.params.remove(name));
        let (required, []) = self.take_required(required)?;
        match self.params.keys().next() {
            Some(extra) => Err(format!("{}() got an unexpected keyword argument '{extra}'", self.function)),
            None => Ok((required, optional)),
        }
    }

    /// Like `take`, leaving the other arguments where they are.
    fn take_required<const R: usize>(&mut self, names: [&str; R]) -> Taken<R, 0> {
        let missing: Vec<String> =
            names.iter().filter(|name| !self.params.contains_key(**name)).map(|name| format!("'{name}'")).collect();
        let list = match missing.as_slice() {
            [] => return Ok((names.map(|name| self.params.remove(name).unwrap_or_default()), [])),
            [name] => name.clone(),
            [names @ .., last] => format!("{} and {last}", names.join(", ")),
        };
        let plural = if missing.len() > 1 { "s" } else { "" };
        let count = missing.len();
        Err(format!("{}() missing {count} required positional argument{plural}: {list}", self.function))
    }

    fn only_text(&mut self) -> Result<String, String> {
        let ([value], []) = self.take(["text"], [])?;
        text("text", value)
    }
}

fn wrong_type(name: &str, expected: &str, value: &Value) -> String {
    let kind = match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "a dictionary",
    };
    format!("'{name}' must be {expected}, not {kind}")
}

fn text(name: &str, value: Value) -> Result<String, String> {
    if let Value::String(text) = value { Ok(text) } else { Err(wrong_type(name, "a string", &value)) }
}

fn number(name: &str, value: &Value) -> Result<f64, String> {
    value.as_f64().ok_or_else(|| wrong_type(name, "a number", value))
}

fn list(name: &str, value: Value) -> Result<Vec<Value>, String> {
    if let Value::Array(items) = value { Ok(items) } else { Err(wrong_type(name, "a list", &value)) }
}

fn dict(name: &str, value: Value) -> Result<Map<String, Value>, String> {
    if let Value::Object(map) = value { Ok(map) } else { Err(wrong_type(name, "a dictionary", &value)) }
}

fn texts(strings: Value) -> Result<Vec<String>, String> {
    list("strings", strings)?.into_iter().enumerate().map(|(i, item)| text(&format!("strings[{i}]"), item)).collect()
}

/// Set the value at a dotted path, creating the dictionaries missing on the way.
fn set_path(mut data: Map<String, Value>, path: &str, value: Value) -> Result<Value, String> {
    let keys: Vec<&str> = path.split('.').collect();
    if keys.len() > MAX_PATH {
        return Err(format!("'path' is longer than {MAX_PATH} keys"));
    }
    let (last, parents) = keys.split_last().ok_or("'path' is empty")?;
    let mut current = &mut data;
    for key in parents {
        let next = current.entry(*key).or_insert_with(|| json!({}));
        current = next.as_object_mut().ok_or_else(|| format!("'{key}' in the path is not a dictionary"))?;
    }
    current.insert(last.to_string(), value);
    Ok(data.into())
}

/// JSON as Python's `json.dumps` lays it out: `{"a": 1, "b": 2}` on one line, or a line per item with an indent.
fn write_json(value: &Value, indent: Option<&str>, level: usize, out: &mut String) {
    let line = |out: &mut String, level| {
        if let Some(indent) = indent {
            out.push('\n');
            out.push_str(&indent.repeat(level));
        }
    };
    let separate = |out: &mut String, i| {
        out.push_str(match (i, indent) {
            (0, _) => "",
            (_, None) => ", ",
            _ => ",",
        });
        line(out, level + 1);
    };
    match value {
        Value::Array(items) if !items.is_empty() => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                separate(out, i);
                write_json(item, indent, level + 1, out);
            }
            line(out, level);
            out.push(']');
        }
        Value::Object(map) if !map.is_empty() => {
            out.push('{');
            for (i, (key, item)) in map.iter().enumerate() {
                separate(out, i);
                out.push_str(&Value::from(key.as_str()).to_string());
                out.push_str(": ");
                write_json(item, indent, level + 1, out);
            }
            line(out, level);
            out.push('}');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::{NAMES, call};
    use serde_json::{Value, json};

    async fn run(name: &str, params: Value) -> Result<Value, String> {
        call(name, params.as_object().unwrap().clone()).await
    }

    #[tokio::test]
    async fn every_listed_function_is_implemented() {
        for name in NAMES {
            // An argument no function has, so that none of them runs.
            let error = run(name, json!({"nope": 1})).await.unwrap_err();
            assert!(!error.contains("is not registered"), "{name}: {error}");
        }
    }

    #[tokio::test]
    async fn functions_give_what_python_gave() {
        let cases = [
            ("json_parse", json!({"data": "{\"a\": 1}"}), json!({"a": 1})),
            ("json_parse", json!({"data": {"a": 1}}), json!({"a": 1})),
            (
                "json_stringify",
                json!({"data": {"a": [1, 2.0], "b": {}}, "indent": null}),
                json!(r#"{"a": [1, 2.0], "b": {}}"#),
            ),
            ("json_stringify", json!({"data": {"a": [1]}}), json!("{\n  \"a\": [\n    1\n  ]\n}")),
            ("dict_get_path", json!({"data": {"a": {"b": 2}}, "path": "a.b"}), json!(2)),
            ("dict_get_path", json!({"data": {"a": 1}, "path": "a.b", "default": []}), json!([])),
            ("dict_get_path", json!({"data": {}, "path": "a"}), json!(null)),
            ("dict_merge", json!({"dicts": [{"a": 1}, 5, {"a": 2, "b": 3}]}), json!({"a": 2, "b": 3})),
            ("dict_filter", json!({"data": {"a": 1, "b": 2}, "keys": ["a", "z"]}), json!({"a": 1})),
            ("dict_set_path", json!({"data": {"a": {}}, "path": "a.b.c", "value": 3}), json!({"a": {"b": {"c": 3}}})),
            ("string_format", json!({"template": "Hello {name}", "name": "Ada"}), json!("Hello Ada")),
            ("string_replace", json!({"text": "a-b", "old": "-", "new": "+"}), json!("a+b")),
            ("string_concat", json!({"strings": ["a", "b"]}), json!("ab")),
            ("string_join", json!({"separator": ", ", "strings": ["a", "b"]}), json!("a, b")),
            ("string_split", json!({"text": "a,b", "separator": ","}), json!(["a", "b"])),
            ("string_split", json!({"text": " a  b ", "separator": null}), json!(["a", "b"])),
            ("string_to_upper", json!({"text": "aé"}), json!("AÉ")),
            ("string_strip", json!({"text": "  x "}), json!("x")),
            ("string_length", json!({"text": "héllo"}), json!("5")),
            ("sleep", json!({"seconds": 0}), json!({"slept": 0})),
            ("base64_encode", json!({"data": "knik"}), json!("a25paw==")),
            ("base64_decode", json!({"data": "a25p\naw=="}), json!("knik")),
        ];
        for (name, params, expected) in cases {
            assert_eq!(run(name, params.clone()).await, Ok(expected), "{name} {params}");
        }
        assert_eq!(run("uuid_generate", json!({})).await.unwrap().as_str().unwrap().len(), 36);
    }

    #[tokio::test]
    async fn wrong_arguments_are_explained() {
        let cases = [
            (
                "string_replace",
                json!({"text": "a"}),
                "string_replace() missing 2 required positional arguments: 'old' and 'new'",
            ),
            ("sleep", json!({}), "sleep() missing 1 required positional argument: 'seconds'"),
            (
                "run_shell_command",
                json!({"command": "echo fork", "blocked_commands": []}),
                "run_shell_command() got an unexpected keyword argument 'blocked_commands'",
            ),
            ("string_to_upper", json!({"text": 5}), "'text' must be a string, not a number"),
            ("string_concat", json!({"strings": ["a", 1]}), "'strings[1]' must be a string, not a number"),
            (
                "dict_set_path",
                json!({"data": {"a": 1}, "path": "a.b", "value": 1}),
                "'a' in the path is not a dictionary",
            ),
            ("string_split", json!({"text": "a", "separator": ""}), "empty separator"),
            ("http_request", json!({"method": "patch", "url": "http://x"}), "Unsupported HTTP method: PATCH"),
        ];
        for (name, params, expected) in cases {
            assert_eq!(run(name, params).await.unwrap_err(), expected);
        }
        let deep = json!({"data": {}, "path": "a.".repeat(100_000), "value": 1});
        assert!(run("dict_set_path", deep).await.unwrap_err().contains("longer than 100 keys"));
        assert!(run("json_parse", json!({"data": "{not json"})).await.unwrap_err().starts_with("JSON parse failed: "));
    }
}
