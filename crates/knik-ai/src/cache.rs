use std::sync::Arc;

use crate::AiClient;

/// Least-recently-used cache of clients by key (a conversation id). One client can sit under two keys, so it only
/// counts as gone with its last key.
pub struct ClientCache {
    max_size: usize,
    /// Least recently used first.
    entries: Vec<(String, Arc<AiClient>)>,
}

impl ClientCache {
    pub fn new(max_size: usize) -> Self {
        ClientCache { max_size, entries: Vec::new() }
    }

    pub fn get(&mut self, key: &str) -> Option<Arc<AiClient>> {
        let entry = self.take(key)?;
        let client = entry.1.clone();
        self.entries.push(entry);
        Some(client)
    }

    /// Returns the clients this pushed out of the cache; the caller cleans their tools up.
    #[must_use]
    pub fn set(&mut self, key: &str, client: Arc<AiClient>) -> Vec<Arc<AiClient>> {
        let replaced = self.take(key);
        self.entries.push((key.to_string(), client));
        let evicted = (self.entries.len() > self.max_size).then(|| self.entries.remove(0));
        [replaced, evicted].into_iter().flatten().map(|(_, client)| client).filter(|c| !self.holds(c)).collect()
    }

    #[must_use]
    pub fn remove(&mut self, key: &str) -> Option<Arc<AiClient>> {
        self.take(key).map(|(_, client)| client).filter(|client| !self.holds(client))
    }

    /// Empties the cache, returning each client that was in it once.
    #[must_use]
    pub fn clear(&mut self) -> Vec<Arc<AiClient>> {
        let mut clients: Vec<Arc<AiClient>> = Vec::new();
        for (_, client) in self.entries.drain(..) {
            if !clients.iter().any(|c| Arc::ptr_eq(c, &client)) {
                clients.push(client);
            }
        }
        clients
    }

    /// Whether the client is cached under any key.
    pub fn holds(&self, client: &Arc<AiClient>) -> bool {
        self.entries.iter().any(|(_, cached)| Arc::ptr_eq(cached, client))
    }

    fn take(&mut self, key: &str) -> Option<(String, Arc<AiClient>)> {
        let index = self.entries.iter().position(|(k, _)| k == key)?;
        Some(self.entries.remove(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Fake;

    fn client() -> Arc<AiClient> {
        Arc::new(AiClient::with_provider(Fake::saying("hi"), None))
    }

    fn same(left: &[Arc<AiClient>], right: &[&Arc<AiClient>]) -> bool {
        left.len() == right.len() && left.iter().zip(right).all(|(l, r)| Arc::ptr_eq(l, r))
    }

    #[test]
    fn the_least_recently_used_client_is_evicted() {
        let (a, b, c) = (client(), client(), client());
        let mut cache = ClientCache::new(2);
        assert!(cache.set("a", a.clone()).is_empty());
        assert!(cache.set("b", b.clone()).is_empty());
        assert!(Arc::ptr_eq(&cache.get("a").unwrap(), &a));

        assert!(same(&cache.set("c", c.clone()), &[&b]));
        assert!(cache.get("b").is_none());
        assert!(cache.holds(&a) && cache.holds(&c) && !cache.holds(&b));
    }

    #[test]
    fn a_client_is_released_once_with_its_last_key() {
        let (a, b) = (client(), client());
        let mut cache = ClientCache::new(10);
        assert!(cache.set("draft", a.clone()).is_empty());
        assert!(cache.set("draft", a.clone()).is_empty());
        assert!(cache.set("saved", a.clone()).is_empty());
        assert!(cache.remove("draft").is_none());
        assert!(same(&cache.set("saved", b.clone()), &[&a]));
        assert!(cache.remove("never there").is_none());

        assert!(cache.set("also", b.clone()).is_empty());
        assert!(same(&cache.clear(), &[&b]));
        assert!(!cache.holds(&b));
    }
}
