//! The console's own commands. Each returns the text to print.

use knik_ai::ChatRequest;
use knik_core::config::Config;
use knik_services::tts::Speaker;
use knik_workflows::{Scheduler, WorkflowError, workflow_service};
use serde_json::{Map, Value};
use tracing::{error, info};

use crate::Console;

const HELP_MESSAGE: &str = "Shared commands:

  /new - Start a fresh conversation
  /resume [id|#number] - Resume a previous conversation
  /sessions [page] - List recent conversations
  /model [name] - Show current or switch AI model
  /provider [name] - Show current or switch AI provider
  /status - Show current configuration
  /help - Show this message

Console commands:

  /exit, /quit - Exit the application
  /clear - Clear conversation history
  /history - Show conversation history
  /voice <name> - Change voice
  /toggle-voice - Enable/disable voice output
  /tools - Show available MCP tools
  /agent <query> - Execute query using agent
  /debug [on|off] - Toggle debug mode
  /workflow list|run <id> - Manage workflows
";

impl Console {
    /// The reply to a console-only command.
    pub(crate) async fn run_own(&mut self, name: &str, args: &str) -> String {
        match name {
            "help" => HELP_MESSAGE.into(),
            "exit" | "quit" => {
                self.running = false;
                "Goodbye! 👋".into()
            }
            "clear" => {
                self.history.clear();
                "Conversation history cleared! 🗑️".into()
            }
            "history" => self.history.show(),
            "voice" => voice(&mut self.config, self.speaker.as_deref(), args),
            "toggle-voice" => self.toggle_voice(),
            "tools" => tools(&knik_tools::all_definitions()),
            "agent" => self.agent(args).await,
            "debug" => debug(&mut self.debug, args),
            "workflow" => workflow(args).await,
            _ => format!(
                "Unknown command: {name}. Available: exit, quit, clear, history, voice, toggle-voice, tools, agent, \
                 debug, workflow"
            ),
        }
    }

    fn toggle_voice(&mut self) -> String {
        self.config.enable_voice_output = !self.config.enable_voice_output;
        self.start_speaker();
        format!("Voice output {} 🔊", enabled(self.config.enable_voice_output))
    }

    async fn agent(&self, query: &str) -> String {
        if query.is_empty() {
            return "Usage: /agent <your query>".into();
        }
        let request = ChatRequest {
            prompt: query.into(),
            max_tokens: self.config.max_tokens,
            temperature: Some(self.config.temperature),
            ..Default::default()
        };
        match self.session.client.chat(request).await {
            Ok(reply) => format!("\n{}", reply.text),
            Err(e) => {
                error!("/agent failed: {e:#}");
                format!("Chat error: {e:#}")
            }
        }
    }
}

fn enabled(on: bool) -> &'static str {
    if on { "enabled" } else { "disabled" }
}

fn voice(config: &mut Config, speaker: Option<&Speaker>, name: &str) -> String {
    if name.is_empty() {
        return format!("Current voice: {}\nUsage: /voice <name>", config.voice_name);
    }
    if let Err(e) = Config::coerce("voice_name", &name.into()) {
        return format!("Failed to change voice: {e}");
    }
    config.voice_name = name.into();
    if let Some(speaker) = speaker {
        speaker.set_voice(name);
    }
    format!("Voice changed to: {name} 🎙️")
}

fn tools(definitions: &[Value]) -> String {
    let mut text = format!("\n🛠️  Available MCP Tools ({} tools):\n", definitions.len());
    for tool in definitions {
        let field = |name: &str| tool[name].as_str().unwrap_or_default();
        text += &format!("\n  • {}\n    {}\n", field("name"), field("description"));
    }
    text
}

fn debug(on: &mut bool, args: &str) -> String {
    let symbol = |on: bool| if on { "🐛" } else { "🔇" };
    match args.to_lowercase().as_str() {
        "" => {
            return format!(
                "{} Debug mode: {}\n\nDebug mode shows:\n  • Verbose logging\n  • Token counts\n  • API call details\n  \
                 • Processing times\n  • Tool execution details\n\nUsage: /debug <on|off|toggle>",
                symbol(*on),
                enabled(*on)
            );
        }
        "on" | "enable" | "true" | "1" => *on = true,
        "off" | "disable" | "false" | "0" => *on = false,
        "toggle" => *on = !*on,
        _ => return "❌ Invalid argument. Use: /debug <on|off|toggle>".into(),
    }
    format!("✓ Debug mode {} {}", enabled(*on), symbol(*on))
}

