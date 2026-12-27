//! What the routes share: the settings, an AI client per conversation, speech and the workflow scheduler.

use std::collections::HashMap;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard};

use knik_ai::{AiClient, ClientCache, ClientSettings};
use knik_core::config::Config;
use knik_core::db;
use knik_services::tts::Kokoro;
use knik_workflows::Scheduler;
use serde_json::{Map, Value};
use tokio_util::task::TaskTracker;

use crate::config::WebConfig;
use crate::error::ApiError;
use crate::settings::Settings;

const MAX_CACHED_CLIENTS: usize = 200;

pub struct AppState {
    pub config: WebConfig,
    pub settings: Settings,
    /// Loads its model on the first reply it speaks.
    pub tts: Arc<Kokoro>,
    /// Runs workflows on request only; the worker polls the schedules.
    pub scheduler: Arc<Scheduler>,
    clients: Mutex<Clients>,
    /// Settings changes run one at a time: a change compares the settings before and after itself.
    changes: tokio::sync::Mutex<()>,
    /// Tool cleanups and API key stamps still running; `close` waits for them.
    background: TaskTracker,
}

/// One client per conversation, so each keeps its own tools (its browser, say) between messages.
struct Clients {
    cache: ClientCache,
    /// How many requests hold each client, by its address; a client is cleaned up only once none do.
    in_use: HashMap<usize, usize>,
    /// Bumped by every settings or tool change; a client built under an older one is never cached.
    generation: u64,
}

fn address(client: &Arc<AiClient>) -> usize {
    Arc::as_ptr(client).addr()
}

/// A client lent to a request. While one is out, the client's tools are not cleaned up, even if it leaves the cache
/// (a settings change, a deleted conversation, eviction); an uncached client is cleaned up when its last one goes.
pub struct ClientLease {
    state: Arc<AppState>,
    client: Arc<AiClient>,
    generation: u64,
}

impl Deref for ClientLease {
    type Target = Arc<AiClient>;

    fn deref(&self) -> &Arc<AiClient> {
        &self.client
    }
}

impl Drop for ClientLease {
    fn drop(&mut self) {
        let mut clients = self.state.clients();
        let key = address(&self.client);
        if let Some(holders) = clients.in_use.get_mut(&key) {
            *holders -= 1;
            if *holders == 0 {
                clients.in_use.remove(&key);
                if !clients.cache.holds(&self.client) {
                    self.state.clean_up(&self.client);
                }
            }
        }
    }
}

impl AppState {
    /// Copes with the database being down: the env settings apply then.
    pub async fn load(config: WebConfig) -> Arc<Self> {
        let settings = Settings::load(config.allow_tools).await;
        let tts = Arc::new(Kokoro::new(&settings.config().voice_name));
        Arc::new(AppState {
            config,
            settings,
            tts,
            scheduler: Scheduler::new(knik_tools::workflow_client_factory()),
            clients: Mutex::new(Clients {
                cache: ClientCache::new(MAX_CACHED_CLIENTS),
                in_use: HashMap::new(),
                generation: 0,
            }),
            changes: tokio::sync::Mutex::new(()),
            background: TaskTracker::new(),
        })
    }

