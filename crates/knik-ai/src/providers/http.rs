//! Requests to a provider's API: the shared client, retries, readable errors and server-sent events.

use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Error, Result, anyhow, bail};
use reqwest::{Client, RequestBuilder, Response, StatusCode, header::RETRY_AFTER};
use serde_json::Value;
use tracing::warn;

const RETRIES: u32 = 2;
const LIST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ERROR_CHARS: usize = 500;

/// A stream may run for as long as the model writes; the read timeout only ends one that went silent.
static CLIENT: LazyLock<Client> = LazyLock::new(|| {
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(600))
        .build()
        .unwrap_or_default()
});

pub fn client() -> &'static Client {
    &CLIENT
}

/// Send a request, trying again after a failure that usually passes. `secret` is kept out of the error text.
pub async fn send(request: RequestBuilder, secret: &str) -> Result<Response> {
    let request = request.build().map_err(connection_error)?;
    let mut wait = Duration::from_millis(500);
    let mut attempt = 0;
    loop {
        let retry = attempt < RETRIES;
        let copy = request.try_clone().context("the request cannot be repeated")?;
        match client().execute(copy).await {
            Ok(response) if response.status().is_success() => return Ok(response),
            Ok(response) if retry && is_temporary(response.status()) => {
                wait = retry_after(&response).unwrap_or(wait);
                warn!("The AI API answered HTTP {}; trying again", response.status());
            }
            Ok(response) => return Err(api_error(response, secret).await),
            Err(e) if retry && e.is_request() && !e.is_timeout() => {
                warn!("{}; trying again", connection_error(e));
            }
            Err(e) => return Err(connection_error(e)),
        }
        tokio::time::sleep(wait).await;
        wait *= 2;
        attempt += 1;
    }
}

/// A short request for a list of models.
pub async fn get_json(request: RequestBuilder, secret: &str) -> Result<Value> {
    let response = request.timeout(LIST_TIMEOUT).send().await.map_err(connection_error)?;
    if !response.status().is_success() {
        return Err(api_error(response, secret).await);
    }
    response.json().await.map_err(connection_error)
}

fn is_temporary(status: StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 409 | 429) || status.is_server_error()
}

fn retry_after(response: &Response) -> Option<Duration> {
    let seconds: f64 = response.headers().get(RETRY_AFTER)?.to_str().ok()?.parse().ok()?;
    (0.0..=60.0).contains(&seconds).then(|| Duration::from_secs_f64(seconds))
}

async fn api_error(response: Response, secret: &str) -> Error {
    let status = response.status();
    let text = error_text(&response.text().await.unwrap_or_default(), secret);
    anyhow!("HTTP {status}: {text}")
}

/// The whole cause chain in one line, as reqwest's own message hides it, and without the URL.
fn connection_error(error: reqwest::Error) -> Error {
    anyhow!("{:#}", Error::from(error.without_url()))
}

/// The message in an API's error body, whichever of the usual shapes it has, else the body itself, without `secret`.
fn error_text(body: &str, secret: &str) -> String {
    let parsed: Value = serde_json::from_str(body).unwrap_or_default();
    // Google wraps the error in a list on some endpoints.
    let parsed = parsed.get(0).unwrap_or(&parsed);
    let error = &parsed["error"];
    let message = [&error["message"], error, &parsed["message"], &parsed["detail"]].into_iter().find_map(Value::as_str);
    let message = message.unwrap_or(body.trim());
    let message = if secret.is_empty() { message.to_string() } else { message.replace(secret, "***") };
    message.chars().take(MAX_ERROR_CHARS).collect()
}

/// Pass each JSON event of the response to `on_event` until the stream ends. An error the API sends in the stream is
/// an error here.
pub async fn read_events(mut response: Response, secret: &str, mut on_event: impl FnMut(&Value) + Send) -> Result<()> {
    let mut parser = SseParser::default();
    let mut received = false;
    loop {
        let chunk = response.chunk().await.map_err(connection_error)?;
        let mut events = match &chunk {
            Some(bytes) => parser.push(bytes),
            None => parser.finish(),
        };
        if chunk.is_none() && events.is_empty() && !received {
            // A server that cannot stream answers with one plain JSON body.
            events.push(std::mem::take(&mut parser.other));
        }
        for data in events {
            if data == "[DONE]" {
                return Ok(());
            }
            let event: Value = serde_json::from_str(&data)
                .with_context(|| format!("The API sent an unreadable reply: {data:.200}"))?;
            if event.get("error").is_some_and(|error| !error.is_null()) {
                bail!("{}", error_text(&data, secret));
            }
            received = true;
            on_event(&event);
        }
        if chunk.is_none() {
            return Ok(());
        }
    }
}

