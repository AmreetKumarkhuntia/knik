use async_trait::async_trait;
use knik_ai::ToolProvider;
use serde_json::{Map, Value};

/// The tools and consent state one AI client works with.
pub struct ToolRegistry {}

#[async_trait]
#[allow(unused_variables)]
impl ToolProvider for ToolRegistry {
    fn definitions(&self) -> Vec<Value> {
        todo!()
    }

    async fn execute(&self, name: &str, args: Map<String, Value>) -> Value {
        todo!()
    }

    async fn cleanup(&self) {
        todo!()
    }

    fn revoke_approvals(&self) {
        todo!()
    }
}

/// Clean up every live registry, for app shutdown.
pub async fn cleanup_all() {
    todo!()
}
