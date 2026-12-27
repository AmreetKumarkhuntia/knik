//! The one shape of a workflow definition that the web builder, the AI tools, the services and the engine share:
//! `{"nodes": {id: node}, "connections": [{"from_id", "to_id", "condition"?}]}`, each node naming its kind in `type`.
//! Keys a node's type does not use are kept and ignored.
//!
//! Older spellings are still read: `function` for a function node's `function_name`, and merge strategies other than
//! `concat`, `overwrite` and `merge`. The canonical form, which is what is stored and run, has neither.

use knik_core::expression::{is_truthy, to_text};
use knik_core::graph::is_acyclic;
use serde_json::{Map, Value, json};

use crate::{WorkflowError, functions};

const NODE_TYPES: [&str; 6] =
    ["AIExecutionNode", "ConditionalBranchNode", "EndNode", "FlowMergeNode", "FunctionExecutionNode", "StartNode"];
const MERGE_STRATEGIES: [&str; 3] = ["concat", "overwrite", "merge"];

/// The definition in its canonical form, or what is wrong with it.
pub(crate) fn validate(definition: &Value) -> Result<Value, WorkflowError> {
    check_graph(definition)?;
    let canonical = canonical(definition)?;
    check_functions(&canonical)?;
    Ok(canonical)
}

/// The canonical form of a stored definition, or the definition as it is when its fields are not valid: reading a
/// workflow never fails, and `validate` reports what is wrong when it is saved or run.
pub(crate) fn normalize(definition: Value) -> Value {
    canonical(&definition).unwrap_or(definition)
}

fn invalid(message: impl std::fmt::Display, details: Value) -> WorkflowError {
    WorkflowError::Invalid {
        message: format!("Invalid workflow definition: {message}"),
        extra: Map::from_iter([("details".to_string(), details)]),
    }
}

/// The structure, node types and connections, and that the connections have no cycle.
fn check_graph(definition: &Value) -> Result<(), WorkflowError> {
    let plain = |message: &str| Err(invalid(message, Value::Null));
    let Some(definition) = definition.as_object() else { return plain("Definition must be a dictionary") };
    let Some(nodes) = definition.get("nodes") else { return plain("Definition must contain 'nodes' key") };
    let Some(connections) = definition.get("connections") else {
        return plain("Definition must contain 'connections' key");
    };
    let Some(nodes) = nodes.as_object() else { return plain("'nodes' must be a dictionary of node id to node") };
    let Some(connections) = connections.as_array() else { return plain("'connections' must be a list") };

    for (id, node) in nodes {
        let Some(node) = node.as_object() else {
            return Err(invalid(format!("Node {id} must be a dictionary"), json!({"node_id": id})));
        };
        let node_type = node
            .get("type")
            .filter(|t| is_truthy(t))
            .ok_or_else(|| invalid(format!("Node {id} missing required 'type' field"), json!({"node_id": id})))?;
        if !NODE_TYPES.iter().any(|known| node_type == known) {
            return Err(invalid(
                format!("Node {id} has invalid type '{}'", to_text(node_type)),
                json!({"node_id": id, "invalid_type": node_type, "valid_types": NODE_TYPES}),
            ));
        }
    }

    let mut edges = Vec::new();
    for (i, connection) in connections.iter().enumerate() {
        if !connection.is_object() {
            return Err(invalid(format!("Connection {i} must be a dictionary"), json!({"connection_index": i})));
        }
        let details = || json!({"connection": connection});
        let (from, to) = (&connection["from_id"], &connection["to_id"]);
        if !is_truthy(from) || !is_truthy(to) {
            return Err(invalid(format!("Connection {i} missing 'from_id' or 'to_id'"), details()));
        }
        let node = |id: &Value| nodes.get_key_value(id.as_str()?).map(|(id, _)| id.as_str());
        let unknown = |id| invalid(format!("Connection {i} references non-existent node '{}'", to_text(id)), details());
        edges.push((node(from).ok_or_else(|| unknown(from))?, node(to).ok_or_else(|| unknown(to))?));
    }
    if !is_acyclic(nodes.keys().map(String::as_str), &edges) {
        let message = "Workflow definition contains cycles - DAG must be acyclic";
        return Err(invalid(message, json!({"connections": connections})));
    }
    Ok(())
}

