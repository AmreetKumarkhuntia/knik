//! What a session can do with a page.

use std::time::Duration;

use anyhow::{Result, bail};
use chromiumoxide::keys::get_key_definition;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, timeout, timeout_at};

use super::Link;
use super::cdp::{Cdp, ScriptError};

const NAVIGATION_TIMEOUT: Duration = Duration::from_secs(30);
const SETTLE_TIMEOUT: Duration = Duration::from_secs(10);
const FIELD_TIMEOUT: Duration = Duration::from_secs(5);
/// How soon after a click or Enter the browser starts to load the page it leads to.
const NAVIGATION_START: Duration = Duration::from_millis(200);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const KEY_DELAY: Duration = Duration::from_millis(30);

pub struct Page {
    pub cdp: Cdp,
}

impl Page {
    pub async fn navigate(&self, url: &str) -> Result<(String, Option<i64>)> {
        let open = async {
            let before = self.cdp.state().navigations;
            let answer = self.cdp.call("Page.navigate", json!({ "url": url })).await?;
            if let Some(error) = answer["errorText"].as_str().filter(|error| !error.is_empty()) {
                bail!("{error} at {url}");
            }
            // Without a loader only the place in the same document changed.
            let mut status = None;
            if answer["loaderId"].is_string() {
                self.cdp.wait(|state| state.navigations > before && state.settled).await?;
                status = self.cdp.state().status;
            }
            Ok((self.title().await?, status))
        };
        match timeout(NAVIGATION_TIMEOUT, open).await {
            Ok(result) => result,
            Err(_) => bail!("Timeout {}ms exceeded opening {url}", NAVIGATION_TIMEOUT.as_millis()),
        }
    }

    pub async fn text(&self, selector: Option<&str>) -> Result<Option<String>> {
        let text = match selector {
            Some(selector) => self.read(&format!("elementText({})", json!(selector))).await?,
            None => self.read("pageText()").await?,
        };
        Ok(serde_json::from_value(text)?)
    }

    pub async fn links(&self, selector: Option<&str>, max_links: usize) -> Result<Vec<Link>> {
        let links = self.read(&format!("pageLinks({}, {max_links})", json!(selector))).await?;
        Ok(serde_json::from_value(links)?)
    }

    /// Returns the page's title afterwards.
    pub async fn click(&self, selector: Option<&str>, text: Option<&str>, limit: Duration) -> Result<String> {
        let target = json!({ "selector": selector, "text": text });
        let point = self.ready(&format!("clickPoint({target})"), &target, limit).await?;
        self.settle_after(async {
            for (kind, button) in [("mouseMoved", "none"), ("mousePressed", "left"), ("mouseReleased", "left")] {
                let clicks = i32::from(button == "left");
                let (x, y) = (&point["x"], &point["y"]);
                let event = json!({ "type": kind, "x": x, "y": y, "button": button, "clickCount": clicks });
                self.cdp.call("Input.dispatchMouseEvent", event).await?;
            }
            Ok(())
        })
        .await?;
        self.title().await
    }

    /// Returns the page's title after Enter, `None` when it was not pressed.
    pub async fn type_text(&self, selector: &str, text: &str, clear: bool, enter: bool) -> Result<Option<String>> {
        let target = json!({ "selector": selector });
        self.ready(&format!("typingState({target}, {clear})"), &target, FIELD_TIMEOUT).await?;
        self.run(&format!("focusField({target}, {clear})")).await?;
        for c in text.chars() {
            self.press(c).await?;
            sleep(KEY_DELAY).await;
        }
        if !enter {
            return Ok(None);
        }
        self.settle_after(self.press('\n')).await?;
        Ok(Some(self.title().await?))
    }

    async fn press(&self, c: char) -> Result<()> {
        let (key, text) = if c == '\n' { ("Enter".to_string(), "\r".to_string()) } else { (c.into(), c.into()) };
        let Some(definition) = get_key_definition(&key) else {
            // Not on a US keyboard.
            self.cdp.call("Input.insertText", json!({ "text": text })).await?;
            return Ok(());
        };
        let code = definition.key_code;
        for kind in ["keyDown", "keyUp"] {
            let mut event = json!({ "type": kind, "key": key, "code": definition.code, "windowsVirtualKeyCode": code });
            if kind == "keyDown" {
                event["text"] = json!(text);
            }
            self.cdp.call("Input.dispatchKeyEvent", event).await?;
        }
        Ok(())
    }

    async fn title(&self) -> Result<String> {
        Ok(serde_json::from_value(self.read("valid(document.title)").await?)?)
    }

    /// Runs an expression that may use the functions of page.js.
    async fn run(&self, expression: &str) -> Result<Value> {
        self.cdp.evaluate(&format!("(() => {{ {}\nreturn {expression}; }})()", include_str!("page.js"))).await
    }

    /// Like `run`, for expressions that change nothing: tried again when the page was replaced meanwhile.
    async fn read(&self, expression: &str) -> Result<Value> {
        match self.run(expression).await {
            Err(e) if !e.is::<ScriptError>() && !self.cdp.is_closed() => {
                self.settled().await?;
                self.run(expression).await
            }
            result => result,
        }
    }

    /// Polls a check of page.js until it reports no problem, twice with the same answer so that nothing moves any more.
    async fn ready(&self, check: &str, target: &Value, limit: Duration) -> Result<Value> {
        let deadline = Instant::now() + limit;
        let mut last = None;
        let mut problem = "the page does not respond".to_string();
        while let Ok(answer) = timeout_at(deadline, self.run(check)).await {
            match answer {
                Ok(answer) => match answer["problem"].as_str() {
                    Some(text) => problem = text.to_string(),
                    None if last.as_ref() == Some(&answer) => return Ok(answer),
                    None => {
                        problem = "it keeps moving".to_string();
                        last = Some(answer);
                    }
                },
                // The page may be about to be replaced by the one that has the element.
                Err(e) if !e.is::<ScriptError>() && !self.cdp.is_closed() => problem = e.to_string(),
                Err(e) => return Err(e),
            }
            if Instant::now() + POLL_INTERVAL >= deadline {
                break;
            }
            sleep(POLL_INTERVAL).await;
        }
        let what = match (&target["selector"], &target["text"]) {
            (Value::String(selector), _) => format!("selector '{selector}'"),
            (_, text) => format!("text {text}"),
        };
        bail!("Timeout {}ms exceeded waiting for {what}: {problem}", limit.as_millis())
    }

    /// Does something that may open another page, and waits until that one can be read.
    async fn settle_after(&self, action: impl Future<Output = Result<()>>) -> Result<()> {
        let before = self.cdp.state().navigations;
        action.await?;
        let _ = timeout(NAVIGATION_START, self.cdp.wait(|state| state.navigations > before)).await;
        self.settled().await
    }

    async fn settled(&self) -> Result<()> {
        match timeout(SETTLE_TIMEOUT, self.cdp.wait(|state| state.settled)).await {
            Ok(result) => result,
            Err(_) => bail!("Timeout {}ms exceeded waiting for the page to load", SETTLE_TIMEOUT.as_millis()),
        }
    }
}
