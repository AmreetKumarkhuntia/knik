use std::sync::Arc;

use anyhow::Result;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Link {
    pub text: String,
    pub href: String,
}

/// A browser window on the persistent profile, launched on first use. Its methods run one at a time.
pub struct BrowserSession {}

#[allow(unused_variables)]
impl BrowserSession {
    pub fn new() -> Arc<Self> {
        todo!()
    }

    /// Open the page; returns its title and HTTP status.
    pub async fn navigate(&self, url: &str) -> Result<(String, Option<i64>)> {
        todo!()
    }

    /// The text of the page or of the first element `selector` matches; `None` when none does.
    pub async fn text(&self, selector: Option<&str>) -> Result<Option<String>> {
        todo!()
    }

    pub async fn links(&self, selector: Option<&str>, max_links: usize) -> Result<Vec<Link>> {
        todo!()
    }

    /// Click the first element matching `selector`, else the one showing `text`; returns the page's URL afterwards.
    pub async fn click(&self, selector: Option<&str>, text: Option<&str>, timeout_ms: u64) -> Result<String> {
        todo!()
    }

    pub async fn type_text(
        &self,
        selector: &str,
        text: &str,
        clear_first: bool,
        press_enter: bool,
    ) -> Result<Option<String>> {
        todo!()
    }

    pub async fn close(&self) {
        todo!()
    }
}

/// Close every browser unused for `idle_seconds` (`None`: the browser_idle_timeout setting); returns how many.
#[allow(unused_variables)]
pub async fn cleanup_idle(idle_seconds: Option<u64>) -> usize {
    todo!()
}