/// Check every field and rewrite older spellings.
fn canonical(definition: &Value) -> Result<Value, WorkflowError> {
    let mut definition = definition.clone();
    let nodes = definition.get_mut("nodes").and_then(Value::as_object_mut);
    for (id, node) in nodes.ok_or_else(|| invalid("Definition must contain 'nodes' key", Value::Null))? {
        let checked = node.as_object_mut().ok_or(Problem { field: None, message: "must be a dictionary" });
        checked.and_then(canonical_node).map_err(|p| p.report(format!("Node {id}"), json!({"node_id": id})))?;
    }
    let connections = definition.get("connections").and_then(Value::as_array);
    let connections = connections.ok_or_else(|| invalid("Definition must contain 'connections' key", Value::Null))?;
    for (i, connection) in connections.iter().enumerate() {
        let checked = connection.as_object().ok_or(Problem { field: None, message: "must be a dictionary" });
        checked
            .and_then(check_connection)
            .map_err(|p| p.report(format!("Connection {i}"), json!({"connection_index": i})))?;
    }
    Ok(definition)
}

fn check_functions(definition: &Value) -> Result<(), WorkflowError> {
    for (id, node) in definition["nodes"].as_object().into_iter().flatten() {
        let name = node["function_name"].as_str().unwrap_or_default();
        if node["type"] == "FunctionExecutionNode" && !is_truthy(&node["code"]) && !functions::NAMES.contains(&name) {
            let mut available = functions::NAMES.to_vec();
            available.sort_unstable();
            return Err(invalid(
                format!("Node {id} calls unknown function '{name}'"),
                json!({"node_id": id, "function_name": name, "available_functions": available}),
            ));
        }
    }
    Ok(())
}

/// What is wrong with a node or connection, or with one field of it.
struct Problem {
    field: Option<&'static str>,
    message: &'static str,
}

impl Problem {
    fn report(self, subject: String, mut details: Value) -> WorkflowError {
        match self.field {
            Some(field) => {
                details["field"] = field.into();
                invalid(format!("{subject} field '{field}': {}", self.message), details)
            }
            None => invalid(format!("{subject}: {}", self.message), details),
        }
    }
}

fn canonical_node(node: &mut Map<String, Value>) -> Result<(), Problem> {
    match node.get("type").and_then(Value::as_str) {
        Some("FunctionExecutionNode") => {
            if let Some(legacy) = node.shift_remove("function")
                && !node.get("function_name").is_some_and(is_truthy)
            {
                node.insert("function_name".into(), legacy);
            }
            text(node, "function_name", true)?;
            if !matches!(node.get("params"), None | Some(Value::Null | Value::Object(_))) {
                return Err(Problem { field: Some("params"), message: "Input should be a valid dictionary" });
            }
            text(node, "code", true)?;
            if !["code", "function_name"].iter().any(|key| node.get(*key).is_some_and(is_truthy)) {
                let message = "a FunctionExecutionNode needs a function_name or code";
                return Err(Problem { field: None, message });
            }
        }
        Some("AIExecutionNode") => {
            text(node, "prompt", false)?;
            text(node, "model", true)?;
            text(node, "provider", true)?;
            if let Some(temperature) = node.get_mut("temperature") {
                *temperature = number(temperature).map_err(|m| Problem { field: Some("temperature"), message: m })?;
            }
            if let Some(use_tools) = node.get_mut("use_tools") {
                *use_tools = boolean(use_tools).map_err(|m| Problem { field: Some("use_tools"), message: m })?;
            }
        }
        Some("ConditionalBranchNode") => text(node, "condition", false)?,
        Some("FlowMergeNode") => {
            // A strategy the merge node did not know always ran as 'merge', so that is what it means.
            if let Some(strategy) = node.get_mut("merge_strategy")
                && !MERGE_STRATEGIES.iter().any(|known| strategy == known)
            {
                *strategy = "merge".into();
            }
        }
        Some("StartNode" | "EndNode") => text(node, "label", true)?,
        _ => return Err(Problem { field: Some("type"), message: "unknown node type" }),
    }
    Ok(())
}

