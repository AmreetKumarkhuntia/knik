//! A chat streamed as Server-Sent Events. Text goes out as it arrives; speech is made on its own task, so a failing or
//! slow voice never breaks the text.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use futures::{Stream, StreamExt};
use knik_ai::StreamEvent;
use knik_core::config::SAMPLE_RATE;
use knik_core::db;
use knik_services::tts::{Kokoro, is_speakable};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};
use tokio_util::task::AbortOnDropHandle;

use super::App;
use super::chat::{Asked, speech};
use crate::error::ApiError;
use crate::input::Body;
use crate::state::AppState;

/// Sentences waiting to be spoken. A full queue slows the text down to the voice.
const SPEECH_QUEUE: usize = 10;

/// How long the reply waits for the voice, both when the queue is full and at the end.
const SPEECH_WAIT: Duration = Duration::from_secs(30);

/// The conversation is checked before the stream starts, so a refused one gets a 404 rather than an error event.
pub async fn chat_stream(State(state): App, body: Body) -> Result<Response, ApiError> {
    let asked = Asked::read(body, &state.settings.config()).await?;
    let events = reply(state, asked).map(Ok::<_, Infallible>);
    // Tells nginx not to hold the events back.
    Ok(([("x-accel-buffering", "no")], Sse::new(events)).into_response())
}

fn event(name: &str, data: Value) -> Event {
    Event::default().event(name).data(data.to_string())
}

fn reply(state: Arc<AppState>, asked: Asked) -> impl Stream<Item = Event> {
    async_stream::stream! {
        let Asked { conversation_id, request } = asked;
        let client = state.client(conversation_id.as_deref()).await;
        let summary_before = summary_message_id(conversation_id.as_deref()).await;
        let (sentences, queue) = mpsc::channel(SPEECH_QUEUE);
        let mut sentences = Some(sentences);
        let (spoken, mut audio) = mpsc::unbounded_channel();
        let _speaker = AbortOnDropHandle::new(tokio::spawn(speak(state.tts.clone(), queue, spoken)));

        let mut saved_in = conversation_id.clone();
        let mut unspoken = String::new();
        let mut audio_count = 0;
        let mut chat = client.clone().stream(request);
        let usage = loop {
            tokio::select! {
                Some(chunk) = audio.recv() => {
                    audio_count += 1;
                    yield event("audio", chunk);
                }
                next = chat.next() => match next {
                    Some(Ok(StreamEvent::ConversationReady { conversation_id })) => {
                        // Cached before the reply ends: should the caller hang up, the client goes on and saves the reply,
                        // and its tools must not be cleaned up meanwhile.
                        state.cache_client(&conversation_id, &client);
                        yield event("conversation_id", json!({"conversation_id": conversation_id}));
                        saved_in = Some(conversation_id);
                    }
                    // A provider failure reads as reply text ("Chat streaming error: ...").
                    Some(Ok(StreamEvent::TextDelta(text) | StreamEvent::Error(text))) => {
                        unspoken.push_str(&text);
                        yield event("text", json!({"text": text}));
                        while let Some(sentence) = next_sentence(&mut unspoken) {
                            say(&mut sentences, &sentence).await;
                        }
                    }
                    Some(Ok(StreamEvent::ToolCallStarted { tool_name, tool_args, .. })) => {
                        yield event("tool_start", json!({"tool_name": tool_name, "tool_args": tool_args}));
                    }
                    Some(Ok(StreamEvent::ToolCallFinished { tool_name, result_preview, .. })) => {
                        yield event("tool_end", json!({"tool_name": tool_name, "tool_result_preview": result_preview}));
                    }
                    Some(Ok(StreamEvent::Done { usage, .. })) => break usage,
                    Some(Err(e)) => {
                        tracing::error!("Stream error: {e:#}");
                        yield event("error", json!({"error": e.to_string()}));
                        return;
                    }
                    None => return,
                },
            }
        };

        say(&mut sentences, &unspoken).await;
        // Speech given up on is not waited for again.
        let deadline = Instant::now() + if sentences.is_some() { SPEECH_WAIT } else { Duration::ZERO };
        // Without a sender, the speaker ends once the queue is empty.
        drop(sentences);
        loop {
            match timeout_at(deadline, audio.recv()).await {
                Ok(Some(chunk)) => {
                    audio_count += 1;
                    yield event("audio", chunk);
                }
                Ok(None) => break,
                Err(_) => {
                    tracing::warn!("The rest of the reply was not spoken in time, ending the stream without it");
                    break;
                }
            }
        }

        if let Some(usage) = usage {
            tracing::info!(
                "Token usage: {} in / {} out / {} total", usage.input_tokens, usage.output_tokens, usage.total_tokens
            );
            yield event("usage", json!({"usage": usage}));
        }
        let summary = summary_message_id(saved_in.as_deref()).await;
        if summary.is_some() && summary != summary_before {
            yield event("compaction", json!({"summary_message_id": summary}));
        }
        yield event("done", json!({"audio_count": audio_count}));
    }
}

/// Queue a sentence for the speaker. Speech is given up for the rest of the reply when the queue stays full: the model
/// is still being downloaded or the voice is far too slow, and the text must not wait for it any longer.
async fn say(sentences: &mut Option<mpsc::Sender<String>>, sentence: &str) {
    let sentence = sentence.trim();
    if let Some(queue) = sentences
        && is_speakable(sentence)
        && queue.send_timeout(sentence.to_string(), SPEECH_WAIT).await.is_err()
    {
        tracing::warn!("Speech cannot keep up with the reply, going on without it");
        *sentences = None;
    }
}

/// Speaks the queued sentences in order; one that fails is skipped.
async fn speak(tts: Arc<Kokoro>, mut queue: mpsc::Receiver<String>, spoken: mpsc::UnboundedSender<Value>) {
    while let Some(sentence) = queue.recv().await {
        match speech(&tts, sentence).await {
            Ok(audio) => {
                let _ = spoken.send(json!({"audio": audio, "sample_rate": SAMPLE_RATE}));
            }
            Err(e) => tracing::error!("Could not speak a sentence, skipping it: {e:#}"),
        }
    }
}

/// Cuts the first complete sentence off `text`: up to a newline, or up to a `.`, `!` or `?` with a space after it, so
/// that "3.14" and "example.com" stay whole.
fn next_sentence(text: &mut String) -> Option<String> {
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let ends = match c {
            '\n' => true,
            '.' | '!' | '?' => chars.peek().is_some_and(|(_, next)| next.is_whitespace()),
            _ => false,
        };
        if ends {
            let rest = text.split_off(at + c.len_utf8());
            return Some(std::mem::replace(text, rest));
        }
    }
    None
}

/// The message a compaction left the conversation's summary in. `None` as well without a database, so the chat goes on.
async fn summary_message_id(conversation_id: Option<&str>) -> Option<String> {
    let id = conversation_id?;
    match db::conversations::compaction_state(id).await {
        Ok((summary_message_id, _)) => summary_message_id,
        Err(e) => {
            tracing::warn!("Compaction state unavailable for {id}: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_are_cut_as_the_text_arrives() {
        let mut text = String::new();
        let mut cut = Vec::new();
        for delta in ["Pi is 3", ".", "14", ". Réally", "?! Yes", ".", "\n- one\n", "see example.com", "."] {
            text.push_str(delta);
            while let Some(sentence) = next_sentence(&mut text) {
                cut.push(sentence.trim().to_string());
            }
        }
        assert_eq!(cut, ["Pi is 3.14.", "Réally?!", "Yes.", "", "- one"]);
        assert_eq!(text, "see example.com.");
    }
}
