//! Browser automation: the installed Chrome, Chromium or Edge on a persistent profile.

mod cdp;
mod page;

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use chromiumoxide::{Browser, BrowserConfig};
use knik_core::config::Config;
use serde::Serialize;
use serde_json::json;
use tokio::process::Command;
use tokio::sync::{MappedMutexGuard, Mutex, MutexGuard};
use tokio::time::{Instant, timeout};

use cdp::Cdp;
use page::Page;

const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
const VIEWPORT: (u32, u32) = (1280, 800);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

/// Every session, for idle cleanup. Weak, so that it keeps none alive.
static SESSIONS: std::sync::Mutex<Vec<Weak<BrowserSession>>> = std::sync::Mutex::new(Vec::new());

#[derive(Clone, Debug, PartialEq, Serialize, serde::Deserialize)]
pub struct Link {
    pub text: String,
    pub href: String,
}

/// A browser window on the persistent profile, launched on first use. Its methods run one at a time.
pub struct BrowserSession {
    open: Mutex<Option<Open>>,
}

struct Open {
    browser: Browser,
    page: Page,
    last_used: Instant,
}

impl BrowserSession {
    pub fn new() -> Arc<Self> {
        let session = Arc::new(BrowserSession { open: Mutex::new(None) });
        let mut sessions = SESSIONS.lock().unwrap();
        sessions.retain(|session| session.strong_count() > 0);
        sessions.push(Arc::downgrade(&session));
        session
    }

    /// Open the page; returns its title and HTTP status.
    pub async fn navigate(&self, url: &str) -> Result<(String, Option<i64>)> {
        self.page().await?.navigate(url).await
    }

    /// The text of the page or of the first element `selector` matches; `None` when none does.
    pub async fn text(&self, selector: Option<&str>) -> Result<Option<String>> {
        self.page().await?.text(given(selector)).await
    }

    pub async fn links(&self, selector: Option<&str>, max_links: usize) -> Result<Vec<Link>> {
        self.page().await?.links(given(selector), max_links).await
    }

    /// Click the first element matching `selector`, else the one showing `text`; returns the page's title afterwards.
    pub async fn click(&self, selector: Option<&str>, text: Option<&str>, timeout_ms: u64) -> Result<String> {
        let (selector, text) = (given(selector), given(text));
        if selector.is_none() && text.is_none() {
            bail!("Provide either 'selector' or 'text' to identify what to click.");
        }
        self.page().await?.click(selector, text, Duration::from_millis(timeout_ms)).await
    }

    /// Type into the first element matching `selector`; returns the page's title when Enter was pressed.
    pub async fn type_text(
        &self,
        selector: &str,
        text: &str,
        clear_first: bool,
        press_enter: bool,
    ) -> Result<Option<String>> {
        self.page().await?.type_text(selector, text, clear_first, press_enter).await
    }

    pub async fn close(&self) {
        let mut open = self.open.lock().await;
        if let Some(open) = open.take() {
            shut_down(open).await;
        }
    }

    /// The open page, after launching the browser if needed. The session is locked as long as the guard lives.
    async fn page(&self) -> Result<MappedMutexGuard<'_, Page>> {
        let mut open = self.open.lock().await;
        if let Some(current) = open.as_mut().filter(|open| open.page.cdp.is_closed()) {
            // Perhaps only the tab was closed.
            match Cdp::open(current.browser.websocket_address(), VIEWPORT.0, VIEWPORT.1).await {
                Ok(cdp) => current.page = Page { cdp },
                Err(_) => {
                    if let Some(dead) = open.take() {
                        shut_down(dead).await;
                    }
                }
            }
        }
        if open.is_none() {
            let config = Config::current();
            *open = Some(launch(&config.browser_profile_path(), config.browser_headless).await?);
        }
        let page = MutexGuard::try_map(open, |open| {
            open.as_mut().map(|open| {
                open.last_used = Instant::now();
                &mut open.page
            })
        });
        page.map_err(|_| anyhow!("the browser is not open"))
    }
}

