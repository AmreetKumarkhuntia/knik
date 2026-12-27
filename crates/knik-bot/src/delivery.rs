//! Streams an AI reply into a chat, one live message per stretch of text between tool calls.

use std::sync::Arc;

use anyhow::Result;
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::stream::BoxStream;
use knik_ai::StreamEvent;
use knik_services::telegram::MessageResult;
use serde_json::{Map, Value};
use tokio_util::task::AbortOnDropHandle;
use tracing::warn;

use crate::transport::MessagingTransport;

#[derive(Debug, Default, PartialEq)]
pub struct Delivery {
    pub conversation_id: Option<String>,
    /// Stretches of the reply the transport could not send: the reply was produced (and saved), but the user did not
    /// see all of it. A tool notice that fails to send is only logged.
    pub send_errors: Vec<String>,
}

/// Send the reply to the chat; an error when it could not be produced, after what was produced before it.
pub async fn deliver(
    transport: &Arc<dyn MessagingTransport>,
    chat_id: &str,
    mut events: BoxStream<'static, Result<StreamEvent>>,
) -> Result<Delivery> {
    let mut delivery = Delivery::default();
    let mut segment: Option<Segment> = None;

    while let Some(event) = events.next().await {
        let event = match event {
            Ok(event) => event,
            Err(e) => {
                finish(segment.take(), chat_id).await;
                return Err(e);
            }
        };
        match event {
            StreamEvent::ConversationReady { .. } => {}
            // A provider failure reads as reply text ("Chat streaming error: ...").
            StreamEvent::TextDelta(text) | StreamEvent::Error(text) => {
                // Whitespace alone, which models often send before a tool call, is a message Telegram refuses.
                if segment.is_none() && text.trim().is_empty() {
                    continue;
                }
                segment.get_or_insert_with(|| Segment::start(transport, chat_id)).push(text);
            }
            StreamEvent::ToolCallStarted { tool_name, tool_args, .. } => {
                delivery.send_errors.extend(finish(segment.take(), chat_id).await);
                let notice = format!("\u{1f527} Calling {tool_name}({})...", preview(&tool_args));
                notify(transport, chat_id, &notice).await;
            }
            StreamEvent::ToolCallFinished { tool_name, result_preview, .. } => {
                let output = if result_preview.is_empty() { " (no output)" } else { "" };
                notify(transport, chat_id, &format!("\u{2713} {tool_name} completed{output}")).await;
            }
            StreamEvent::Done { conversation_id, .. } => delivery.conversation_id = conversation_id,
        }
    }
    delivery.send_errors.extend(finish(segment, chat_id).await);
    Ok(delivery)
}

/// A message being streamed. Dropping it, when the reply is cancelled, stops it.
struct Segment {
    text: UnboundedSender<String>,
    sending: AbortOnDropHandle<MessageResult>,
}

impl Segment {
    fn start(transport: &Arc<dyn MessagingTransport>, chat_id: &str) -> Self {
        let (text, pieces) = unbounded();
        let (transport, chat_id) = (transport.clone(), chat_id.to_string());
        let sending = tokio::spawn(async move { transport.send_stream(&chat_id, pieces.boxed()).await });
        Segment { text, sending: AbortOnDropHandle::new(sending) }
    }

    fn push(&self, text: String) {
        // Fails only when the transport gave up early; `finish` reports why.
        let _ = self.text.unbounded_send(text);
    }
}

/// Ends the message and waits until it is sent; returns the error when it was not.
async fn finish(segment: Option<Segment>, chat_id: &str) -> Option<String> {
    let Segment { text, sending } = segment?;
    drop(text);
    let error = match sending.await {
        Ok(result) if result.success => return None,
        Ok(result) => result.error.unwrap_or_else(|| "unknown error".into()),
        Err(e) => e.to_string(),
    };
    warn!("Failed to send a reply segment to chat {chat_id}: {error}");
    Some(error)
}

/// Not a send error when it fails: the tools have run by now, and the error reply would have the user run them again.
async fn notify(transport: &Arc<dyn MessagingTransport>, chat_id: &str, text: &str) {
    let result = transport.send_message(chat_id, text, None).await;
    if !result.success {
        let error = result.error.as_deref().unwrap_or("unknown error");
        warn!("Failed to send a tool notice to chat {chat_id}: {error}");
    }
}

