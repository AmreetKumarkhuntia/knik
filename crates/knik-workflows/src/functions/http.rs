//! The HTTP functions. Redirects are not followed; like any other status that is not a success they are an error.

use std::time::{Duration, Instant};

use reqwest::header::{CONTENT_TYPE, LOCATION};
use reqwest::{Client, Method, RequestBuilder, Response, redirect};
use serde_json::{Map, Value, json};

use super::{dict, number, text};

/// `{"status_code", "headers", "duration_ms", "content"}`, plus `data` when the response is JSON.
pub(super) async fn get(url: Value, headers: Option<Value>, timeout: Option<Value>) -> Result<Value, String> {
    let url = text("url", url)?;
    let sent = async {
        let (mut result, content, is_json) = send(build(Method::GET, &url, headers, timeout)?).await?;
        if is_json {
            result.insert("data".into(), parse(&content)?);
        }
        result.insert("content".into(), if content.is_empty() { Value::Null } else { content.into() });
        Ok(result.into())
    };
    sent.await.map_err(|e: String| format!("HTTP GET failed: {e}"))
}

/// `{"status_code", "headers", "duration_ms"}`, plus `content` and `data` (null unless JSON) when there is a body.
pub(super) async fn request(
    method: &str,
    url: Value,
    data: Option<Value>,
    headers: Option<Value>,
    timeout: Option<Value>,
) -> Result<Value, String> {
    let url = text("url", url)?;
    let sends_data = matches!(method, "POST" | "PUT");
    let http_method = match method {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "DELETE" => Method::DELETE,
        _ => return Err(format!("Unsupported HTTP method: {method}")),
    };
    let sent = async {
        let mut request = build(http_method, &url, headers, timeout)?;
        if let Some(data) = data.filter(|data| sends_data && !data.is_null()) {
            request = request.json(&data);
        }
        let (mut result, content, is_json) = send(request).await?;
        if !content.is_empty() {
            let data = if is_json { parse(&content)? } else { Value::Null };
            result.insert("content".into(), content.into());
            result.insert("data".into(), data);
        }
        Ok(result.into())
    };
    sent.await.map_err(|e: String| format!("HTTP {method} failed: {e}"))
}

/// The timeout (30 seconds unless given, none when null) bounds connecting and each wait for data, not the whole call.
fn build(method: Method, url: &str, headers: Option<Value>, timeout: Option<Value>) -> Result<RequestBuilder, String> {
    let mut client =
        Client::builder().redirect(redirect::Policy::none()).user_agent(concat!("knik/", env!("CARGO_PKG_VERSION")));
    let timeout = timeout.unwrap_or(json!(30));
    if !timeout.is_null() {
        let timeout = Duration::try_from_secs_f64(number("timeout", &timeout)?).map_err(|e| e.to_string())?;
        client = client.connect_timeout(timeout).read_timeout(timeout);
    }
    let mut request = client.build().map_err(describe)?.request(method, url);
    for (name, value) in dict("headers", headers.filter(|h| !h.is_null()).unwrap_or(json!({})))? {
        request = request.header(&name, text(&format!("headers.{name}"), value)?);
    }
    Ok(request)
}

/// The common fields, the body, and whether it is declared to be JSON.
async fn send(request: RequestBuilder) -> Result<(Map<String, Value>, String, bool), String> {
    let started = Instant::now();
    let response = request.send().await.map_err(describe)?;
    let problem = status_problem(&response);
    let status = response.status().as_u16();
    let mut headers = Map::new();
    for name in response.headers().keys() {
        let values = response.headers().get_all(name).iter().map(|v| String::from_utf8_lossy(v.as_bytes()));
        headers.insert(name.to_string(), values.collect::<Vec<_>>().join(", ").into());
    }
    let content_type = response.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let is_json = content_type.starts_with("application/json");
    let content = response.text().await.map_err(describe)?;
    let duration_ms = started.elapsed().as_millis() as u64;
    if let Some(problem) = problem {
        return Err(problem);
    }
    let result = Map::from_iter([
        ("status_code".to_string(), status.into()),
        ("headers".to_string(), headers.into()),
        ("duration_ms".to_string(), duration_ms.into()),
    ]);
    Ok((result, content, is_json))
}

