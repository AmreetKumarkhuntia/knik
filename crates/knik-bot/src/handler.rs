//! Decides what each message is (a consent answer, a command or a prompt for the AI) and answers it.

use std::collections::HashSet;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use futures::FutureExt;
use futures::stream::BoxStream;
use knik_ai::{ChatRequest, SaveTo, StreamEvent};
use knik_core::config::env_int;
use knik_services::telegram::IncomingMessage;
use knik_tools::consent::{ConsentReply, parse_reply};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tracing::{error, info, warn};

use crate::commands::{self, BotCommands};
use crate::consent::ConsentBroker;
use crate::delivery::deliver;
use crate::identity::{SOURCE, UserIdentities};
use crate::transport::MessagingTransport;

const BUSY_MESSAGE: &str =
    "I'm still answering your previous message, so I didn't read this one. Please send it again once I'm done.";
const ERROR_MESSAGE: &str = "Sorry, an error occurred while processing your message.";
const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

/// Where replies come from: the user's AI client, or a script in the tests.
#[async_trait]
pub trait Replies: Send + Sync {
    async fn stream(&self, user_id: &str, request: ChatRequest) -> BoxStream<'static, Result<StreamEvent>>;
}

/// Replies to each chat one message at a time; every message gets an answer of some kind.
///
/// A consent answer or a command is handled at once, even while the chat's reply is streaming: the reply may be
/// waiting on that answer, and a command only changes what the sender's next message gets. Any other message that
/// arrives while the chat's reply is in flight gets the busy text and does not reach the AI. At most
/// KNIK_BOT_CONCURRENT_LIMIT replies run at a time across all chats; the rest wait for a slot.
pub struct MessageHandler {
    transport: Arc<dyn MessagingTransport>,
    identities: Arc<UserIdentities>,
    replies: Arc<dyn Replies>,
    commands: BotCommands,
    consent: Arc<ConsentBroker>,
    reply_slots: Semaphore,
    /// The chats with a reply in flight.
    busy_chats: Mutex<HashSet<String>>,
    tasks: Mutex<JoinSet<()>>,
}

impl MessageHandler {
    pub fn new(
        transport: Arc<dyn MessagingTransport>,
        replies: Arc<dyn Replies>,
        commands: BotCommands,
        consent: Arc<ConsentBroker>,
    ) -> Arc<Self> {
        // A limit below 1 would leave every reply waiting forever.
        let limit = env_int("KNIK_BOT_CONCURRENT_LIMIT", 10).clamp(1, Semaphore::MAX_PERMITS as i64) as usize;
        Arc::new(MessageHandler {
            transport,
            identities: commands.identities.clone(),
            replies,
            commands,
            consent,
            reply_slots: Semaphore::new(limit),
            busy_chats: Default::default(),
            tasks: Default::default(),
        })
    }

    /// Starts answering the message. It never waits, because the next message may be the one a reply needs.
    pub fn handle(self: &Arc<Self>, incoming: IncomingMessage) {
        let handler = self.clone();
        if let Some(reply) = self.answer_consent(&incoming) {
            let text = match reply {
                ConsentReply::Yes => "Approved.",
                ConsentReply::YesAll => "Approved all.",
                ConsentReply::No => "Denied.",
            };
            return self.spawn(async move { handler.reply_to(&incoming, text, "consent confirmation").await });
        }

        info!("Received message: {}", incoming.text);

        if let Some((name, args)) = commands::recognize(&incoming) {
            return self.spawn(async move { handler.run_command(&incoming, &name, &args).await });
        }

        let chat_id = incoming.chat_id.clone();
        if !self.busy_chats.lock().unwrap().insert(chat_id.clone()) {
            info!("Chat {chat_id} is busy; message {} was not sent to the AI", message_id(&incoming));
            return self.spawn(async move { handler.reply_to(&incoming, BUSY_MESSAGE, "busy reply").await });
        }
        let busy = BusyChat { handler, chat_id };
        self.spawn(async move {
            let busy = busy;
            busy.handler.answer(&incoming).await;
        });
    }

    /// Stops every reply in flight.
    pub async fn cancel_all(&self) {
        let mut tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        while tasks.try_join_next().is_some() {}
        if tasks.is_empty() {
            return;
        }
        info!("Cancelling {} active tasks", tasks.len());
        if timeout(CANCEL_TIMEOUT, tasks.shutdown()).await.is_err() {
            warn!("Timeout waiting for tasks to cancel, {} remaining", tasks.len());
        }
    }

