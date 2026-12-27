//! A local HTTP server with canned replies, and tools that record their calls.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::ToolProvider;

pub struct Reply {
    status: u16,
    content_type: &'static str,
    body: String,
}

impl Reply {
    pub fn json(status: u16, body: &str) -> Reply {
        Reply { status, content_type: "application/json", body: body.into() }
    }

    /// A stream of server-sent events, one per item.
    pub fn events(events: &[&str]) -> Reply {
        let body = events.iter().map(|event| format!("data: {event}\n\n")).collect();
        Reply { status: 200, content_type: "text/event-stream", body }
    }
}

pub struct Request {
    /// The request line and headers, in lower case.
    pub head: String,
    pub body: Value,
}

pub struct FakeServer {
    pub url: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl FakeServer {
    /// Answers one request per reply, in order.
    pub async fn start(replies: Vec<Reply>) -> FakeServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        tokio::spawn(async move {
            for reply in replies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_request(&mut socket).await;
                seen.lock().unwrap().push(request);
                let head = format!(
                    "HTTP/1.1 {} X\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    reply.status,
                    reply.content_type,
                    reply.body.len()
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                // Two writes, split at an odd place.
                let (first, second) = reply.body.as_bytes().split_at(reply.body.len() / 3);
                socket.write_all(first).await.unwrap();
                tokio::time::sleep(Duration::from_millis(5)).await;
                socket.write_all(second).await.unwrap();
            }
        });
        FakeServer { url, requests }
    }

    pub fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

async fn read_request(socket: &mut TcpStream) -> Request {
    let mut bytes = Vec::new();
    loop {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let head = head.to_lowercase();
            let length = head
                .split_once("content-length: ")
                .map_or(0, |(_, rest)| rest.lines().next().unwrap().trim().parse::<usize>().unwrap());
            if body.len() >= length {
                return Request { head, body: serde_json::from_str(body).unwrap_or_default() };
            }
        }
        assert_ne!(socket.read_buf(&mut bytes).await.unwrap(), 0, "the request was cut short");
    }
}

/// One tool, `echo`, which returns its arguments; any other name is an error.
#[derive(Default)]
pub struct FakeTools {
    pub calls: Mutex<Vec<(String, Value)>>,
}

#[async_trait]
impl ToolProvider for FakeTools {
    fn definitions(&self) -> Vec<Value> {
        vec![json!({"name": "echo", "description": "Echo", "parameters": {"type": "object", "properties": {}}})]
    }

    async fn execute(&self, name: &str, args: Map<String, Value>) -> Value {
        self.calls.lock().unwrap().push((name.into(), args.clone().into()));
        match name {
            "echo" => json!({"echo": args}),
            _ => json!({"error": format!("No implementation found for tool: {name}")}),
        }
    }

    async fn cleanup(&self) {}

    fn revoke_approvals(&self) {}
}
