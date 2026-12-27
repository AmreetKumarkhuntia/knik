use async_trait::async_trait;
use serde_json::{Map, Value};

/// What the AI client needs from a tool registry. The registry itself lives in `knik-tools`, above this crate.
#[async_trait]
pub trait ToolProvider: Send + Sync {
    /// `{"name", "description", "parameters"}` for each tool, `parameters` being a JSON Schema.
    fn definitions(&self) -> Vec<Value>;

    /// Run a tool, asking for consent first when it needs it. A failure is an `{"error": ...}` result, so the model
    /// sees it.
    async fn execute(&self, name: &str, args: Map<String, Value>) -> Value;

    /// Release what the tools hold (the browser) and forget every "yes to all" approval.
    async fn cleanup(&self);

    /// Forget every "yes to all" approval.
    fn revoke_approvals(&self);
}
