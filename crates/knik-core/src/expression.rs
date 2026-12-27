//! A small, safe evaluator for the Python-style expressions in workflow conditions and the `calculate` tool.

use serde_json::{Map, Value};

/// The value of `expression`, with `variables` as its names. An error message when it is not valid.
#[allow(unused_variables)]
pub fn evaluate(expression: &str, variables: &Map<String, Value>) -> Result<Value, String> {
    todo!()
}