/// An empty selector or text counts as none.
fn given(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

/// Close every browser unused for `idle_seconds` (`None`: the browser_idle_timeout setting); returns how many.
pub async fn cleanup_idle(idle_seconds: Option<u64>) -> usize {
    let idle_seconds =
        idle_seconds.unwrap_or_else(|| Config::current().browser_idle_timeout.try_into().unwrap_or_default());
    let sessions: Vec<_> = SESSIONS.lock().unwrap().iter().filter_map(Weak::upgrade).collect();

    let mut closed = 0;
    for session in sessions {
        // A locked session is in use.
        let Ok(mut open) = session.open.try_lock() else { continue };
        let idle = |open: &mut Open| open.last_used.elapsed() > Duration::from_secs(idle_seconds);
        if let Some(open) = open.take_if(idle) {
            let idle = open.last_used.elapsed().as_secs();
            tracing::info!("[browser] Closing idle browser session (idle {idle}s)");
            shut_down(open).await;
            closed += 1;
        }
    }
    closed
}

async fn launch(profile: &Path, headless: bool) -> Result<Open> {
    std::fs::create_dir_all(profile)?;
    clear_stale_singleton_lock(profile).await;

    let mode = if headless { "headless" } else { "headful" };
    let place = profile.display();
    tracing::info!("[browser] Launching {mode} Chromium (profile: {place})...");
    let config = BrowserConfig::builder()
        .user_data_dir(profile)
        // The viewport and the frame around it.
        .window_size(VIEWPORT.0 + 16, VIEWPORT.1 + 88)
        .no_sandbox()
        // Playwright does not turn http links into https either.
        .disable_https_first()
        .arg(("disable-blink-features", "AutomationControlled"))
        .arg(("user-agent", USER_AGENT));
    let config = if headless { config.new_headless_mode() } else { config.with_head() };
    let config = config.build().map_err(|_| {
        anyhow!("No Chrome, Chromium or Edge found. Install one, or set the CHROME variable to its path.")
    })?;

    // The handler would load pages its own way; see cdp.rs.
    let (mut browser, _) = Browser::launch(config).await.map_err(|e| anyhow!("The browser did not start: {e}"))?;
    let cdp = match Cdp::open(browser.websocket_address(), VIEWPORT.0, VIEWPORT.1).await {
        Ok(cdp) => cdp,
        Err(e) => {
            let _ = browser.kill().await;
            bail!("The browser did not start: {e}");
        }
    };
    // Nobody would find or ask for the files.
    if let Err(e) = cdp.call_browser("Browser.setDownloadBehavior", json!({ "behavior": "deny" })).await {
        tracing::warn!("[browser] Downloads could not be turned off: {e}");
    }
    tracing::info!("[browser] Browser ready ({mode}, profile: {place})");
    Ok(Open { browser, page: Page { cdp }, last_used: Instant::now() })
}

/// Lets the browser save its profile; kills it when it takes too long.
async fn shut_down(mut open: Open) {
    let close = async {
        let _ = open.page.cdp.call_browser("Browser.close", json!({})).await;
        open.browser.wait().await
    };
    if timeout(CLOSE_TIMEOUT, close).await.is_err() {
        tracing::warn!("[browser] The browser did not close in time and is killed");
        let _ = open.browser.kill().await;
    }
}

/// Removes a lock left by a browser that did not close properly, which would block the next launch. Chromium makes it a
/// symlink to `<host>-<pid>`, except on Windows, where there is none.
async fn clear_stale_singleton_lock(profile: &Path) {
    let lock = profile.join("SingletonLock");
    if lock.symlink_metadata().is_err() {
        return;
    }
    let target = std::fs::read_link(&lock).unwrap_or_default();
    let pid = target.to_string_lossy().rsplit_once('-').and_then(|(_, pid)| pid.parse::<u32>().ok());
    if let Some(pid) = pid
        && is_running(pid).await
    {
        tracing::warn!("[browser] SingletonLock held by live PID {pid}; leaving it");
        return;
    }
    match std::fs::remove_file(&lock) {
        Ok(()) => tracing::info!("[browser] Removed stale SingletonLock ({})", lock.display()),
        Err(e) => tracing::warn!("[browser] Could not clean up SingletonLock: {e}"),
    }
}

async fn is_running(pid: u32) -> bool {
    let mut check = Command::new("kill");
    check.args(["-0", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null());
    check.status().await.is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests;