async fn workflow(args: &str) -> String {
    let (action, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
    match action.to_lowercase().as_str() {
        "" => "Usage: /workflow list OR /workflow run <id> [inputs_json]".into(),
        "list" => list_workflows().await,
        "run" => {
            let rest = rest.trim_start();
            let (id, inputs) = rest.split_once(char::is_whitespace).unwrap_or((rest, "{}"));
            if id.is_empty() {
                return "Error: Must provide workflow ID (e.g., /workflow run test_workflow)".into();
            }
            match serde_json::from_str(inputs) {
                Ok(inputs) => run_workflow(id, inputs).await,
                Err(_) => "Error: Inputs must be valid JSON.".into(),
            }
        }
        action => format!("Unknown workflow action: {action}. Use 'list' or 'run'."),
    }
}

async fn list_workflows() -> String {
    let workflows = match workflow_service::list().await {
        Ok(workflows) if workflows.is_empty() => return "No workflows found in database.".into(),
        Ok(workflows) => workflows,
        Err(e) => {
            error!("Error listing workflows: {e}");
            return format!("Database error listing workflows: {e}");
        }
    };
    let mut text = format!("Found {} runtime workflows:", workflows.len());
    for workflow in workflows {
        text += &format!("\n- ID: {} | Name: {}", workflow.id, workflow.name);
        if let Some(description) = workflow.description.filter(|text| !text.is_empty()) {
            text += &format!("\n  Description: {description}");
        }
    }
    text
}

async fn run_workflow(id: &str, inputs: Map<String, Value>) -> String {
    info!("Running workflow manually: {id} with inputs: {inputs:?}");
    match Scheduler::new(knik_tools::workflow_client_factory()).run(id, inputs).await {
        Ok(outputs) => format!("Workflow {id} completed successfully.\nResult: {:#}", Value::Object(outputs)),
        // An unknown id, or a definition the engine rejects.
        Err(e @ (WorkflowError::NotFound { .. } | WorkflowError::Invalid { .. })) => format!("Workflow error: {e}"),
        Err(e) => {
            error!("Error running workflow: {e}");
            format!("Execution error: {e}")
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn debug_mode_is_shown_and_switched() {
        let mut on = false;
        assert!(debug(&mut on, "").starts_with("🔇 Debug mode: disabled\n\nDebug mode shows:\n  • Verbose logging\n"));
        assert_eq!(debug(&mut on, "ON"), "✓ Debug mode enabled 🐛");
        assert_eq!(debug(&mut on, "toggle"), "✓ Debug mode disabled 🔇");
        assert_eq!(debug(&mut on, "maybe"), "❌ Invalid argument. Use: /debug <on|off|toggle>");
        assert!(!on);
    }

    #[test]
    fn only_a_known_voice_is_taken() {
        let mut config = Config::from_env();
        config.voice_name = "af_heart".into();
        assert_eq!(voice(&mut config, None, ""), "Current voice: af_heart\nUsage: /voice <name>");
        assert!(voice(&mut config, None, "hal").starts_with("Failed to change voice: voice_name must be one of "));
        assert_eq!(voice(&mut config, None, "am_adam"), "Voice changed to: am_adam 🎙️");
        assert_eq!(config.voice_name, "am_adam");
    }

    #[test]
    fn tools_are_listed_with_their_descriptions() {
        let definitions = [json!({"name": "a", "description": "Does a"}), json!({"name": "b", "description": "b"})];
        let expected = "\n🛠️  Available MCP Tools (2 tools):\n\n  • a\n    Does a\n\n  • b\n    b\n";
        assert_eq!(tools(&definitions), expected);
    }

    #[tokio::test]
    async fn workflow_arguments_are_checked_before_anything_runs() {
        assert_eq!(workflow("").await, "Usage: /workflow list OR /workflow run <id> [inputs_json]");
        assert_eq!(workflow("Delete x").await, "Unknown workflow action: delete. Use 'list' or 'run'.");
        assert!(workflow("run").await.starts_with("Error: Must provide workflow ID"));
        assert_eq!(workflow("run w {broken").await, "Error: Inputs must be valid JSON.");
    }
}