/// Why the status is not a success.
fn status_problem(response: &Response) -> Option<String> {
    let status = response.status();
    let kind = match status.as_u16() {
        200..300 => return None,
        100..200 => "Informational response",
        300..400 => "Redirect response",
        400..500 => "Client error",
        _ => "Server error",
    };
    let mut problem = format!("{kind} '{status}' for url '{}'", response.url());
    if let Some(location) = response.headers().get(LOCATION).filter(|_| status.is_redirection()) {
        problem += &format!("\nRedirect location: '{}'", String::from_utf8_lossy(location.as_bytes()));
    }
    Some(problem)
}

fn parse(content: &str) -> Result<Value, String> {
    serde_json::from_str(content).map_err(|e| format!("the response is not valid JSON: {e}"))
}

/// With the causes, which reqwest's own message leaves out.
fn describe(error: reqwest::Error) -> String {
    format!("{:#}", anyhow::Error::from(error))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::functions::call;

    /// A server that answers one request with `response`; gives its URL and, once asked, the request it got.
    async fn serve(response: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/items", listener.local_addr().unwrap());
        let served = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = String::new();
            let mut buffer = [0; 4096];
            loop {
                let read = stream.read(&mut buffer).await.unwrap();
                request += std::str::from_utf8(&buffer[..read]).unwrap();
                let Some((head, body)) = request.split_once("\r\n\r\n") else { continue };
                let length = head.lines().find_map(|line| line.strip_prefix("content-length: "));
                if body.len() >= length.map_or(0, |n| n.parse().unwrap()) {
                    break;
                }
            }
            stream.write_all(response.as_bytes()).await.unwrap();
            request
        });
        (url, served)
    }

    async fn run(name: &str, params: Value) -> Result<Value, String> {
        call(name, params.as_object().unwrap().clone()).await
    }

    #[tokio::test]
    async fn get_reads_json() {
        let (url, served) =
            serve("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 7\r\nX-A: 1\r\nX-A: 2\r\n\r\n{\"a\":1}").await;
        let result = run("http_get", json!({"url": url, "headers": {"X-Key": "k"}})).await.unwrap();
        assert_eq!(
            (&result["status_code"], &result["data"], &result["content"]),
            (&json!(200), &json!({"a": 1}), &json!("{\"a\":1}"))
        );
        assert_eq!(result["headers"]["x-a"], "1, 2");
        let request = served.await.unwrap();
        assert!(request.starts_with("GET /items HTTP/1.1") && request.contains("x-key: k"), "{request}");
    }

    #[tokio::test]
    async fn request_sends_json_and_tells_about_failures() {
        let (url, served) = serve("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\nok").await;
        let result = run("http_request", json!({"method": "put", "url": url, "data": {"a": 1}})).await.unwrap();
        assert_eq!((&result["content"], &result["data"]), (&json!("ok"), &json!(null)));
        let request = served.await.unwrap();
        assert!(request.starts_with("PUT ") && request.ends_with("{\"a\":1}"), "{request}");

        let (url, _served) = serve("HTTP/1.1 302 Found\r\nLocation: /other\r\nContent-Length: 0\r\n\r\n").await;
        let error = run("http_post", json!({"url": url})).await.unwrap_err();
        assert_eq!(
            error,
            format!("HTTP POST failed: Redirect response '302 Found' for url '{url}'\nRedirect location: '/other'")
        );
    }

    #[tokio::test]
    async fn a_silent_server_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let error = run("http_get", json!({"url": url, "timeout": 0.2})).await.unwrap_err();
        assert!(error.starts_with("HTTP GET failed: ") && error.contains("timed out"), "{error}");
    }
}
