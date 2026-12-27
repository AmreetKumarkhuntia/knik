//! One page of a browser, over the Chrome DevTools Protocol.
//!
//! chromiumoxide's own page waits for every image before it goes on and hangs on dialogs, so only its connection is
//! used here.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use chromiumoxide::Connection;
use chromiumoxide::cdp::browser_protocol::target::SessionId;
use chromiumoxide::error::CdpError;
use chromiumoxide::types::{CdpJsonEventMessage, Message};
use futures::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{oneshot, watch};

const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// A connection to one page. The page's own dialogs are dismissed.
pub struct Cdp {
    calls: UnboundedSender<Call>,
    state: Arc<watch::Sender<PageState>>,
}

struct Call {
    method: &'static str,
    session: Option<SessionId>,
    params: Value,
    reply: oneshot::Sender<Result<Value>>,
}

/// What the browser reported about the document in the page.
#[derive(Debug, Default)]
pub struct PageState {
    /// Marks the calls that are for the page.
    session: Option<SessionId>,
    main_frame: String,
    /// The id of the document that is shown or on its way.
    loader: String,
    /// How many documents there have been.
    pub navigations: u64,
    /// The HTTP status of the document.
    pub status: Option<i64>,
    /// The HTML has been read, though images and the like may still be loading; or the document failed to load.
    pub settled: bool,
    pub closed: bool,
}

/// An exception in a script, as opposed to a problem with the page or the connection.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ScriptError(String);

impl Cdp {
    /// Open an empty page in the browser that listens at the address.
    pub async fn open(address: &str, width: u32, height: u32) -> Result<Self> {
        let connection = Connection::connect(address).await?;
        let (calls, queue) = unbounded_channel();
        let state = Arc::new(watch::Sender::new(PageState::default()));
        tokio::spawn(drive(connection, queue, state.clone()));
        let page = Cdp { calls, state };

        let target = page.call("Target.createTarget", json!({ "url": "about:blank" })).await?;
        let target = target["targetId"].as_str().context("the browser opened no page")?.to_string();
        page.state.send_modify(|state| state.main_frame = target.clone());
        let attached = page.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true })).await?;
        let session = SessionId::new(attached["sessionId"].as_str().context("the page did not open")?);
        page.state.send_modify(|state| state.session = Some(session));

        let metrics = json!({ "width": width, "height": height, "deviceScaleFactor": 1, "mobile": false });
        for (method, params) in [
            ("Page.enable", json!({})),
            ("Page.setLifecycleEventsEnabled", json!({ "enabled": true })),
            ("Network.enable", json!({})),
            ("Emulation.setDeviceMetricsOverride", metrics),
            // A page in a window behind others would otherwise ignore the keyboard.
            ("Emulation.setFocusEmulationEnabled", json!({ "enabled": true })),
        ] {
            page.call(method, params).await?;
        }
        Ok(page)
    }

    pub async fn call(&self, method: &'static str, params: Value) -> Result<Value> {
        let session = self.state.borrow().session.clone();
        self.send(method, session, params).await
    }

    /// A call to the browser instead of the page. Works after the page was closed too.
    pub async fn call_browser(&self, method: &'static str, params: Value) -> Result<Value> {
        self.send(method, None, params).await
    }

    async fn send(&self, method: &'static str, session: Option<SessionId>, params: Value) -> Result<Value> {
        let (reply, answer) = oneshot::channel();
        // A call that cannot be sent is dropped with its `reply`, which ends the wait below.
        let _ = self.calls.send(Call { method, session, params, reply });
        match tokio::time::timeout(CALL_TIMEOUT, answer).await {
            Ok(answer) => answer.unwrap_or_else(|_| Err(page_closed())),
            Err(_) => bail!("The browser did not answer within {}s ({method})", CALL_TIMEOUT.as_secs()),
        }
    }

    /// The value of a JavaScript expression.
    pub async fn evaluate(&self, expression: &str) -> Result<Value> {
        let params = json!({ "expression": expression, "returnByValue": true, "userGesture": true });
        let mut answer = self.call("Runtime.evaluate", params).await?;
        let exception = &answer["exceptionDetails"];
        if !exception.is_null() {
            let description = exception["exception"]["description"].as_str().or(exception["text"].as_str());
            // The first line says what went wrong, the rest is a stack trace of our own script.
            let line = description.and_then(|text| text.lines().next()).unwrap_or("the script failed");
            return Err(ScriptError(line.to_string()).into());
        }
        Ok(answer["result"]["value"].take())
    }

    pub fn is_closed(&self) -> bool {
        self.state.borrow().closed
    }

    pub fn state(&self) -> watch::Ref<'_, PageState> {
        self.state.borrow()
    }

    /// Wait until the page's state is as wanted. Fails when the page is closed first.
    pub async fn wait(&self, wanted: impl Fn(&PageState) -> bool) -> Result<()> {
        let mut state = self.state.subscribe();
        let reached = state.wait_for(|state| state.closed || wanted(state)).await?;
        if reached.closed { Err(page_closed()) } else { Ok(()) }
    }
}

fn page_closed() -> anyhow::Error {
    anyhow!("The browser page was closed")
}