fn check_connection(connection: &Map<String, Value>) -> Result<(), Problem> {
    text(connection, "from_id", false)?;
    text(connection, "to_id", false)?;
    text(connection, "condition", true)
}

/// Fails when the field is there and not a string.
fn text(object: &Map<String, Value>, field: &'static str, nullable: bool) -> Result<(), Problem> {
    match object.get(field) {
        None | Some(Value::String(_)) => Ok(()),
        Some(Value::Null) if nullable => Ok(()),
        Some(_) => Err(Problem { field: Some(field), message: "Input should be a valid string" }),
    }
}

/// A number, or the one a string or bool stands for.
fn number(value: &Value) -> Result<Value, &'static str> {
    match value {
        Value::Null | Value::Number(_) => Ok(value.clone()),
        Value::Bool(b) => Ok(f64::from(*b).into()),
        Value::String(s) => match s.trim().parse::<f64>() {
            Ok(number) if number.is_finite() => Ok(number.into()),
            _ => Err("Input should be a valid number, unable to parse string as a number"),
        },
        _ => Err("Input should be a valid number"),
    }
}

/// A bool, or the one a word, 0 or 1 stands for.
fn boolean(value: &Value) -> Result<Value, &'static str> {
    const UNCLEAR: &str = "Input should be a valid boolean, unable to interpret input";
    match value {
        Value::Null | Value::Bool(_) => Ok(value.clone()),
        Value::Number(n) => match n.as_f64() {
            Some(0.0) => Ok(false.into()),
            Some(1.0) => Ok(true.into()),
            _ => Err(UNCLEAR),
        },
        Value::String(s) => match s.to_lowercase().as_str() {
            "0" | "off" | "f" | "false" | "n" | "no" => Ok(false.into()),
            "1" | "on" | "t" | "true" | "y" | "yes" => Ok(true.into()),
            _ => Err(UNCLEAR),
        },
        _ => Err("Input should be a valid boolean"),
    }
}

#[cfg(test)]
mod tests {
    use super::{normalize, validate};
    use crate::functions;
    use serde_json::{Value, json};

    fn node(node: Value) -> Value {
        json!({"nodes": {"a": node}, "connections": []})
    }

    /// The error as the tools show it.
    fn error(definition: Value) -> Value {
        validate(&definition).unwrap_err().to_value()
    }

    #[test]
    fn a_definition_from_the_web_builder_is_already_canonical() {
        let definition = json!({
            "nodes": {
                "start": {"type": "StartNode", "label": "Start"},
                "shout": {"type": "FunctionExecutionNode", "function_name": "string_to_upper", "params": {"text": "x"}},
                "check": {"type": "ConditionalBranchNode", "condition": "True"},
                "ai": {"type": "AIExecutionNode", "prompt": "Hi", "model": "", "temperature": 0.2, "use_tools": false,
                       "agentName": "AI Agent", "maxTokens": 2048},
                "code": {"type": "FunctionExecutionNode", "function_name": "custom", "code": "output = 1"},
                "merge": {"type": "FlowMergeNode", "merge_strategy": "overwrite"},
            },
            "connections": [
                {"from_id": "start", "to_id": "check"},
                {"from_id": "check", "to_id": "ai", "condition": "true"},
                {"from_id": "ai", "to_id": "merge", "id": "edge-1"},
            ],
            "canvas": {"zoom": 1},
        });
        assert_eq!(validate(&definition).unwrap(), definition);
        assert_eq!(normalize(definition.clone()), definition);
    }

    #[test]
    fn older_spellings_are_rewritten() {
        let legacy = json!({"nodes": {
            "wait": {"type": "FunctionExecutionNode", "function": "sleep", "params": {"seconds": 1}, "label": "Pause"},
            "both": {"type": "FunctionExecutionNode", "function": "sleep", "function_name": "uuid_generate"},
            "union": {"type": "FlowMergeNode", "merge_strategy": "union"},
            "flat": {"type": "FlowMergeNode"},
            "ai": {"type": "AIExecutionNode", "temperature": "0.5", "use_tools": "yes"},
            "unknown": {"type": "FunctionExecutionNode", "function": "teleport"},
        }, "connections": []});
        let canonical = json!({"nodes": {
            "wait": {"type": "FunctionExecutionNode", "function_name": "sleep", "params": {"seconds": 1}, "label": "Pause"},
            "both": {"type": "FunctionExecutionNode", "function_name": "uuid_generate"},
            "union": {"type": "FlowMergeNode", "merge_strategy": "merge"},
            "flat": {"type": "FlowMergeNode"},
            "ai": {"type": "AIExecutionNode", "temperature": 0.5, "use_tools": true},
            "unknown": {"type": "FunctionExecutionNode", "function_name": "teleport"},
        }, "connections": []});
        assert_eq!(normalize(legacy), canonical);
        assert_eq!(normalize(canonical.clone()), canonical);
    }

