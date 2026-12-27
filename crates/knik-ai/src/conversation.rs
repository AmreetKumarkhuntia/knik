//! One chat turn around the provider call: the stored conversation, its history, the saved reply and what follows it.
//!
//! A database error is logged and the step skipped, so a chat never fails because Postgres is down.

use anyhow::Result;
use knik_core::db::{ConversationScope, DbResult, conversations};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::UnboundedSender;

use crate::model::Model;
use crate::providers::ProviderReply;
use crate::{ChatReply, ChatRequest, Message, SaveTo, StreamEvent, Usage, compaction, history, titles, tokens};

struct Conversation {
    id: String,
    /// Started by this turn, so its caller does not know the id yet.
    is_new: bool,
    meta: Map<String, Value>,
}

/// Answer the request. With `events` the turn is streamed: a provider failure is then part of the reply, not an error.
pub async fn run(
    model: Model,
    request: ChatRequest,
    events: Option<UnboundedSender<StreamEvent>>,
) -> Result<ChatReply> {
    let ChatRequest { prompt, history, max_tokens, temperature, save } = request;
    let emit = |event| {
        if let Some(events) = &events {
            // Nobody listening any more is fine: the reply is still finished and saved.
            let _ = events.send(event);
        }
    };

    let conversation = match save {
        Some(save) => open(save).await,
        None => None,
    };
    if let Some(conversation) = &conversation {
        emit(StreamEvent::ConversationReady { conversation_id: conversation.id.clone() });
    }
    let mut messages = match (history, &conversation) {
        (Some(history), _) => history,
        // Before the prompt is saved, or the model would get it twice.
        (None, Some(conversation)) => history::load(&conversation.id).await,
        (None, None) => Vec::new(),
    };
    if let Some(Conversation { id, meta, .. }) = &conversation {
        append(id, "user", &prompt, meta.clone(), 0).await;
    }
    messages.push(Message::User(prompt.clone()));

    let mut text = String::new();
    let mut on_event = |event| {
        match &event {
            StreamEvent::TextDelta(delta) => text.push_str(delta),
            // Not streamed, the reply is only the answer, without what the model said between its tool calls.
            _ if events.is_none() => text.clear(),
            _ => {}
        }
        emit(event);
    };
    let reply = match model.run(messages.clone(), max_tokens, temperature, &mut on_event).await {
        Ok(reply) => reply,
        Err(e) if events.is_some() => {
            let error = format!("Chat streaming error: {e:#}");
            tracing::error!("{error}");
            text.push_str(&error);
            emit(StreamEvent::Error(error));
            ProviderReply::default()
        }
        Err(e) => {
            if let Some(conversation) = conversation.filter(|c| c.is_new) {
                discard(&conversation.id).await;
            }
            return Err(e);
        }
    };

    let usage = reply.usage;
    let conversation_id = conversation.as_ref().map(|c| c.id.clone());
    if let Some(conversation) = conversation.filter(|_| !text.trim().is_empty()) {
        finish(&model, conversation, prompt, &text, reply, &messages).await;
    }
    Ok(ChatReply { text, usage, conversation_id })
}

/// The conversation asked for, or a new one; `None` when the database is unavailable.
async fn open(save: SaveTo) -> Option<Conversation> {
    let SaveTo { conversation_id: requested, user_id, source, meta } = save;
    let id: DbResult<String> = async {
        if let Some(id) = &requested
            // Any scope tells whether it exists; the caller has checked that the user may continue it.
            && conversations::in_scope(id, &ConversationScope::default()).await?.is_some()
        {
            return Ok(id.clone());
        }
        conversations::create(None, user_id.as_deref(), source.as_deref()).await
    }
    .await;
    match id {
        Ok(id) => Some(Conversation { is_new: requested.as_ref() != Some(&id), id, meta }),
        Err(e) => {
            tracing::warn!("Chat not persisted, database unavailable: {e}");
            None
        }
    }
}

async fn discard(conversation_id: &str) {
    if let Err(e) = conversations::delete(conversation_id).await {
        tracing::warn!("Conversation {conversation_id} not deleted, database unavailable: {e}");
    }
}

