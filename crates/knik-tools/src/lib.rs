//! The tools the AI can call, and the consent gate in front of the ones that act on the user's machine.

mod args;
mod browser;
pub mod consent;
mod cron;
mod file;
mod registry;
mod shell;
mod text;
mod utils;
mod workflow;

use std::collections::HashSet;
use std::sync::Arc;

use knik_ai::{AiClient, ToolProvider};
use knik_workflows::AiClientFactory;
use serde_json::Value;

pub use registry::{ToolRegistry, cleanup_all};

use consent::ConsentGate;
use registry::ToolGroup;

/// A new instance of every tool group.
fn catalog() -> Vec<Box<dyn ToolGroup>> {
    vec![
        Box::new(file::FileTools),
        Box::new(shell::ShellTools),
        Box::new(text::TextTools),
        Box::new(utils::UtilsTools),
        Box::new(cron::CronTools),
        Box::new(workflow::WorkflowTools),
        Box::new(browser::BrowserTools::default()),
    ]
}

/// A registry with every built-in tool except the `disabled` ones. Each registry has its own tool state.
pub fn create_tool_registry(gate: Option<Arc<dyn ConsentGate>>, disabled: &HashSet<String>) -> Arc<ToolRegistry> {
    ToolRegistry::new(catalog(), gate, disabled)
}

/// The client factory the apps hand to the workflow scheduler: with every tool when a node asks for tools, else none.
pub fn workflow_client_factory() -> AiClientFactory {
    Arc::new(|settings, use_tools| {
        Box::pin(async move {
            let tools = use_tools.then(|| -> Arc<dyn ToolProvider> { create_tool_registry(None, &HashSet::new()) });
            Arc::new(AiClient::new(settings, tools).await)
        })
    })
}

/// (group, its tool names) for each built-in tool group, in catalog order.
pub fn tool_groups() -> Vec<(&'static str, Vec<String>)> {
    let names = |group: &dyn ToolGroup| group.definitions().iter().map(|d| registry::name_of(d).to_string()).collect();
    catalog().iter().map(|group| (group.name(), names(group.as_ref()))).collect()
}

/// The definitions of every built-in tool, including one the AI is not offered (see `browser::NOT_OFFERED`).
pub fn all_definitions() -> Vec<Value> {
    catalog().iter().flat_map(|group| group.definitions()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn groups_and_definitions() {
        let counts: Vec<_> = tool_groups().into_iter().map(|(group, tools)| (group, tools.len())).collect();
        let expected =
            [("file", 8), ("shell", 1), ("text", 5), ("utils", 4), ("cron", 3), ("workflow", 4), ("browser", 6)];
        assert_eq!(counts, expected);
        assert_eq!(all_definitions().len(), 31);
    }

    /// `args::check` lets a type it does not know through unchecked, and an unknown required name would never be asked.
    #[test]
    fn schemas_use_only_what_the_argument_check_knows() {
        for definition in all_definitions() {
            let schema = &definition["parameters"];
            for (name, property) in schema["properties"].as_object().unwrap() {
                let known = ["string", "integer", "boolean", "object"];
                assert!(known.contains(&property["type"].as_str().unwrap()), "{name} of {}", definition["name"]);
            }
            for name in schema["required"].as_array().into_iter().flatten() {
                assert_ne!(schema["properties"][name.as_str().unwrap()], json!(null), "{}", definition["name"]);
            }
        }
    }
}
