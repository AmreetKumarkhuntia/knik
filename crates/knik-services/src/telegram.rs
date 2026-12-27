use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use futures::StreamExt;
use futures::stream::BoxStream;
use knik_core::config::Config;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;

const BASE_URL: &str = "https://api.telegram.org";
const MAX_MESSAGE_LENGTH: usize = 4096;
const DRAFT_INTERVAL: Duration = Duration::from_millis(500);
/// How long Telegram holds a getUpdates request open while there is nothing new.
const POLL_SECONDS: u64 = 10;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// A longer flood wait than this fails the message instead.
const MAX_FLOOD_WAIT: u64 = 60;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MessageResult {
    pub success: bool,
    pub message_id: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct IncomingMessage {
    pub chat_id: String,
    pub text: String,
    pub message_id: Option<String>,
    pub sender_id: Option<String>,
    pub sender_name: Option<String>,
}

/// An entry in the bot's Telegram command menu.
#[derive(Clone, Debug, PartialEq)]
pub struct BotCommand {
    pub name: String,
    pub description: String,
}

pub struct TelegramClient {
    api: Option<Api>,
    polling: Mutex<Option<JoinHandle<()>>>,
}

impl TelegramClient {
    /// `None` uses the KNIK_TELEGRAM_BOT_TOKEN setting.
    pub fn new(token: Option<String>) -> Self {
        Self::with_base_url(token, BASE_URL)
    }

    fn with_base_url(token: Option<String>, base_url: &str) -> Self {
        let token = token.filter(|token| !token.is_empty()).or_else(|| Config::current().telegram_bot_token.clone());
        let api = token
            .filter(|token| !token.is_empty())
            .map(|token| Api { http: reqwest::Client::new(), url: format!("{base_url}/bot{token}") });
        match api {
            Some(_) => tracing::info!("TelegramClient initialized"),
            None => tracing::warn!("KNIK_TELEGRAM_BOT_TOKEN not set. TelegramClient is unconfigured."),
        }
        TelegramClient { api, polling: Mutex::default() }
    }

    /// Start long polling; each message is sent to `messages`. Fails when there is no token or Telegram refuses it.
    pub async fn start(&self, messages: UnboundedSender<IncomingMessage>) -> Result<()> {
        let api = self.api.clone().context("Cannot start TelegramClient: not configured (missing bot token)")?;

        tracing::info!("TelegramClient starting long-polling...");
        let bot = api.call("getMe", &json!({})).await?;
        let username = bot["username"].as_str().unwrap_or_default().to_string();
        // This also removes a webhook, which would make every getUpdates call fail.
        api.call("deleteWebhook", &json!({ "drop_pending_updates": true })).await?;

        let polling = tokio::spawn(poll(api, username, messages));
        if let Some(previous) = self.polling.lock().unwrap().replace(polling) {
            previous.abort();
        }
        Ok(())
    }

    pub async fn stop(&self) {
        let polling = self.polling.lock().unwrap().take();
        if let Some(polling) = polling {
            tracing::info!("TelegramClient stopping...");
            polling.abort();
            let _ = polling.await;
        }
    }

    /// Send text, in several messages when it is too long for one.
    pub async fn send_message(&self, chat_id: &str, text: &str, reply_to: Option<&str>) -> MessageResult {
        let Some(api) = &self.api else { return not_configured() };
        delivery(api.send_chunks(chat_id, text, reply_to).await, "send_message")
    }

    /// Show the text while it is produced, then send it.
    pub async fn send_stream(&self, chat_id: &str, mut text: BoxStream<'static, String>) -> MessageResult {
        let Some(api) = &self.api else { return not_configured() };

        // sendMessageDraft only works in private chats, and private chat ids are the positive ones.
        let private_chat = chat_id.parse::<i64>().ok().filter(|id| *id > 0);
        // Telegram animates the updates of one id as one draft, so it only has to differ from the last stream's.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let draft_id = now.as_millis() % i32::MAX as u128 + 1;
        let mut reply = String::new();
        let mut last_draft: Option<Instant> = None;
        let mut draft_warned = false;

        while let Some(chunk) = text.next().await {
            reply.push_str(&chunk);
            let Some(id) = private_chat else { continue };
            if last_draft.is_some_and(|at| at.elapsed() < DRAFT_INTERVAL) {
                continue;
            }
            last_draft = Some(Instant::now());
            let draft = json!({ "chat_id": id, "draft_id": draft_id as i64, "text": reply });
            if let Err(e) = api.call("sendMessageDraft", &draft).await
                && !draft_warned
            {
                // Once per stream: a broken draft fails on every update and would flood the log.
                tracing::warn!("Telegram draft update failed for chat {chat_id}: {e}");
                draft_warned = true;
            }
        }

        // Telegram refuses a message with no visible text, so whitespace alone is nothing to send.
        if reply.trim().is_empty() {
            return MessageResult { success: true, ..Default::default() };
        }
        delivery(api.send_chunks(chat_id, &reply, None).await, "send_stream")
    }

    /// Publish the command menu Telegram shows users. A failure is only logged.
    pub async fn register_commands(&self, commands: &[BotCommand]) {
        let Some(api) = &self.api else { return };
        let menu: Vec<Value> =
            commands.iter().map(|c| json!({ "command": c.name, "description": c.description })).collect();
        match api.call("setMyCommands", &json!({ "commands": menu })).await {
            Ok(_) => tracing::info!("Registered {} commands with Telegram", commands.len()),
            Err(e) => tracing::warn!("Telegram set_my_commands failed: {e}"),
        }
    }
}

fn not_configured() -> MessageResult {
    MessageResult { error: Some("TelegramClient is not configured".into()), ..Default::default() }
}

fn delivery(sent: Result<Option<String>>, what: &str) -> MessageResult {
    match sent {
        Ok(message_id) => MessageResult { success: true, message_id, error: None },
        Err(e) => {
            tracing::error!("Telegram {what} failed: {e}");
            MessageResult { error: Some(e.to_string()), ..Default::default() }
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum ApiError {
    #[error("Telegram refused the bot token: {0}")]
    InvalidToken(String),
    #[error("Flood control exceeded. Retry in {0} seconds")]
    RetryAfter(u64),
    #[error("Timed out")]
    TimedOut,
    #[error("{0}")]
    Other(String),
}

impl From<reqwest::Error> for ApiError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            return ApiError::TimedOut;
        }
        // The URL holds the bot token.
        ApiError::Other(format!("{:#}", anyhow::Error::from(error.without_url())))
    }
}

#[derive(Clone)]
struct Api {
    http: reqwest::Client,
    /// Holds the bot token: never log it.
    url: String,
}

impl Api {
    async fn call(&self, method: &str, params: &Value) -> Result<Value, ApiError> {
        let request = self.http.post(format!("{}/{method}", self.url)).timeout(REQUEST_TIMEOUT).json(params);
        let response = request.send().await?;
        let status = response.status();
        let mut body: Value = serde_json::from_slice(&response.bytes().await?).unwrap_or_default();
        if status.is_success() && body["ok"] == true {
            return Ok(body["result"].take());
        }

        let message = body["description"].as_str().map_or_else(|| format!("HTTP {status}"), str::to_string);
        Err(match (status.as_u16(), body["parameters"]["retry_after"].as_u64()) {
            (_, Some(seconds)) => ApiError::RetryAfter(seconds),
            // Telegram answers 404 to a token that is not even well-formed.
            (401 | 404, None) => ApiError::InvalidToken(message),
            _ => ApiError::Other(message),
        })
    }

    /// Returns the id of the last message sent.
    async fn send_chunks(&self, chat_id: &str, text: &str, reply_to: Option<&str>) -> Result<Option<String>> {
        let chat_id: i64 = chat_id.parse().with_context(|| format!("invalid chat id '{chat_id}'"))?;
        let mut message_id = None;
        for chunk in chunk_text(text, MAX_MESSAGE_LENGTH) {
            let mut params = json!({ "chat_id": chat_id, "text": chunk });
            if let Some(id) = reply_to.and_then(|id| id.parse::<i64>().ok()) {
                params["reply_parameters"] = json!({ "message_id": id });
            }
            message_id = id_of(&self.send(&params).await?["message_id"]);
        }
        Ok(message_id)
    }

    /// sendMessage, waiting when Telegram asks to slow down (a group takes about 20 messages a minute).
    async fn send(&self, params: &Value) -> Result<Value, ApiError> {
        for _ in 0..3 {
            match self.call("sendMessage", params).await {
                Err(ApiError::RetryAfter(seconds)) if seconds <= MAX_FLOOD_WAIT => {
                    tracing::info!("Telegram rate limit hit. Retrying after {seconds} seconds");
                    tokio::time::sleep(Duration::from_secs(seconds)).await;
                }
                result => return result,
            }
        }
        self.call("sendMessage", params).await
    }
}

async fn poll(api: Api, username: String, messages: UnboundedSender<IncomingMessage>) {
    let mut offset = 0;
    let mut backoff = 0.0;
    loop {
        let wait = match api.call("getUpdates", &json!({ "offset": offset, "timeout": POLL_SECONDS })).await {
            Ok(updates) => {
                backoff = 0.0;
                for update in updates.as_array().into_iter().flatten() {
                    // Asking for the ids after this one confirms it.
                    offset = update["update_id"].as_i64().map_or(offset, |id| id + 1);
                    if let Some(message) = incoming(update, &username)
                        && messages.send(message).is_err()
                    {
                        return;
                    }
                }
                continue;
            }
            Err(ApiError::InvalidToken(e)) => {
                tracing::error!("Telegram no longer accepts the bot token, polling stopped: {e}");
                return;
            }
            Err(ApiError::TimedOut) => {
                tracing::debug!("Polling for updates timed out");
                continue;
            }
            Err(ApiError::RetryAfter(seconds)) => {
                tracing::warn!("Telegram rate limit hit while polling. Retrying after {seconds} seconds");
                seconds as f64 + 0.5
            }
            Err(e) => {
                tracing::error!("Exception happened while polling for updates: {e}");
                backoff = if backoff == 0.0 { 1.0 } else { f64::min(30.0, 1.5 * backoff) };
                backoff
            }
        };
        tokio::time::sleep(Duration::from_secs_f64(wait)).await;
    }
}

/// The new text message an update carries. Edits, channel posts and messages without text are not delivered.
fn incoming(update: &Value, username: &str) -> Option<IncomingMessage> {
    let message = &update["message"];
    let text = message["text"].as_str().filter(|text| !text.is_empty())?;
    let sender = &message["from"];
    let sender_name = sender["first_name"].as_str().map(|first| match sender["last_name"].as_str() {
        Some(last) => format!("{first} {last}"),
        None => first.to_string(),
    });
    // Telegram sends /start when a user first opens the bot; the bot answers it as a fresh session.
    let text = if is_start_command(message, text, username) { "/new" } else { text };
    Some(IncomingMessage {
        chat_id: id_of(&message["chat"]["id"])?,
        text: text.to_string(),
        message_id: id_of(&message["message_id"]),
        sender_id: id_of(&sender["id"]),
        sender_name,
    })
}

/// `/start` or `/start@username`, with or without arguments; in a group another bot's /start is not ours.
fn is_start_command(message: &Value, text: &str, username: &str) -> bool {
    let entity = &message["entities"][0];
    if entity["type"] != "bot_command" || entity["offset"] != 0 {
        return false;
    }
    let length = entity["length"].as_u64().unwrap_or_default() as usize;
    let command = text.get(1..length).unwrap_or_default();
    let (name, bot) = command.split_once('@').unwrap_or((command, username));
    name.eq_ignore_ascii_case("start") && bot.eq_ignore_ascii_case(username)
}

fn id_of(value: &Value) -> Option<String> {
    value.as_i64().map(|id| id.to_string())
}

/// Splits text into messages of at most `max_length` characters, after a newline or space near the end if it can.
fn chunk_text(text: &str, max_length: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut remaining = text;
    // The byte offset of the first character that does not fit; `None` when everything does.
    while let Some((end, _)) = remaining.char_indices().nth(max_length) {
        let window = &remaining[..end];
        let split = split_point(window, '\n', 500).or_else(|| split_point(window, ' ', 200)).unwrap_or(end);
        chunks.push(remaining[..split].trim_end().to_string());
        remaining = remaining[split..].trim_start();
    }
    if !remaining.is_empty() || chunks.is_empty() {
        chunks.push(remaining.to_string());
    }
    chunks
}

/// The byte offset after the last `separator` within the last `reach` characters of `window`.
fn split_point(window: &str, separator: char, reach: usize) -> Option<usize> {
    let from_end = window.chars().rev().take(reach.saturating_sub(1)).position(|c| c == separator)?;
    window.char_indices().rev().nth(from_end).map(|(at, c)| at + c.len_utf8())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::unbounded_channel;

    const TOKEN: &str = "123456:SECRET";

    type Calls = Arc<Mutex<Vec<(String, Value)>>>;

    /// A Bot API that answers each call with `reply(method, how many times it was called before)`.
    async fn fake_api(reply: impl Fn(&str, usize) -> (u16, Value) + Send + 'static) -> (TelegramClient, Calls) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let calls = Calls::default();
        let log = calls.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let (path, body) = loop {
                    socket.read_buf(&mut request).await.unwrap();
                    let text = String::from_utf8_lossy(&request);
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    if let Ok(body) = serde_json::from_str::<Value>(body) {
                        break (head.split(' ').nth(1).unwrap().to_string(), body);
                    }
                };
                let method = path.strip_prefix(&format!("/bot{TOKEN}/")).unwrap().to_string();
                let before = log.lock().unwrap().iter().filter(|(m, _)| *m == method).count();
                let (status, answer) = reply(&method, before);
                log.lock().unwrap().push((method, body));
                let answer = answer.to_string();
                let head =
                    format!("HTTP/1.1 {status} X\r\nconnection: close\r\ncontent-length: {}\r\n\r\n", answer.len());
                socket.write_all((head + &answer).as_bytes()).await.unwrap();
            }
        });
        (TelegramClient::with_base_url(Some(TOKEN.into()), &url), calls)
    }

    fn ok(result: Value) -> (u16, Value) {
        (200, json!({ "ok": true, "result": result }))
    }

    fn sent(calls: &Calls, method: &str) -> Vec<Value> {
        calls.lock().unwrap().iter().filter(|(m, _)| m == method).map(|(_, body)| body.clone()).collect()
    }

    #[test]
    fn chunks_prefer_newlines_then_spaces_and_count_characters() {
        assert_eq!(chunk_text("Hello", 10), ["Hello"]);
        assert_eq!(chunk_text("", 10), [""]);
        assert_eq!(chunk_text(&"é".repeat(10), 10), ["é".repeat(10)]);
        assert_eq!(chunk_text(&"é".repeat(25), 10), ["é".repeat(10), "é".repeat(10), "é".repeat(5)]);
        assert_eq!(chunk_text("one\ntwo three four", 12), ["one", "two three", "four"]);
        // A separator further back than its reach is not used: 500 characters for a newline, 200 for a space.
        let far = format!("a\n{} {}", "b".repeat(600), "c".repeat(400));
        assert_eq!(chunk_text(&far, 900)[0].chars().count(), 900);
    }

    #[test]
    fn only_new_text_messages_are_delivered() {
        let command = |text: &str, length: usize| {
            let entities = json!([{ "type": "bot_command", "offset": 0, "length": length }]);
            let message = json!({ "message_id": 9, "chat": { "id": -5 }, "text": text, "entities": entities });
            incoming(&json!({ "message": message }), "KnikBot").unwrap().text
        };
        assert_eq!(command("/start", 6), "/new");
        assert_eq!(command("/start@knikbot deep-link", 14), "/new");
        assert_eq!(command("/start@OtherBot", 15), "/start@OtherBot");
        assert_eq!(command("/started", 8), "/started");
        assert_eq!(command("/model x", 6), "/model x");

        let from = json!({ "id": 456, "first_name": "Test", "last_name": "User" });
        let message = json!({ "message_id": 9, "chat": { "id": 123 }, "from": from, "text": "/start is a word" });
        let expected = IncomingMessage {
            chat_id: "123".into(),
            text: "/start is a word".into(),
            message_id: Some("9".into()),
            sender_id: Some("456".into()),
            sender_name: Some("Test User".into()),
        };
        assert_eq!(incoming(&json!({ "message": message }), "KnikBot"), Some(expected));
        assert_eq!(incoming(&json!({ "edited_message": message }), "KnikBot"), None);
        assert_eq!(incoming(&json!({ "channel_post": message }), "KnikBot"), None);
        let photo = json!({ "message_id": 9, "chat": { "id": 123 }, "photo": [] });
        assert_eq!(incoming(&json!({ "message": photo }), "KnikBot"), None);
    }

    #[tokio::test]
    async fn polling_drops_old_updates_survives_errors_and_stops() {
        let (client, calls) = fake_api(|method, before| match (method, before) {
            ("getMe", _) => ok(json!({ "username": "KnikBot" })),
            ("deleteWebhook", _) => ok(json!(true)),
            ("getUpdates", 0) => (502, json!("bad gateway")),
            ("getUpdates", 1) => {
                ok(json!([{ "update_id": 41, "message": { "message_id": 1, "chat": { "id": 7 }, "text": "hi" } }]))
            }
            _ => (409, json!({ "ok": false, "description": "Conflict: terminated by other getUpdates request" })),
        })
        .await;
        let (sender, mut messages) = unbounded_channel();

        client.start(sender).await.unwrap();
        assert_eq!(messages.recv().await.unwrap().text, "hi");
        tokio::time::sleep(Duration::from_millis(200)).await;
        client.stop().await;

        assert_eq!(sent(&calls, "deleteWebhook"), [json!({ "drop_pending_updates": true })]);
        let offsets: Vec<i64> = sent(&calls, "getUpdates").iter().map(|b| b["offset"].as_i64().unwrap()).collect();
        assert_eq!(offsets, [0, 0, 42]);
        // The poll task is gone, and with it the sender.
        assert_eq!(messages.recv().await, None);
    }

    #[tokio::test]
    async fn errors_never_show_the_token() {
        let (client, _) = fake_api(|_, _| (401, json!({ "ok": false, "description": "Unauthorized" }))).await;
        let refused = client.start(unbounded_channel().0).await.unwrap_err();
        assert_eq!(refused.to_string(), "Telegram refused the bot token: Unauthorized");

        // Nothing listens on this port any more.
        let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        let offline = TelegramClient::with_base_url(Some(TOKEN.into()), &format!("http://127.0.0.1:{port}"));
        let error = offline.send_message("1", "hi", None).await.error.unwrap();
        assert!(error.contains("error sending request"), "{error}");
        assert!(!error.contains("SECRET") && !format!("{refused:?}").contains("SECRET"), "{error}");
        assert!(!format!("{:?}", offline.start(unbounded_channel().0).await).contains("SECRET"));
    }

    #[tokio::test]
    async fn a_stream_shows_drafts_in_private_chats_and_ends_in_a_message() {
        let (client, calls) = fake_api(|method, before| match (method, before) {
            ("sendMessage", 0) => {
                (429, json!({ "ok": false, "description": "Too Many Requests", "parameters": { "retry_after": 0 } }))
            }
            ("sendMessageDraft", _) => (400, json!({ "ok": false, "description": "Bad Request: no drafts" })),
            _ => ok(json!({ "message_id": 42 })),
        })
        .await;
        let stream = |chunks: &[&str]| futures::stream::iter(chunks.iter().map(|c| c.to_string()).collect::<Vec<_>>());

        let result = client.send_stream("7", stream(&["Hello", " world", "!"]).boxed()).await;
        assert_eq!(result, MessageResult { success: true, message_id: Some("42".into()), error: None });
        let drafts = sent(&calls, "sendMessageDraft");
        assert_eq!((drafts.len(), &drafts[0]["text"]), (1, &json!("Hello")));
        assert_eq!(sent(&calls, "sendMessage")[1], json!({ "chat_id": 7, "text": "Hello world!" }));

        let result = client.send_stream("7", stream(&["\n", " \n"]).boxed()).await;
        assert_eq!(result, MessageResult { success: true, ..Default::default() });
        client.send_stream("-100", stream(&["group"]).boxed()).await;
        assert_eq!(sent(&calls, "sendMessageDraft").len(), 2);
        assert_eq!(sent(&calls, "sendMessage").len(), 3);
    }

    #[tokio::test]
    async fn long_messages_are_sent_in_parts_that_all_reply() {
        let (client, calls) = fake_api(|_, before| ok(json!({ "message_id": before }))).await;
        let result = client.send_message("7", &"x".repeat(5000), Some("3")).await;
        assert_eq!(result.message_id.as_deref(), Some("1"));
        let replies: Vec<Value> = sent(&calls, "sendMessage").iter().map(|b| b["reply_parameters"].clone()).collect();
        assert_eq!(replies, [json!({ "message_id": 3 }), json!({ "message_id": 3 })]);
        assert_eq!(client.send_message("x", "hi", None).await.error.as_deref(), Some("invalid chat id 'x'"));
    }
}
