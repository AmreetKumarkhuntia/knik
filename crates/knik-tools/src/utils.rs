//! Arithmetic, the clock and other small helpers.

use async_trait::async_trait;
use chrono::Local;
use knik_core::expression;
use knik_core::timezone::Zone;
use serde_json::{Map, Value, json};

use crate::args::Args;
use crate::consent::repr;
use crate::registry::{ToolGroup, no_implementation};

pub struct UtilsTools;

#[async_trait]
impl ToolGroup for UtilsTools {
    fn name(&self) -> &'static str {
        "utils"
    }

    fn needs_consent(&self) -> bool {
        false
    }

    fn definitions(&self) -> Vec<Value> {
        definitions()
    }

    async fn execute(&self, tool: &str, args: Args) -> Value {
        match tool {
            "calculate" => match expression::evaluate(args.text("expression"), &Map::new()) {
                Ok(result) => show(result, args.int("precision")).into(),
                Err(e) => format!("Error: {e}").into(),
            },
            "get_current_time" => current_time(args.text("timezone")).into(),
            "get_current_date" => Local::now().format("%Y-%m-%d").to_string().into(),
            "reverse_string" => args.text("text").chars().rev().collect::<String>().into(),
            _ => no_implementation(tool),
        }
    }
}

/// The result of a calculation, with a fraction rounded to `precision` places unless that is negative.
fn show(result: Value, precision: i64) -> String {
    match result {
        Value::String(text) => text,
        Value::Number(number) if number.is_f64() && precision >= 0 => {
            // No f64 has more decimal places than this.
            let places = precision.min(1074) as usize;
            let rounded = number.as_f64().and_then(|n| format!("{n:.places$}").parse::<f64>().ok());
            repr(&json!(rounded))
        }
        other => repr(&other),
    }
}

fn current_time(timezone: &str) -> String {
    const FORMAT: &str = "%Y-%m-%d %H:%M:%S";
    if timezone.eq_ignore_ascii_case("local") {
        return Local::now().format(FORMAT).to_string();
    }
    match Zone::parse(timezone) {
        Ok(zone) => zone.now().format(FORMAT).to_string(),
        Err(e) => format!("Error: {e}"),
    }
}

fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "calculate",
            "description": "Safely evaluate mathematical expressions. Supports basic operations (+, -, *, /, **, %), and functions like sqrt, sin, cos, log, etc. Use precision=-1 for no rounding, or specify decimal places.",
            "parameters": {
                "type": "object",
                "properties": {
                    "expression": {
                        "type": "string",
                        "description": "Mathematical expression to evaluate (e.g., '2 + 2', 'sqrt(16)', 'sin(pi/2)')",
                    },
                    "precision": {
                        "type": "integer",
                        "description": "Decimal precision for result (default: -1 for no rounding)",
                        "default": -1,
                    },
                },
                "required": ["expression"],
            },
        }),
        json!({
            "name": "get_current_time",
            "description": "Get the current time",
            "parameters": {
                "type": "object",
                "properties": {"timezone": {"type": "string", "description": "Timezone (default: 'local')", "default": "local"}},
            },
        }),
        json!({
            "name": "get_current_date",
            "description": "Get the current date",
            "parameters": {"type": "object", "properties": {}},
        }),
        json!({
            "name": "reverse_string",
            "description": "Reverse a string",
            "parameters": {
                "type": "object",
                "properties": {"text": {"type": "string", "description": "String to reverse"}},
                "required": ["text"],
            },
        }),
    ]
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDateTime;

    use super::*;

    #[test]
    fn shows_results_like_python() {
        for (result, precision, expected) in [
            (json!(4), -1, "4"),
            (json!(4), 2, "4"),
            (json!(4.0), -1, "4.0"),
            (json!(10.0 / 3.0), -1, "3.3333333333333335"),
            (json!(10.0 / 3.0), 2, "3.33"),
            (json!(10.0 / 3.0), 0, "3.0"),
            (json!(2.5), 0, "2.0"),
            (json!(0.1), i64::MAX, "0.1"),
            (json!(true), -1, "True"),
            (json!([1, "a"]), -1, "[1, 'a']"),
        ] {
            assert_eq!(show(result, precision), expected);
        }
    }

    #[test]
    fn tells_the_time_where_asked() {
        let at = |timezone| NaiveDateTime::parse_from_str(&current_time(timezone), "%Y-%m-%d %H:%M:%S").unwrap();
        assert_eq!((at("GMT+5:00") - at("UTC")).num_minutes(), 300);
        assert!((at("local") - Local::now().naive_local()).num_seconds().abs() < 5);
        assert!(current_time("Not/AZone").starts_with("Error: Invalid timezone: 'Not/AZone'"));
    }
}