async fn append(conversation_id: &str, role: &str, content: &str, metadata: Map<String, Value>, tokens: i64) {
    if let Err(e) = conversations::append_message(conversation_id, role, content, metadata, tokens).await {
        tracing::warn!("The {role} message was not saved to {conversation_id}, database unavailable: {e}");
    }
}

/// Save the reply, compact the conversation when it got too long, and title it after its first reply.
async fn finish(
    model: &Model,
    conversation: Conversation,
    prompt: String,
    text: &str,
    reply: ProviderReply,
    messages: &[Message],
) {
    let Conversation { id, meta: mut metadata, .. } = conversation;
    let name = model.provider.model();
    let (usage, details) = usage_details(&reply, messages, text, name);
    metadata.insert("usage".to_string(), details);
    if !reply.tool_runs.is_empty() {
        metadata.insert("tool_calls".to_string(), json!(reply.tool_runs));
    }
    append(&id, "assistant", text.trim(), metadata, usage.total_tokens).await;

    if usage.input_tokens > 0 && compaction::is_due(usage.input_tokens, name) {
        tracing::info!("Context threshold crossed ({} context tokens). Compacting.", usage.input_tokens);
        compaction::compact(model, &id).await;
    }

    // Counted by reply, not by message: a failed turn before this one may have left its user message.
    match conversations::count_messages(&id, "assistant").await {
        Ok(1) => {
            tokio::spawn(titles::generate(model.clone(), id, prompt));
        }
        Ok(_) => {}
        Err(e) => tracing::warn!("Title not generated for {id}, database unavailable: {e}"),
    }
}

/// The turn's usage, estimated when the provider reported none, and the form it is saved in.
fn usage_details(reply: &ProviderReply, messages: &[Message], text: &str, model: &str) -> (Usage, Value) {
    let (mut tool_input, mut tool_output) = (0, 0);
    let usage = reply.usage.unwrap_or_else(|| {
        // Reported usage already includes the tool calls.
        tool_input = reply.tool_runs.iter().map(|run| run.tokens.input_tokens).sum();
        tool_output = reply.tool_runs.iter().map(|run| run.tokens.output_tokens).sum();
        let answer = Message::Assistant { text: text.to_string(), tool_calls: Vec::new() };
        let input_tokens = tokens::count_messages(messages, model);
        let output_tokens = tokens::count_messages(&[answer], model);
        Usage { input_tokens, output_tokens, total_tokens: input_tokens + output_tokens + tool_input + tool_output }
    });
    let mut details = json!(usage);
    details["tool_input_tokens"] = tool_input.into();
    details["tool_output_tokens"] = tool_output.into();
    details["context_tokens"] = reply.context_tokens.into();
    if reply.usage.is_none() {
        details["estimated"] = true.into();
    }
    (usage, details)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::tool_run;

    #[test]
    fn usage_the_provider_did_not_report_is_estimated_with_its_tools() {
        let messages = [Message::User("a question".into())];
        let mut reply =
            ProviderReply { tool_runs: vec![tool_run(), tool_run()], context_tokens: 9, ..Default::default() };

        let (usage, details) = usage_details(&reply, &messages, "an answer", "gpt-4");
        assert!(usage.input_tokens > 0 && usage.output_tokens > 0);
        assert_eq!(usage.total_tokens, usage.input_tokens + usage.output_tokens + 2 * 3 + 2 * 5);
        assert_eq!(
            details,
            json!({"input_tokens": usage.input_tokens, "output_tokens": usage.output_tokens,
                "total_tokens": usage.total_tokens, "tool_input_tokens": 10, "tool_output_tokens": 6,
                "context_tokens": 9, "estimated": true})
        );

        reply.usage = Some(Usage { input_tokens: 5, output_tokens: 2, total_tokens: 7 });
        assert_eq!(
            usage_details(&reply, &messages, "an answer", "gpt-4").1,
            json!({"input_tokens": 5, "output_tokens": 2, "total_tokens": 7, "tool_input_tokens": 0,
                "tool_output_tokens": 0, "context_tokens": 9})
        );
    }
}
