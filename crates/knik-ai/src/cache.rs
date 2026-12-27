use std::sync::Arc;

use crate::AiClient;

/// Least-recently-used cache of clients by key (a conversation id).
pub struct ClientCache {}

#[allow(unused_variables)]
impl ClientCache {
    pub fn new(max_size: usize) -> Self {
        todo!()
    }

    pub fn get(&mut self, key: &str) -> Option<Arc<AiClient>> {
        todo!()
    }

    /// Returns the clients this pushed out of the cache; the caller cleans their tools up.
    #[must_use]
    pub fn set(&mut self, key: &str, client: Arc<AiClient>) -> Vec<Arc<AiClient>> {
        todo!()
    }

    #[must_use]
    pub fn remove(&mut self, key: &str) -> Option<Arc<AiClient>> {
        todo!()
    }

    /// Empties the cache, returning each client that was in it once.
    #[must_use]
    pub fn clear(&mut self) -> Vec<Arc<AiClient>> {
        todo!()
    }

    /// Whether the client is cached under any key.
    pub fn holds(&self, client: &Arc<AiClient>) -> bool {
        todo!()
    }
}
