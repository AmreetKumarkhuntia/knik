use std::sync::Arc;

use futures::future::BoxFuture;
use knik_ai::{AiClient, ClientSettings};
use serde_json::{Map, Value};

use crate::WorkflowError;

/// Builds the client an AI node runs on; the flag asks for one with tools.
pub type AiClientFactory = Arc<dyn Fn(ClientSettings, bool) -> BoxFuture<'static, Arc<AiClient>> + Send + Sync>;

/// Runs workflows on demand and, while started, from their schedules.
pub struct Scheduler {}

#[allow(unused_variables)]
impl Scheduler {
    pub fn new(ai_client_factory: AiClientFactory) -> Arc<Self> {
        todo!()
    }

    /// Execute a workflow now and return its node outputs.
    pub async fn run(
        &self,
        workflow_id: &str,
        inputs: Map<String, Value>,
    ) -> Result<Map<String, Value>, WorkflowError> {
        todo!()
    }

    /// Start polling for due schedules; does nothing while already started.
    pub fn start(self: &Arc<Self>) {
        todo!()
    }

    /// Stop polling and cancel the scheduled runs in flight, recording them as failed.
    pub async fn stop(&self) {
        todo!()
    }
}