/// Splits server-sent events out of a byte stream. It works on whole lines, so a chunk may end anywhere, even inside
/// a character.
#[derive(Default)]
struct SseParser {
    pending: Vec<u8>,
    data: Vec<String>,
    /// Every line that is not data.
    other: String,
}

impl SseParser {
    fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            events.extend(self.line(&line));
        }
        events
    }

    /// The last event, when the stream ends without the blank line that closes one.
    fn finish(&mut self) -> Vec<String> {
        let last = std::mem::take(&mut self.pending);
        self.line(&last).or_else(|| self.line(b"")).into_iter().collect()
    }

    /// The event this line completes, if it does.
    fn line(&mut self, line: &[u8]) -> Option<String> {
        let line = String::from_utf8_lossy(line);
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            return (!self.data.is_empty()).then(|| std::mem::take(&mut self.data).join("\n"));
        }
        match line.strip_prefix("data:") {
            Some(data) => self.data.push(data.strip_prefix(' ').unwrap_or(data).to_string()),
            None => self.other.push_str(line),
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::testing::{FakeServer, Reply};

    #[test]
    fn events_survive_any_chunk_boundary() {
        let stream = ": ping\r\n\r\ndata: {\"t\":\"héllo 日本 🎉\"}\r\n\r\nevent: x\ndata:one\ndata: two\n\ndata: last";
        let expected = ["{\"t\":\"héllo 日本 🎉\"}", "one\ntwo", "last"];
        for size in 1..=stream.len() {
            let mut parser = SseParser::default();
            let mut events: Vec<String> = stream.as_bytes().chunks(size).flat_map(|c| parser.push(c)).collect();
            events.extend(parser.finish());
            assert_eq!(events, expected, "chunks of {size} bytes");
        }
    }

    #[test]
    fn error_text_reads_the_usual_shapes() {
        for (body, expected) in [
            (r#"{"error":{"message":"bad key","code":401}}"#, "bad key"),
            (r#"[{"error":{"message":"bad key"}}]"#, "bad key"),
            (r#"{"error":"model not found"}"#, "model not found"),
            (r#"{"detail":"nope"}"#, "nope"),
            ("<html>502</html>\n", "<html>502</html>"),
        ] {
            assert_eq!(error_text(body, ""), expected);
        }
        assert_eq!(error_text(&"é".repeat(900), "").chars().count(), MAX_ERROR_CHARS);
    }

    #[tokio::test]
    async fn errors_carry_the_status_and_text_but_not_the_key() {
        let server = FakeServer::start(vec![Reply::json(401, r#"{"error":{"message":"Wrong key sk-secret"}}"#)]).await;
        let error = send(client().get(&server.url), "sk-secret").await.unwrap_err();
        assert_eq!(error.to_string(), "HTTP 401 Unauthorized: Wrong key ***");
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_temporary_failure_is_tried_again() {
        let server = FakeServer::start(vec![Reply::json(503, "{}"), Reply::json(200, "{}")]).await;
        assert!(send(client().get(&server.url), "").await.is_ok());
        assert_eq!(server.requests().len(), 2);
    }

    #[tokio::test]
    async fn an_error_inside_the_stream_is_an_error() {
        let error = r#"{"error":{"message":"overloaded k1"}}"#;
        let server = FakeServer::start(vec![Reply::events(&[error]), Reply::json(200, error)]).await;
        for _ in 0..2 {
            let response = send(client().get(&server.url), "").await.unwrap();
            assert_eq!(read_events(response, "k1", |_| {}).await.unwrap_err().to_string(), "overloaded ***");
        }
    }
}