/// `name='value', ...`, each value cut at 40 characters.
fn preview(args: &Map<String, Value>) -> String {
    let shown = args.iter().map(|(name, value)| {
        let value = match value {
            Value::String(text) => {
                let start: String = text.chars().take(40).collect();
                format!("'{}'", start.escape_debug()).replace("\\\"", "\"")
            }
            other => other.to_string(),
        };
        format!("{name}={}", value.chars().take(40).collect::<String>())
    });
    shown.collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use serde_json::json;

    use super::*;
    use crate::transport::fake::FakeTransport;

    fn text(text: &str) -> Result<StreamEvent> {
        Ok(StreamEvent::TextDelta(text.into()))
    }

    fn tool_started(args: Value) -> Result<StreamEvent> {
        let tool_args = args.as_object().unwrap().clone();
        Ok(StreamEvent::ToolCallStarted { tool_name: "shell".into(), tool_call_id: "1".into(), tool_args })
    }

    fn tool_finished(result: &str) -> Result<StreamEvent> {
        Ok(StreamEvent::ToolCallFinished {
            tool_name: "shell".into(),
            tool_call_id: "1".into(),
            result_preview: result.into(),
        })
    }

    fn done() -> Result<StreamEvent> {
        Ok(StreamEvent::Done { conversation_id: Some("c1".into()), usage: None, full_response: String::new() })
    }

    async fn run(transport: FakeTransport, events: Vec<Result<StreamEvent>>) -> (Result<Delivery>, Vec<String>) {
        let fake = Arc::new(transport);
        let transport: Arc<dyn MessagingTransport> = fake.clone();
        let result = deliver(&transport, "chat", futures::stream::iter(events).boxed()).await;
        (result, fake.texts())
    }

    #[tokio::test]
    async fn text_around_tool_calls_becomes_separate_messages() {
        let events = vec![
            text("\n\n"),
            text("Let me "),
            text("look."),
            tool_started(json!({"command": "ls"})),
            tool_finished("a.txt"),
            text(" "),
            tool_started(json!({})),
            tool_finished(""),
            text("\n"),
            text("Done. "),
            Ok(StreamEvent::Error("Chat streaming error: boom".into())),
            done(),
        ];
        let (result, sent) = run(FakeTransport::default(), events).await;
        let expected = Delivery { conversation_id: Some("c1".into()), send_errors: vec![] };
        assert_eq!(result.unwrap(), expected);
        assert_eq!(
            sent,
            [
                "Let me look.",
                "\u{1f527} Calling shell(command='ls')...",
                "\u{2713} shell completed",
                "\u{1f527} Calling shell()...",
                "\u{2713} shell completed (no output)",
                "Done. Chat streaming error: boom",
            ]
        );
    }

    #[tokio::test]
    async fn an_unsent_segment_is_an_error_and_an_unsent_notice_is_not() {
        let events = || vec![text("Hi"), tool_started(json!({})), tool_finished("x"), text("Bye"), done()];
        let (result, _) = run(FakeTransport { refuse: Some("shell"), ..Default::default() }, events()).await;
        assert!(result.unwrap().send_errors.is_empty());
        let (result, sent) = run(FakeTransport { refuse: Some("Hi"), ..Default::default() }, events()).await;
        assert_eq!(result.unwrap().send_errors, ["Forbidden"]);
        assert_eq!(sent.last().unwrap(), "Bye");
    }

    #[tokio::test]
    async fn a_failure_outside_the_provider_ends_the_reply_after_what_was_said() {
        let (result, sent) = run(FakeTransport::default(), vec![text("Hel"), Err(anyhow!("disk full"))]).await;
        assert_eq!(
            (result.unwrap_err().to_string().as_str(), sent.as_slice()),
            ("disk full", &["Hel".to_string()][..])
        );
    }

    #[test]
    fn argument_previews_are_quoted_and_cut_by_characters() {
        let args = json!({"a": "x\n\"y\"", "b": 1, "c": "é".repeat(50)});
        let expected = format!("a='x\\n\"y\"', b=1, c='{}", "é".repeat(39));
        assert_eq!(preview(args.as_object().unwrap()), expected);
    }
}
