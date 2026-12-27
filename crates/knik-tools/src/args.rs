//! The arguments of a tool call, checked against the tool's JSON Schema.

use serde_json::{Map, Value};

/// The declared arguments, in the schema's order, as their declared types; "5" is accepted for 5. Undeclared ones are
/// dropped. The error lists every problem.
pub fn check(schema: &Value, mut args: Map<String, Value>) -> Result<Map<String, Value>, String> {
    let mut checked = Map::new();
    let mut problems = Vec::new();
    for (name, property) in schema["properties"].as_object().into_iter().flatten() {
        let required = schema["required"].as_array().is_some_and(|names| names.iter().any(|n| n == name));
        match args.remove(name) {
            None if required => problems.push(format!("{name}: Field required")),
            None => {}
            Some(Value::Null) if !required => {
                checked.insert(name.clone(), Value::Null);
            }
            Some(value) => {
                let kind = property["type"].as_str().unwrap_or_default();
                match coerce(value, kind) {
                    Some(value) => {
                        checked.insert(name.clone(), value);
                    }
                    None => problems.push(format!("{name}: Input should be a valid {kind}")),
                }
            }
        }
    }
    if problems.is_empty() { Ok(checked) } else { Err(problems.join("; ")) }
}

fn coerce(value: Value, kind: &str) -> Option<Value> {
    match kind {
        "string" => value.is_string().then_some(value),
        "integer" => integer(&value).map(Value::from),
        "boolean" => boolean(&value).map(Value::from),
        "object" => value.is_object().then_some(value),
        _ => Some(value),
    }
}

fn integer(value: &Value) -> Option<i64> {
    // Whole numbers only, within the range where an f64 still tells neighbours apart.
    let whole = |n: f64| (n.fract() == 0.0 && n.abs() < 9e15).then_some(n as i64);
    match value {
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Number(n) => n.as_i64().or_else(|| whole(n.as_f64()?)),
        Value::String(text) => {
            let text = text.trim();
            text.parse().ok().or_else(|| whole(text.parse().ok()?))
        }
        _ => None,
    }
}

fn boolean(value: &Value) -> Option<bool> {
    let text = match value {
        Value::Bool(b) => return Some(*b),
        Value::Number(n) if n.as_f64() == Some(1.0) => return Some(true),
        Value::Number(n) if n.as_f64() == Some(0.0) => return Some(false),
        Value::String(text) => text.to_lowercase(),
        _ => return None,
    };
    match text.as_str() {
        "true" | "t" | "yes" | "y" | "on" | "1" => Some(true),
        "false" | "f" | "no" | "n" | "off" | "0" => Some(false),
        _ => None,
    }
}

/// Checked arguments, with the schema's default in place of each absent or null one.
pub struct Args(Map<String, Value>);

impl Args {
    pub fn new(schema: &Value, mut checked: Map<String, Value>) -> Self {
        for (name, property) in schema["properties"].as_object().into_iter().flatten() {
            if checked.get(name).is_none_or(Value::is_null) {
                checked.insert(name.clone(), property["default"].clone());
            }
        }
        Args(checked)
    }

    pub fn value(&self, name: &str) -> &Value {
        self.0.get(name).unwrap_or(&Value::Null)
    }

    pub fn text(&self, name: &str) -> &str {
        self.value(name).as_str().unwrap_or_default()
    }

    /// For an argument where empty means "not given".
    pub fn non_empty(&self, name: &str) -> Option<&str> {
        Some(self.text(name)).filter(|text| !text.is_empty())
    }

    pub fn int(&self, name: &str) -> i64 {
        self.value(name).as_i64().unwrap_or_default()
    }

    /// For an argument where 0 means "not given".
    pub fn non_zero(&self, name: &str) -> Option<i64> {
        Some(self.int(name)).filter(|n| *n != 0)
    }

    /// For a count or a duration: a negative one is 0.
    pub fn amount(&self, name: &str) -> u64 {
        self.int(name).max(0) as u64
    }

    pub fn flag(&self, name: &str) -> bool {
        self.value(name).as_bool().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "properties": {
                "name": {"type": "string"},
                "count": {"type": "integer", "default": 7},
                "loud": {"type": "boolean", "default": true},
                "extra": {"type": "object"},
            },
            "required": ["name"],
        })
    }

    fn checked(args: Value) -> Result<Value, String> {
        check(&schema(), args.as_object().unwrap().clone()).map(Value::Object)
    }

    #[test]
    fn coerces_the_simple_cases() {
        for (count, expected) in [(json!("5"), 5), (json!(" -5.0 "), -5), (json!(5.0), 5), (json!(true), 1)] {
            assert_eq!(checked(json!({"name": "x", "count": count})).unwrap()["count"], expected);
        }
        for (loud, expected) in [(json!("Yes"), true), (json!("off"), false), (json!(0), false), (json!(1.0), true)] {
            assert_eq!(checked(json!({"name": "x", "loud": loud})).unwrap()["loud"], expected);
        }
        assert_eq!(checked(json!({"other": 1, "count": null, "name": "x"})), Ok(json!({"name": "x", "count": null})));
    }

    #[test]
    fn names_every_problem() {
        let problems = checked(json!({"count": 5.5, "loud": "maybe", "extra": [1]})).unwrap_err();
        assert_eq!(
            problems,
            "name: Field required; count: Input should be a valid integer; loud: Input should be a valid boolean; \
             extra: Input should be a valid object"
        );
        assert_eq!(checked(json!({"name": 5})).unwrap_err(), "name: Input should be a valid string");
        assert_eq!(checked(json!({"name": null})).unwrap_err(), "name: Input should be a valid string");
        for count in [json!("many"), json!(1e300), json!(u64::MAX), json!("inf"), json!([5])] {
            assert!(checked(json!({"name": "x", "count": count})).is_err());
        }
    }

    #[test]
    fn absent_and_null_arguments_take_the_default() {
        for given in [json!({"name": "x"}), json!({"name": "x", "count": null, "loud": null})] {
            let args = Args::new(&schema(), given.as_object().unwrap().clone());
            assert_eq!((args.text("name"), args.int("count"), args.flag("loud")), ("x", 7, true));
            assert!(args.value("extra").is_null());
        }
    }
}
