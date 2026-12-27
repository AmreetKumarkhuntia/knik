//! Asking for consent in a Telegram chat; the user's next message there is the answer.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use knik_tools::consent::{CONSENT_TIMEOUT, ConsentGate, ConsentReply, ConsentRequest, DEFAULT_CHOICES, format_prompt};
use tokio::sync::oneshot;
use tokio::time::timeout;
use tracing::{error, info, warn};

use crate::identity::UserIdentities;
use crate::transport::MessagingTransport;

const SEND_TIMEOUT: Duration = Duration::from_secs(20);

/// Unanswered prompts, oldest first.
type Prompts = VecDeque<oneshot::Sender<ConsentReply>>;

/// The prompts waiting for an answer, per (chat, user).
///
/// Only the user a prompt was sent for can answer it. A prompt whose receiver is closed or dropped (it timed out, or
/// its reply was cancelled) no longer waits, so that user's next message is not taken as an answer.
#[derive(Default)]
pub struct ConsentBroker {
    waiting: Mutex<HashMap<(String, String), Prompts>>,
}

impl ConsentBroker {
    pub fn add(&self, chat_id: &str, user_id: &str) -> oneshot::Receiver<ConsentReply> {
        let (sender, receiver) = oneshot::channel();
        self.waiting.lock().unwrap().entry((chat_id.into(), user_id.into())).or_default().push_back(sender);
        receiver
    }

    pub fn is_waiting(&self, chat_id: &str, user_id: &str) -> bool {
        let key = (chat_id.to_string(), user_id.to_string());
        let mut waiting = self.waiting.lock().unwrap();
        let Some(prompts) = waiting.get_mut(&key) else {
            return false;
        };
        prompts.retain(|prompt| !prompt.is_closed());
        let any = !prompts.is_empty();
        if !any {
            waiting.remove(&key);
        }
        any
    }

    /// Answers the user's oldest prompt in this chat; false when none is waiting any more.
    pub fn answer(&self, chat_id: &str, user_id: &str, reply: ConsentReply) -> bool {
        let mut waiting = self.waiting.lock().unwrap();
        let Some(prompts) = waiting.get_mut(&(chat_id.to_string(), user_id.to_string())) else {
            return false;
        };
        while let Some(prompt) = prompts.pop_front() {
            if prompt.send(reply).is_ok() {
                return true;
            }
        }
        false
    }
}

/// Asks one user, in the chat they last wrote from.
pub struct BotConsentGate {
    user_id: String,
    identities: Arc<UserIdentities>,
    transport: Arc<dyn MessagingTransport>,
    broker: Arc<ConsentBroker>,
    /// Held while a prompt is sent and queued, so answers match the order the user sees the prompts in.
    sending: tokio::sync::Mutex<()>,
}

impl BotConsentGate {
    pub fn new(
        user_id: &str,
        identities: Arc<UserIdentities>,
        transport: Arc<dyn MessagingTransport>,
        broker: Arc<ConsentBroker>,
    ) -> Self {
        BotConsentGate { user_id: user_id.to_string(), identities, transport, broker, sending: Default::default() }
    }

    async fn ask(&self, tool: &str, prompt: &str) -> ConsentReply {
        let Some(chat_id) = self.identities.chat_id(&self.user_id) else {
            error!("No chat to ask user {} for consent to {tool}", self.user_id);
            return ConsentReply::No;
        };
        info!("Sending consent prompt to chat {chat_id} for {tool}");
        let sending = self.sending.lock().await;
        let Ok(sent) = timeout(SEND_TIMEOUT, self.transport.send_message(&chat_id, prompt, None)).await else {
            error!("Failed to send consent prompt for {tool} to chat {chat_id}: timed out");
            return ConsentReply::No;
        };
        if !sent.success {
            // Nobody saw the prompt, so waiting would only take the user's next message as an answer to it.
            let reason = sent.error.unwrap_or_default();
            warn!("Consent prompt for {tool} not delivered to chat {chat_id}: {reason}");
            return ConsentReply::No;
        }
        let mut answer = self.broker.add(&chat_id, &self.user_id);
        drop(sending);

        if let Ok(Ok(reply)) = timeout(CONSENT_TIMEOUT, &mut answer).await {
            return reply;
        }
        // This withdraws the prompt; an answer that landed just before it still counts.
        answer.close();
        answer.try_recv().unwrap_or_else(|_| {
            warn!("Consent request timed out for {tool} in chat {chat_id}");
            ConsentReply::No
        })
    }
}