/// Carries calls and events between the browser and the page until either is gone.
async fn drive(
    mut connection: Connection<CdpJsonEventMessage>,
    mut calls: UnboundedReceiver<Call>,
    state: Arc<watch::Sender<PageState>>,
) {
    let mut waiting = HashMap::new();
    loop {
        tokio::select! {
            call = calls.recv() => {
                let Some(call) = call else { break };
                if let Ok(id) = connection.submit_command(call.method.into(), call.session, call.params) {
                    waiting.insert(id, call.reply);
                }
            }
            message = connection.next() => match message {
                Some(Ok(Message::Response(response))) => {
                    if let Some(reply) = waiting.remove(&response.id) {
                        let _ = reply.send(match response.error {
                            Some(error) => Err(anyhow!(error.message)),
                            None => Ok(response.result.unwrap_or_default()),
                        });
                    }
                }
                Some(Ok(Message::Event(event))) => {
                    if event.method == "Page.javascriptDialogOpening" {
                        // Only the question whether to leave the page is answered with yes.
                        let answer = json!({ "accept": event.params["type"] == "beforeunload" });
                        let session = state.borrow().session.clone();
                        let _ = connection.submit_command("Page.handleJavaScriptDialog".into(), session, answer);
                        continue;
                    }
                    if state.send_if_modified(|state| state.apply(&event.method, &event.params))
                        && state.borrow().closed
                    {
                        waiting.clear();
                    }
                }
                // A message that is not valid JSON says nothing about the next one.
                Some(Err(CdpError::InvalidMessage(..))) => {}
                Some(Err(_)) | None => break,
            }
        }
    }
    state.send_modify(|state| state.closed = true);
}

impl PageState {
    /// Take in an event; returns whether it changed anything.
    fn apply(&mut self, method: &str, event: &Value) -> bool {
        let id = |value: &Value| value.as_str().unwrap_or_default().to_string();
        match method {
            // The main document's request has the id of its loader. A redirect repeats the event.
            "Network.requestWillBeSent"
                if event["frameId"] == *self.main_frame && event["requestId"] == event["loaderId"] =>
            {
                self.begin(id(&event["loaderId"]));
            }
            "Network.responseReceived" if event["requestId"] == *self.loader => {
                self.status = event["response"]["status"].as_i64();
            }
            "Network.loadingFailed" if event["requestId"] == *self.loader => self.settled = true,
            "Page.lifecycleEvent" if event["frameId"] == *self.main_frame => {
                // Pages like about:blank are never requested.
                if event["name"] == "init" {
                    self.begin(id(&event["loaderId"]));
                } else if event["name"] == "DOMContentLoaded" && event["loaderId"] == *self.loader {
                    self.settled = true;
                } else {
                    return false;
                }
            }
            // Going back can show a page that was kept, complete as it was.
            "Page.frameNavigated"
                if event["type"] == "BackForwardCacheRestore" && event["frame"]["id"] == *self.main_frame =>
            {
                self.begin(id(&event["frame"]["loaderId"]));
                self.settled = true;
            }
            "Inspector.targetCrashed" | "Target.detachedFromTarget" => self.closed = true,
            _ => return false,
        }
        true
    }

    fn begin(&mut self, loader: String) {
        if loader != self.loader {
            self.loader = loader;
            self.navigations += 1;
            self.status = None;
            self.settled = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_main_document_settles_the_page() {
        let mut state = PageState { main_frame: "main".into(), ..Default::default() };
        let request = |loader: &str, frame: &str, request: &str| json!({ "requestId": request, "loaderId": loader, "frameId": frame });
        let lifecycle = |name: &str, loader: &str| json!({ "frameId": "main", "loaderId": loader, "name": name });

        assert!(state.apply("Page.lifecycleEvent", &lifecycle("init", "blank")));
        assert!(state.apply("Page.lifecycleEvent", &lifecycle("DOMContentLoaded", "blank")));
        assert!(state.settled && state.navigations == 1);

        state.apply("Network.requestWillBeSent", &request("a", "main", "a"));
        assert!(!state.settled && state.navigations == 2);
        // An image, a frame, and the page before it change nothing.
        assert!(!state.apply("Network.requestWillBeSent", &request("a", "main", "image")));
        assert!(!state.apply("Network.requestWillBeSent", &request("f", "frame", "f")));
        assert!(!state.apply("Page.lifecycleEvent", &lifecycle("DOMContentLoaded", "blank")));
        assert!(!state.settled && state.navigations == 2);

        state.apply("Network.responseReceived", &json!({ "requestId": "a", "response": { "status": 404 } }));
        state.apply("Page.lifecycleEvent", &lifecycle("init", "a"));
        state.apply("Page.lifecycleEvent", &lifecycle("DOMContentLoaded", "a"));
        assert!(state.settled && state.navigations == 2 && state.status == Some(404));

        state.apply("Network.requestWillBeSent", &request("b", "main", "b"));
        assert!(!state.settled && state.status.is_none());
        state.apply("Network.loadingFailed", &json!({ "requestId": "b" }));
        assert!(state.settled && !state.closed);
        assert!(state.apply("Inspector.targetCrashed", &json!({})) && state.closed);
    }
}