    /// Runs the task here up to its first wait, and the rest of it in the background. So messages that came in together
    /// take effect in their order: a prompt sent right after /new never lands in the old conversation.
    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut task = Box::pin(task);
        // The panic hook has reported a panic by now, and one bad message must not stop the bot.
        if AssertUnwindSafe(&mut task).catch_unwind().now_or_never().is_some() {
            return;
        }
        let mut tasks = self.tasks.lock().unwrap();
        while tasks.try_join_next().is_some() {}
        tasks.spawn(task);
    }

    /// The answer, when the message is one to a consent prompt its sender has open in this chat. Anything that is
    /// not a yes or yes-all counts as a denial.
    fn answer_consent(&self, incoming: &IncomingMessage) -> Option<ConsentReply> {
        let chat_id = &incoming.chat_id;
        let user_id = self.identities.user_id(incoming.sender_id.as_deref()?)?;
        if !self.consent.is_waiting(chat_id, &user_id) {
            return None;
        }
        let reply = parse_reply(&incoming.text).unwrap_or(ConsentReply::No);
        // False when the prompt timed out just now, which makes this an ordinary message after all.
        if !self.consent.answer(chat_id, &user_id, reply) {
            return None;
        }
        info!("Consent reply from {chat_id}: {:?} -> {reply:?}", incoming.text);
        Some(reply)
    }

    async fn run_command(&self, incoming: &IncomingMessage, name: &str, args: &str) {
        let Some(sender_id) = &incoming.sender_id else { return };
        let user_id = self.identities.resolve(sender_id, incoming.sender_name.as_deref()).await.user_id;
        if let Some(reply) = self.commands.run(name, args, &user_id).await {
            self.send(&incoming.chat_id, &reply, "command reply", None).await;
        }
    }

    async fn answer(&self, incoming: &IncomingMessage) {
        let (chat_id, message_id) = (&incoming.chat_id, message_id(incoming));
        let Some(sender_id) = &incoming.sender_id else {
            error!("Error processing message {message_id} from chat {chat_id}: it has no sender");
            return self.reply_to(incoming, ERROR_MESSAGE, "error message").await;
        };
        let identity = self.identities.resolve(sender_id, incoming.sender_name.as_deref()).await;
        self.identities.set_chat_id(&identity.user_id, chat_id);

        let request = ChatRequest {
            prompt: incoming.text.clone(),
            save: Some(SaveTo {
                conversation_id: identity.conversation_id.clone(),
                user_id: Some(identity.user_id.clone()),
                source: Some(SOURCE.into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let delivery = {
            let _slot = self.reply_slots.acquire().await;
            let events = self.replies.stream(&identity.user_id, request).await;
            deliver(&self.transport, chat_id, events).await
        };

        let delivery = match delivery {
            Ok(delivery) => delivery,
            Err(e) => {
                error!("Delivery failed for message {message_id}: {e:#}");
                return self.reply_to(incoming, ERROR_MESSAGE, "error message").await;
            }
        };
        self.identities.follow_reply(&identity, delivery.conversation_id);
        if !delivery.send_errors.is_empty() {
            let errors = delivery.send_errors.join("; ");
            warn!("Reply to message {message_id} in chat {chat_id} was not fully delivered: {errors}");
            return self.reply_to(incoming, ERROR_MESSAGE, "error message").await;
        }
        info!("Reply sent for message {message_id}");
    }

    async fn reply_to(&self, incoming: &IncomingMessage, text: &str, what: &str) {
        self.send(&incoming.chat_id, text, what, incoming.message_id.as_deref()).await;
    }

    async fn send(&self, chat_id: &str, text: &str, what: &str, reply_to: Option<&str>) {
        let result = self.transport.send_message(chat_id, text, reply_to).await;
        if !result.success {
            let error = result.error.as_deref().unwrap_or("unknown error");
            warn!("Failed to send the {what} to chat {chat_id}: {error}");
        }
    }
}

/// Marks a chat busy until its reply ends in any way: done, failed or cancelled.
struct BusyChat {
    handler: Arc<MessageHandler>,
    chat_id: String,
}

impl Drop for BusyChat {
    fn drop(&mut self) {
        self.handler.busy_chats.lock().unwrap().remove(&self.chat_id);
    }
}

fn message_id(incoming: &IncomingMessage) -> &str {
    incoming.message_id.as_deref().unwrap_or("unknown")
}

#[cfg(test)]
mod tests;