    #[test]
    fn a_definition_that_does_not_parse_is_read_as_it_is() {
        for broken in [json!(null), json!({"nodes": {}}), node(json!({"type": "Teleport"})), node(json!(5))] {
            assert_eq!(normalize(broken.clone()), broken);
        }
    }

    #[test]
    fn structure_errors_come_in_order_with_their_details() {
        let text = |definition| error(definition)["error"].as_str().unwrap().to_string();
        assert_eq!(text(json!([])), "Invalid workflow definition: Definition must be a dictionary");
        assert_eq!(
            error(json!({"nodes": {}})),
            json!({"error": "Invalid workflow definition: Definition must contain 'connections' key", "details": null})
        );
        assert!(
            text(json!({"nodes": [], "connections": []})).ends_with("'nodes' must be a dictionary of node id to node")
        );
        assert!(text(json!({"nodes": {}, "connections": {}})).ends_with("'connections' must be a list"));
        assert!(text(node(json!({}))).ends_with("Node a missing required 'type' field"));
        let unknown = error(node(json!({"type": "Teleport"})));
        assert_eq!(unknown["error"], "Invalid workflow definition: Node a has invalid type 'Teleport'");
        assert_eq!(unknown["details"]["invalid_type"], "Teleport");

        let connected = |connections| {
            let nodes = json!({"a": {"type": "StartNode"}, "b": {"type": "EndNode"}});
            json!({"nodes": nodes, "connections": connections})
        };
        assert!(text(connected(json!([{"from_id": "a"}]))).ends_with("Connection 0 missing 'from_id' or 'to_id'"));
        assert!(
            text(connected(json!([{"from_id": "a", "to_id": "z"}])))
                .ends_with("Connection 0 references non-existent node 'z'")
        );
        assert!(
            text(connected(json!([{"from_id": "a", "to_id": "b"}, {"from_id": "b", "to_id": "a"}])))
                .ends_with("Workflow definition contains cycles - DAG must be acyclic")
        );
        assert_eq!(
            error(connected(json!([{"from_id": "a", "to_id": "b", "condition": true}]))),
            json!({
                "error": "Invalid workflow definition: Connection 0 field 'condition': Input should be a valid string",
                "details": {"connection_index": 0, "field": "condition"},
            })
        );
    }

    #[test]
    fn field_errors_name_the_node_and_the_field() {
        let cases = [
            (
                json!({"type": "FunctionExecutionNode", "params": {}}),
                "a: a FunctionExecutionNode needs a function_name or code",
            ),
            (
                json!({"type": "FunctionExecutionNode", "function_name": "sleep", "params": [1]}),
                "a field 'params': Input should be a valid dictionary",
            ),
            (
                json!({"type": "AIExecutionNode", "temperature": "warm"}),
                "a field 'temperature': Input should be a valid number, unable to parse string as a number",
            ),
            (json!({"type": "AIExecutionNode", "prompt": null}), "a field 'prompt': Input should be a valid string"),
        ];
        for (broken, message) in cases {
            assert_eq!(error(node(broken))["error"], format!("Invalid workflow definition: Node {message}"));
        }

        let mut available = functions::NAMES.to_vec();
        available.sort();
        assert_eq!(
            error(node(json!({"type": "FunctionExecutionNode", "function": "teleport"}))),
            json!({
                "error": "Invalid workflow definition: Node a calls unknown function 'teleport'",
                "details": {"node_id": "a", "function_name": "teleport", "available_functions": available},
            })
        );
    }
}
