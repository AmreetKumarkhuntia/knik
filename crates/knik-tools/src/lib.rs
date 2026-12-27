//! The tools the AI can call, and the consent gate in front of the ones that act on the user's machine.

pub mod consent;
mod registry;

use std::collections::HashSet;
use std::sync::Arc;

use knik_workflows::AiClientFactory;
use serde_json::Value;

pub use registry::{ToolRegistry, cleanup_all};

use consent::ConsentGate;

/// A registry with every built-in tool except the `disabled` ones. Each registry has its own tool state.
#[allow(unused_variables)]
pub fn create_tool_registry(gate: Option<Arc<dyn ConsentGate>>, disabled: &HashSet<String>) -> Arc<ToolRegistry> {
    todo!()
}

/// The client factory the apps hand to the workflow scheduler: with every tool when a node asks for tools, else none.
pub fn workflow_client_factory() -> AiClientFactory {
    todo!()
}

/// (group, its tool names) for each built-in tool group, in catalog order.
pub fn tool_groups() -> Vec<(&'static str, Vec<String>)> {
    todo!()
}

/// The definitions of every built-in tool.
pub fn all_definitions() -> Vec<Value> {
    todo!()
}