    fn clients(&self) -> MutexGuard<'_, Clients> {
        self.clients.lock().unwrap()
    }

    /// The conversation's client, or a new one cached under its id. Without an id the chat creates the conversation;
    /// the caller then caches the client under it with `cache_client`.
    pub async fn client(self: &Arc<Self>, conversation_id: Option<&str>) -> ClientLease {
        let generation = {
            let mut clients = self.clients();
            let generation = clients.generation;
            if let Some(cached) = conversation_id.and_then(|id| clients.cache.get(id)) {
                return self.lend(&mut clients, cached, generation);
            }
            generation
        };
        let built = self.settings.build_client().await;
        tracing::info!("AI client ready: {}/{}", built.provider_name(), built.model_name());

        let mut clients = self.clients();
        // Another request for the same conversation may have cached one while this one was building.
        if let Some(cached) = conversation_id.and_then(|id| clients.cache.get(id)) {
            self.clean_up(&built);
            let generation = clients.generation;
            return self.lend(&mut clients, cached, generation);
        }
        let lease = self.lend(&mut clients, built, generation);
        drop(clients);
        if let Some(id) = conversation_id {
            self.cache_client(id, &lease);
        }
        lease
    }

    fn lend(self: &Arc<Self>, clients: &mut Clients, client: Arc<AiClient>, generation: u64) -> ClientLease {
        *clients.in_use.entry(address(&client)).or_default() += 1;
        ClientLease { state: self.clone(), client, generation }
    }

    /// Cache the client under the conversation, unless one is already cached there or a settings change has made this
    /// one out of date.
    pub fn cache_client(&self, conversation_id: &str, lease: &ClientLease) {
        let mut clients = self.clients();
        if lease.generation == clients.generation && clients.cache.get(conversation_id).is_none() {
            let evicted = clients.cache.set(conversation_id, lease.client.clone());
            self.release(&clients, evicted);
        }
    }

    /// Drop the conversation's cached client.
    pub fn remove_client(&self, conversation_id: &str) {
        let mut clients = self.clients();
        let removed = clients.cache.remove(conversation_id);
        self.release(&clients, removed);
    }

    fn drop_clients(&self) {
        let mut clients = self.clients();
        clients.generation += 1;
        let dropped = clients.cache.clear();
        self.release(&clients, dropped);
    }

    /// Clean up clients that left the cache, except the ones a request still holds: its lease does it then.
    fn release(&self, clients: &Clients, left: impl IntoIterator<Item = Arc<AiClient>>) {
        for client in left {
            if !clients.in_use.contains_key(&address(&client)) {
                self.clean_up(&client);
            }
        }
    }

    fn clean_up(&self, client: &Arc<AiClient>) {
        if let Some(tools) = client.tools().cloned() {
            // Closing a browser can take seconds, so nobody waits for it.
            self.background.spawn(async move { tools.cleanup().await });
        }
    }

    pub async fn update_settings(&self, changes: Map<String, Value>) -> Result<(), ApiError> {
        let _turn = self.changes.lock().await;
        let before = self.settings.config();
        self.settings.update(changes).await?;
        self.follow_settings(&before);
        Ok(())
    }

    pub async fn reset_setting(&self, key: &str) -> Result<(), ApiError> {
        let _turn = self.changes.lock().await;
        let before = self.settings.config();
        self.settings.reset(key).await?;
        self.follow_settings(&before);
        Ok(())
    }

    /// Cached clients are dropped if new ones would be built differently, and speech follows the voice.
    fn follow_settings(&self, before: &Config) {
        let after = self.settings.config();
        let client = ClientSettings::from_config(&after);
        if client != ClientSettings::from_config(before) {
            self.drop_clients();
            tracing::info!("AI client settings updated: {}", ai_model(&after));
        }
        if after.voice_name != before.voice_name {
            self.tts.set_voice(&after.voice_name);
            tracing::info!("TTS voice updated: {}", after.voice_name);
        }
    }

    /// Cached clients are dropped, so every conversation follows the switch from its next message on.
    pub async fn set_tool_group_enabled(&self, group: &str, enabled: bool) -> Result<(), ApiError> {
        let _turn = self.changes.lock().await;
        let before = self.settings.disabled_tools();
        self.settings.set_tool_group_enabled(group, enabled).await?;
        if self.settings.disabled_tools() != before {
            self.drop_clients();
            tracing::info!("Tool group {group} {}", if enabled { "enabled" } else { "disabled" });
        }
        Ok(())
    }

    /// Stamp the key's last use without making the request wait for the write.
    pub fn record_api_key_use(&self, key_id: String) {
        self.background.spawn(async move {
            if let Err(e) = db::api_keys::mark_used(&key_id).await {
                tracing::warn!("Could not record the use of API key {key_id}: {e}");
            }
        });
    }

    /// Clean up the tools of every client, closing their browsers.
    pub async fn close(&self) {
        self.drop_clients();
        self.background.close();
        self.background.wait().await;
        // Clients still held by a request that has not finished, and those of workflow runs.
        knik_tools::cleanup_all().await;
    }
}

pub fn ai_model(config: &Config) -> String {
    format!("{}/{}", config.ai_provider, config.ai_model.as_deref().unwrap_or("default model"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    /// Cleanups show as background tasks, which this single-threaded test does not let run until it waits. Skipped
    /// without a database, like the API test: settings changes are stored first.
    #[tokio::test]
    async fn a_client_is_cleaned_up_once_no_request_holds_it() {
        let Ok(url) = std::env::var("KNIK_TEST_DATABASE_URL") else {
            return;
        };
        db::connect_to(&url).await.unwrap();
        db::migrations::run().await.unwrap();
        db::settings::set_many(&object(json!({"ai_provider": "mock", "temperature": 0.7}))).await.unwrap();
        db::tool_groups::set_enabled("shell", true).await.unwrap();
        let config = WebConfig { cors_origins: Vec::new(), allow_tools: false, require_api_key: false };
        let state = AppState::load(config).await;
        let cleanups = || state.background.len();

        // Cached per conversation, and kept after the request.
        let first = state.client(Some("c1")).await;
        assert!(Arc::ptr_eq(&first, &*state.client(Some("c1")).await));
        assert_eq!(cleanups(), 0);
        // A deleted conversation's client goes with the last request that holds it.
        let second = state.client(Some("c1")).await;
        state.remove_client("c1");
        drop(first);
        assert_eq!(cleanups(), 0);
        drop(second);
        assert_eq!(cleanups(), 1);

        // A settings change that matters to clients drops the idle ones and spares the busy ones.
        drop(state.client(Some("idle")).await);
        let busy = state.client(Some("busy")).await;
        state.update_settings(object(json!({"display_name": "Ada"}))).await.unwrap();
        assert!(Arc::ptr_eq(&busy, &*state.client(Some("busy")).await));
        state.background.close();
        state.background.wait().await;
        state.update_settings(object(json!({"temperature": 0.2}))).await.unwrap();
        assert_eq!(cleanups(), 1);
        drop(busy);
        assert_eq!(cleanups(), 2);

        // One built before a tool switch is never cached, nor is one whose conversation already has a client.
        let stale = state.client(None).await;
        state.set_tool_group_enabled("shell", false).await.unwrap();
        state.cache_client("new", &stale);
        let fresh = state.client(Some("new")).await;
        assert!(!Arc::ptr_eq(&stale, &fresh));
        let other_tab = state.client(None).await;
        state.cache_client("new", &other_tab);
        assert!(Arc::ptr_eq(&fresh, &*state.client(Some("new")).await));

        db::tool_groups::set_enabled("shell", true).await.unwrap();
        state.close().await;
        db::close().await;
    }
}
