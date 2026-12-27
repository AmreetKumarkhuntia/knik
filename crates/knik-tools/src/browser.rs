//! Using web pages in a real browser window.

use std::sync::{Arc, LazyLock, OnceLock};

use anyhow::{Result, ensure};
use async_trait::async_trait;
use knik_services::browser::BrowserSession;
use regex::Regex;
use serde_json::{Value, json};
use tracing::warn;

use crate::args::Args;
use crate::registry::{ToolGroup, no_implementation};

/// The browser is held for the whole wait, which closing it at shutdown has to sit out.
const MAX_CLICK_WAIT_MS: u64 = 60_000;
/// Defined, so it is listed and counted, but not implemented, so no registry offers it to the AI.
pub const NOT_OFFERED: &str = "browser_screenshot";

/// One browser per registry, so per conversation; opened by the first call.
#[derive(Default)]
pub struct BrowserTools {
    session: OnceLock<Arc<BrowserSession>>,
}

#[async_trait]
impl ToolGroup for BrowserTools {
    fn name(&self) -> &'static str {
        "browser"
    }

    fn needs_consent(&self) -> bool {
        true
    }

    fn definitions(&self) -> Vec<Value> {
        definitions()
    }

    async fn execute(&self, tool: &str, args: Args) -> Value {
        let (result, doing) = match tool {
            "browser_navigate" => (self.navigate(&args).await, format!("navigating to {}", args.text("url"))),
            "browser_get_text" => (self.get_text(&args).await, "extracting text".into()),
            "browser_get_links" => (self.get_links(&args).await, "extracting links".into()),
            "browser_click" => (self.click(&args).await, "clicking element".into()),
            "browser_type" => (self.type_text(&args).await, "typing into element".into()),
            _ => return no_implementation(tool),
        };
        let text = result.unwrap_or_else(|e| {
            warn!("Error {doing}: {e}");
            format!("Error {doing}: {e}")
        });
        text.into()
    }

    async fn cleanup(&self) {
        if let Some(session) = self.session.get() {
            session.close().await;
        }
    }
}

impl BrowserTools {
    fn session(&self) -> &BrowserSession {
        self.session.get_or_init(BrowserSession::new)
    }

    async fn navigate(&self, args: &Args) -> Result<String> {
        let url = args.text("url");
        let (title, status) = self.session().navigate(url).await?;
        let status = status.map_or("unknown".to_string(), |status| status.to_string());
        Ok(format!("Navigated to: {url}\nPage title: {title}\nHTTP status: {status}"))
    }

    async fn get_text(&self, args: &Args) -> Result<String> {
        let (selector, max_chars) = (args.non_empty("selector"), args.amount("max_chars") as usize);
        ensure!(max_chars > 0, "max_chars must be at least 1");
        Ok(match self.session().text(selector).await? {
            Some(text) => chunk(&text, max_chars, args.amount("chunk") as usize),
            None => format!("Error: No element found matching selector '{}'", selector.unwrap_or_default()),
        })
    }

    async fn get_links(&self, args: &Args) -> Result<String> {
        let links = self.session().links(args.non_empty("selector"), args.amount("max_links") as usize).await?;
        if links.is_empty() {
            return Ok("No links found on the current page.".into());
        }
        let line = |(i, text, href): (usize, &str, &str)| {
            format!("{i}. [{}]({href})", if text.is_empty() { "(no text)" } else { text })
        };
        let lines: Vec<_> = (1..).zip(&links).map(|(i, link)| line((i, &link.text, &link.href))).collect();
        Ok(lines.join("\n"))
    }

    async fn click(&self, args: &Args) -> Result<String> {
        let (selector, text) = (args.non_empty("selector"), args.non_empty("text"));
        let clicked = match (selector, text) {
            (Some(selector), _) => format!("Clicked element: {selector}"),
            (None, Some(text)) => format!("Clicked element with text '{text}'"),
            (None, None) => {
                return Ok("Error: Provide either 'selector' or 'text' to identify what to click.".into());
            }
        };
        let title = self.session().click(selector, text, args.amount("timeout").min(MAX_CLICK_WAIT_MS)).await?;
        Ok(format!("{clicked}\nNew page title: {title}"))
    }

    async fn type_text(&self, args: &Args) -> Result<String> {
        let (selector, text) = (args.text("selector"), args.text("text"));
        let title =
            self.session().type_text(selector, text, args.flag("clear_first"), args.flag("press_enter")).await?;
        Ok(match title {
            Some(title) => format!("Typed '{text}' into {selector} and pressed Enter\nNew page title: {title}"),
            None => format!("Typed '{text}' into {selector}"),
        })
    }
}

/// The page text without runs of blank lines and spaces: part number `chunk` (from 1), of at most `max_chars`.
fn chunk(raw: &str, max_chars: usize, chunk: usize) -> String {
    static BLANK_LINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").expect("a valid pattern"));
    static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" {2,}").expect("a valid pattern"));
    let text = BLANK_LINES.replace_all(raw, "\n\n");
    let text = SPACES.replace_all(&text, " ");
    let text = text.trim();
    let total = text.chars().count();
    if total == 0 {
        return "(No visible text found on page)".into();
    }

    let chunks = total.div_ceil(max_chars);
    let chunk = chunk.max(1);
    if chunk > chunks {
        return format!("[No content at chunk {chunk}. Total chunks available: {chunks} (total {total} chars)]");
    }
    let start = (chunk - 1) * max_chars;
    let end = start.saturating_add(max_chars).min(total);
    let part: String = text.chars().skip(start).take(max_chars).collect();
    let mut shown = format!("[Chunk {chunk}/{chunks} | chars {}-{end} of {total}]\n\n{part}", start + 1);
    if chunk < chunks {
        shown += &format!("\n\n[Use chunk={} to continue reading]", chunk + 1);
    }
    shown
}

fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "browser_navigate",
            "description": "Open a URL in the browser. Use this to visit websites like LinkedIn, Indeed, Google, or any other site. Returns the page title and a short status message. The browser window is visible by default so the user can interact with it (e.g. sign in). Always call this first before using other browser tools.",
            "parameters": {
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "Full URL to navigate to (e.g. 'https://www.indeed.com')."},
                    "wait_until": {
                        "type": "string",
                        "description": "When to consider navigation done: 'load', 'domcontentloaded', or 'networkidle'.",
                        "default": "domcontentloaded",
                    },
                },
                "required": ["url"],
            },
        }),
        json!({
            "name": "browser_get_text",
            "description": "Extract all visible text from the current browser page. Use after browser_navigate. Returns cleaned, readable text — great for reading job descriptions, article content, or any page information. If text exceeds max_chars, use the chunk parameter to retrieve subsequent portions.",
            "parameters": {
                "type": "object",
                "properties": {
                    "selector": {
                        "type": "string",
                        "description": "Optional CSS selector to limit text extraction to a specific element (e.g. 'main', '#job-description', '.content'). If omitted, extracts text from the entire page body.",
                        "default": null,
                    },
                    "max_chars": {
                        "type": "integer",
                        "description": "Maximum number of characters to return per chunk. Default 8000.",
                        "default": 8000,
                    },
                    "chunk": {
                        "type": "integer",
                        "description": "Which chunk of text to return (1-indexed). Each chunk contains up to max_chars characters. Default is 1 (first chunk). Use higher values to read subsequent portions of long pages.",
                        "default": 1,
                    },
                },
                "required": [],
            },
        }),
        json!({
            "name": "browser_get_links",
            "description": "Extract all hyperlinks (anchor tags) from the current browser page. Returns a list of {text, href} pairs. Useful for finding job listing links, navigation menus, or any clickable links on a page.",
            "parameters": {
                "type": "object",
                "properties": {
                    "selector": {
                        "type": "string",
                        "description": "Optional CSS selector to limit link extraction to a specific section.",
                        "default": null,
                    },
                    "max_links": {
                        "type": "integer",
                        "description": "Maximum number of links to return. Default 50.",
                        "default": 50,
                    },
                },
                "required": [],
            },
        }),
        json!({
            "name": "browser_click",
            "description": "Click an element on the current page. You can target by CSS selector (e.g. 'button.apply-btn') or by visible text (e.g. 'Apply Now'). Use this to click job listings, submit forms, open menus, or press buttons.",
            "parameters": {
                "type": "object",
                "properties": {
                    "selector": {
                        "type": "string",
                        "description": "CSS selector of the element to click (e.g. 'button#submit', 'a.job-link').",
                        "default": null,
                    },
                    "text": {
                        "type": "string",
                        "description": "Visible text of the element to click. Used when you don't know the CSS selector. Provide EITHER selector OR text.",
                        "default": null,
                    },
                    "timeout": {
                        "type": "integer",
                        "description": "Maximum milliseconds to wait for element. Default 5000.",
                        "default": 5000,
                    },
                },
                "required": [],
            },
        }),
        json!({
            "name": "browser_type",
            "description": "Type text into an input field on the current page. Use this to fill search boxes, form fields, email/password inputs, etc. Target the field with a CSS selector (e.g. 'input[name=\"q\"]', '#email').",
            "parameters": {
                "type": "object",
                "properties": {
                    "selector": {"type": "string", "description": "CSS selector of the input element to type into."},
                    "text": {"type": "string", "description": "Text to type into the field."},
                    "clear_first": {
                        "type": "boolean",
                        "description": "Whether to clear existing text in the field before typing. Default true.",
                        "default": true,
                    },
                    "press_enter": {
                        "type": "boolean",
                        "description": "Whether to press Enter after typing (useful for search boxes). Default false.",
                        "default": false,
                    },
                },
                "required": ["selector", "text"],
            },
        }),
        json!({
            "name": "browser_screenshot",
            "description": "Take a screenshot of the current browser page and return it as a base64-encoded PNG string. Useful for visually verifying what is displayed on a page, checking form states, or confirming navigation succeeded.",
            "parameters": {
                "type": "object",
                "properties": {
                    "full_page": {
                        "type": "boolean",
                        "description": "Whether to capture the full scrollable page or just the visible viewport. Default false.",
                        "default": false,
                    },
                },
                "required": [],
            },
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_text_comes_in_chunks() {
        assert_eq!(chunk(" a  b\n\n\n\nc ", 100, 0), "[Chunk 1/1 | chars 1-6 of 6]\n\na b\n\nc");
        let text = "é".repeat(5);
        assert_eq!(chunk(&text, 2, 1), "[Chunk 1/3 | chars 1-2 of 5]\n\néé\n\n[Use chunk=2 to continue reading]");
        assert_eq!(chunk(&text, 2, 3), "[Chunk 3/3 | chars 5-5 of 5]\n\né");
        assert_eq!(chunk(&text, 2, 4), "[No content at chunk 4. Total chunks available: 3 (total 5 chars)]");
        assert_eq!(chunk(" \n ", 2, 1), "(No visible text found on page)");
    }

    #[tokio::test]
    async fn a_click_needs_a_target() {
        let args = Args::new(&json!({}), Default::default());
        let result = BrowserTools::default().execute("browser_click", args).await;
        assert_eq!(result, "Error: Provide either 'selector' or 'text' to identify what to click.");
    }
}