#[async_trait]
impl ConsentGate for BotConsentGate {
    async fn request(&self, request: ConsentRequest) -> ConsentReply {
        self.ask(&request.tool_name, &format_prompt(&request, DEFAULT_CHOICES)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::fake::FakeTransport;

    #[test]
    fn prompts_are_answered_oldest_first() {
        let broker = ConsentBroker::default();
        let [mut first, mut second] = [(); 2].map(|()| broker.add("chat", "alice"));

        assert!(broker.answer("chat", "alice", ConsentReply::Yes));
        assert_eq!(first.try_recv(), Ok(ConsentReply::Yes));
        assert!(second.try_recv().is_err());
        assert!(broker.answer("chat", "alice", ConsentReply::YesAll));
        assert_eq!(second.try_recv(), Ok(ConsentReply::YesAll));
        assert!(!broker.is_waiting("chat", "alice"));
        assert!(!broker.answer("chat", "alice", ConsentReply::Yes));
    }

    #[test]
    fn only_the_asked_user_in_the_asked_chat_can_answer() {
        let broker = ConsentBroker::default();
        let mut prompt = broker.add("group", "alice");

        for (chat, user) in [("group", "bob"), ("dm", "alice")] {
            assert!(!broker.is_waiting(chat, user));
            assert!(!broker.answer(chat, user, ConsentReply::Yes));
        }
        assert!(prompt.try_recv().is_err());
        assert!(broker.is_waiting("group", "alice"));
    }

    #[test]
    fn a_withdrawn_prompt_is_skipped() {
        let broker = ConsentBroker::default();
        let withdrawn = broker.add("chat", "alice");
        let mut open = broker.add("chat", "alice");
        drop(withdrawn);

        assert!(broker.answer("chat", "alice", ConsentReply::Yes));
        assert_eq!(open.try_recv(), Ok(ConsentReply::Yes));
        drop(broker.add("chat", "alice"));
        assert!(!broker.is_waiting("chat", "alice"));
    }

    fn gate(transport: FakeTransport) -> (Arc<BotConsentGate>, Arc<FakeTransport>, Arc<ConsentBroker>) {
        let (transport, broker) = (Arc::new(transport), Arc::new(ConsentBroker::default()));
        let identities = Arc::new(UserIdentities::default());
        identities.set_chat_id("alice", "chat");
        let gate = BotConsentGate::new("alice", identities, transport.clone(), broker.clone());
        (Arc::new(gate), transport, broker)
    }

    #[tokio::test(start_paused = true)]
    async fn the_gate_returns_the_answer_or_denies_after_the_timeout() {
        let (gate, transport, broker) = gate(FakeTransport::default());
        let asking = tokio::spawn({
            let gate = gate.clone();
            async move { gate.ask("shell", "Allow?").await }
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(broker.answer("chat", "alice", ConsentReply::YesAll));
        assert_eq!(asking.await.unwrap(), ConsentReply::YesAll);

        assert_eq!(gate.ask("shell", "Again?").await, ConsentReply::No);
        assert_eq!(transport.texts(), ["Allow?", "Again?"]);
        // A timed-out prompt must not swallow the user's next message as an answer.
        assert!(!broker.is_waiting("chat", "alice"));
    }

    #[tokio::test]
    async fn a_prompt_nobody_saw_is_denied_at_once() {
        let (gate, _, broker) = gate(FakeTransport { refuse: Some("Allow"), ..Default::default() });
        assert_eq!(gate.ask("shell", "Allow?").await, ConsentReply::No);
        assert!(!broker.is_waiting("chat", "alice"));

        let nowhere = BotConsentGate::new("bob", gate.identities.clone(), gate.transport.clone(), gate.broker.clone());
        assert_eq!(nowhere.ask("shell", "Hello?").await, ConsentReply::No);
    }
}
