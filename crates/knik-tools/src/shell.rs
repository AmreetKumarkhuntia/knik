//! Running shell commands.

use async_trait::async_trait;
use knik_services::shell;
use serde_json::{Value, json};
use tracing::warn;

use crate::args::Args;
use crate::registry::ToolGroup;

pub struct ShellTools;

#[async_trait]
impl ToolGroup for ShellTools {
    fn name(&self) -> &'static str {
        "shell"
    }

    fn needs_consent(&self) -> bool {
        true
    }

    fn definitions(&self) -> Vec<Value> {
        definitions()
    }

    async fn execute(&self, _tool: &str, args: Args) -> Value {
        describe(&shell::run(args.text("command"), args.amount("timeout")).await).into()
    }
}

/// What the model reads for a result of `shell::run`.
fn describe(result: &Value) -> String {
    let text = |field: &str| result[field].as_str().unwrap_or_default();
    if let Some(error) = result.get("error") {
        return format!("Error: {}", error.as_str().unwrap_or_default());
    }
    let code = &result["return_code"];
    if code.as_i64() == Some(0) {
        let output = text("result");
        return if output.is_empty() { "Command executed successfully (no output)".into() } else { output.into() };
    }
    warn!("Command failed with exit code {code} with error: {}", text("stderr").trim());
    let mut shown = format!("Exit code: {code}\n");
    if !text("stderr").is_empty() {
        shown += &format!("Error: {}\n", text("stderr"));
    }
    if !text("result").is_empty() {
        shown += &format!("Output: {}", text("result"));
    }
    shown.trim().to_string()
}

fn definitions() -> Vec<Value> {
    vec![json!({
        "name": "run_shell_command",
        "description": "Execute shell commands on the user's local machine. The LLM can use this tool to run system operations, file operations, git commands, and other shell-level tasks directly within the user's environment.",
        "parameters": {
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "The shell command to execute (e.g., 'ls -la', 'git status', 'pwd').",
                },
                "timeout": {
                    "type": "integer",
                    "description": "Maximum time (in seconds) to allow the command to run. Default is 10 seconds, maximum allowed is 30 seconds.",
                    "default": 10,
                },
            },
            "required": ["command"],
        },
    })]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_results() {
        for (result, expected) in [
            (json!({"result": "hi", "stderr": "warning", "return_code": 0}), "hi"),
            (json!({"result": "", "stderr": "", "return_code": 0}), "Command executed successfully (no output)"),
            (json!({"error": "Command timed out after 10s: x"}), "Error: Command timed out after 10s: x"),
            (json!({"result": "some", "stderr": "bad", "return_code": 2}), "Exit code: 2\nError: bad\nOutput: some"),
            (json!({"result": "", "stderr": "bad", "return_code": 127}), "Exit code: 127\nError: bad"),
            (json!({"result": "", "stderr": "", "return_code": 1}), "Exit code: 1"),
        ] {
            assert_eq!(describe(&result), expected);
        }
    }
}
