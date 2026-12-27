use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use async_trait::async_trait;
use futures::stream::BoxStream;
use knik_ai::{AiClient, ChatRequest, ClientSettings, StreamEvent, ToolProvider};
use tokio::sync::OnceCell;
use tracing::info;

use crate::consent::{BotConsentGate, ConsentBroker};
use crate::handler::Replies;
use crate::identity::UserIdentities;
use crate::transport::MessagingTransport;

/// Each user's AI client, built on first use with its own tools, so tool state and approvals are never shared.
pub struct UserClients {
    settings: ClientSettings,
    identities: Arc<UserIdentities>,
    transport: Arc<dyn MessagingTransport>,
    consent: Arc<ConsentBroker>,
    // A command and a chat message can both be first to need the client; the cell makes one build serve both.
    clients: Mutex<HashMap<String, Arc<OnceCell<Arc<AiClient>>>>>,
}

impl UserClients {
    pub fn new(
        settings: ClientSettings,
        identities: Arc<UserIdentities>,
        transport: Arc<dyn MessagingTransport>,
        consent: Arc<ConsentBroker>,
    ) -> Self {
        UserClients { settings, identities, transport, consent, clients: Default::default() }
    }

    pub async fn get_or_create(&self, user_id: &str) -> Arc<AiClient> {
        let client = self.clients.lock().unwrap().entry(user_id.to_string()).or_default().clone();
        client.get_or_init(|| self.create(user_id)).await.clone()
    }

    /// The tools of a client built before.
    pub fn tools(&self, user_id: &str) -> Option<Arc<dyn ToolProvider>> {
        let client = self.clients.lock().unwrap().get(user_id)?.get()?.clone();
        client.tools().cloned()
    }

    async fn create(&self, user_id: &str) -> Arc<AiClient> {
        let gate = BotConsentGate::new(user_id, self.identities.clone(), self.transport.clone(), self.consent.clone());
        let tools = knik_tools::create_tool_registry(Some(Arc::new(gate)), &HashSet::new());
        let client = AiClient::new(self.settings.clone(), Some(tools)).await;
        info!("Created AIClient for user {user_id}");
        Arc::new(client)
    }
}

#[async_trait]
impl Replies for UserClients {
    async fn stream(&self, user_id: &str, request: ChatRequest) -> BoxStream<'static, Result<StreamEvent>> {
        self.get_or_create(user_id).await.stream(request)
    }
}
