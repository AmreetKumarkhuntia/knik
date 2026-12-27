use futures::StreamExt;
use knik_ai::ClientSettings;
use tokio::sync::watch;

use super::*;
use crate::clients::UserClients;
use crate::transport::fake::{FakeTransport, Sent};

/// Answers "re: <prompt>" in conversation "conv_<prompt>" once `release` is true, recording the requests.
struct Script {
    requests: Mutex<Vec<(String, ChatRequest)>>,
    release: watch::Receiver<bool>,
}

#[async_trait]
impl Replies for Script {
    async fn stream(&self, user_id: &str, request: ChatRequest) -> BoxStream<'static, Result<StreamEvent>> {
        let prompt = request.prompt.clone();
        self.requests.lock().unwrap().push((user_id.into(), request));
        let mut release = self.release.clone();
        let events = async move {
            release.wait_for(|released| *released).await.unwrap();
            if prompt == "fail" {
                return futures::stream::iter(vec![Err(anyhow::anyhow!("not saved"))]);
            }
            futures::stream::iter(vec![
                Ok(StreamEvent::TextDelta(format!("re: {prompt}"))),
                Ok(StreamEvent::Done {
                    conversation_id: Some(format!("conv_{prompt}")),
                    usage: None,
                    full_response: String::new(),
                }),
            ])
        };
        futures::stream::once(events).flatten().boxed()
    }
}

struct Bot {
    handler: Arc<MessageHandler>,
    transport: Arc<FakeTransport>,
    script: Arc<Script>,
    release: watch::Sender<bool>,
}

/// A bot whose senders "1" and "2" are the stored users usr_1 and usr_2, so nothing asks the database.
fn bot(released: bool, transport: FakeTransport) -> Bot {
    let transport = Arc::new(transport);
    let identities = Arc::new(UserIdentities::default());
    for sender in ["1", "2"] {
        identities.settle(sender, Some(format!("usr_{sender}")));
    }
    let consent = Arc::new(ConsentBroker::default());
    let settings = ClientSettings::default();
    let clients = Arc::new(UserClients::new(settings, identities.clone(), transport.clone(), consent.clone()));
    let (release, released) = watch::channel(released);
    let script = Arc::new(Script { requests: Default::default(), release: released });
    let commands = BotCommands { clients, identities };
    let handler = MessageHandler::new(transport.clone(), script.clone(), commands, consent);
    Bot { handler, transport, script, release }
}

impl Bot {
    /// Hands in a message and waits until the bot has nothing more to do (time is paused in these tests).
    async fn send(&self, chat_id: &str, sender: &str, text: &str) {
        self.handler.handle(IncomingMessage {
            chat_id: chat_id.into(),
            text: text.into(),
            message_id: Some(format!("m:{text}")),
            sender_id: Some(sender.into()),
            sender_name: None,
        });
        settle().await;
    }

    async fn release(&self) {
        self.release.send(true).unwrap();
        settle().await;
    }

    fn prompts(&self) -> Vec<String> {
        self.script.requests.lock().unwrap().iter().map(|(_, request)| request.prompt.clone()).collect()
    }

    fn conversation(&self, user_id: &str) -> Option<String> {
        self.handler.identities.conversation_id(user_id)
    }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

fn reply(chat_id: &str, text: &str, reply_to: Option<&str>) -> Sent {
    Sent { chat_id: chat_id.into(), text: text.into(), reply_to: reply_to.map(String::from) }
}

#[tokio::test(start_paused = true)]
async fn a_busy_chat_is_told_so_while_other_chats_are_answered() {
    let bot = bot(false, FakeTransport::default());
    bot.send("a", "1", "one").await;
    bot.send("a", "1", "two").await;
    bot.send("b", "2", "three").await;
    assert_eq!(*bot.transport.sent.lock().unwrap(), [reply("a", BUSY_MESSAGE, Some("m:two"))]);
    assert_eq!(bot.prompts(), ["one", "three"]);

    bot.release().await;
    bot.send("a", "1", "four").await;
    assert_eq!(bot.prompts(), ["one", "three", "four"]);
    let sent = bot.transport.sent.lock().unwrap().clone();
    assert!(sent.contains(&reply("a", "re: one", None)) && sent.contains(&reply("a", "re: four", None)));
}

#[tokio::test(start_paused = true)]
async fn a_reply_is_saved_as_the_users_and_their_next_message_continues_it() {
    let bot = bot(true, FakeTransport::default());
    bot.send("a", "1", "one").await;
    bot.send("a", "1", "two").await;
    let requests = bot.script.requests.lock().unwrap();
    let saved = |index: usize| {
        let (user, request) = &requests[index];
        let save = request.save.clone().unwrap();
        (user.clone(), save.user_id.unwrap(), save.source.unwrap(), save.conversation_id)
    };
    let usr = || "usr_1".to_string();
    assert_eq!(saved(0), (usr(), usr(), "telegram".into(), None));
    assert_eq!(saved(1), (usr(), usr(), "telegram".into(), Some("conv_one".into())));
}

#[tokio::test(start_paused = true)]
async fn a_new_session_started_during_a_reply_is_kept() {
    let bot = bot(false, FakeTransport::default());
    bot.send("a", "1", "one").await;
    bot.handler.commands.run("new", "", "usr_1").await.unwrap();
    bot.release().await;
    assert_eq!(bot.transport.texts(), ["re: one"]);
    assert_eq!(bot.conversation("usr_1"), None);
}

#[tokio::test(start_paused = true)]
async fn failures_are_reported_and_only_a_produced_reply_moves_the_user() {
    let failing = bot(true, FakeTransport::default());
    failing.send("a", "1", "fail").await;
    assert_eq!(*failing.transport.sent.lock().unwrap(), [reply("a", ERROR_MESSAGE, Some("m:fail"))]);
    assert_eq!(failing.conversation("usr_1"), None);

    let undelivered = bot(true, FakeTransport { refuse: Some("re:"), ..Default::default() });
    undelivered.send("a", "1", "one").await;
    assert_eq!(*undelivered.transport.sent.lock().unwrap(), [reply("a", ERROR_MESSAGE, Some("m:one"))]);
    assert_eq!(undelivered.conversation("usr_1").as_deref(), Some("conv_one"));
}

#[tokio::test(start_paused = true)]
async fn someone_elses_message_is_not_an_answer_to_a_consent_prompt() {
    let bot = bot(true, FakeTransport::default());
    let mut prompt = bot.handler.consent.add("group", "usr_1");
    bot.send("group", "2", "yes").await;
    bot.send("dm", "1", "yes").await;
    assert_eq!(bot.prompts(), ["yes", "yes"]);
    assert!(prompt.try_recv().is_err() && bot.handler.consent.is_waiting("group", "usr_1"));
}

#[tokio::test(start_paused = true)]
async fn replies_beyond_the_limit_wait_and_cancelling_frees_the_chats() {
    let bot = bot(false, FakeTransport::default());
    let slots = &bot.handler.reply_slots;
    let _all_but_one = slots.acquire_many(slots.available_permits() as u32 - 1).await.unwrap();
    bot.send("a", "1", "one").await;
    bot.send("b", "2", "two").await;
    assert_eq!(bot.prompts(), ["one"]);
    bot.release().await;
    assert_eq!(bot.prompts(), ["one", "two"]);

    bot.release.send(false).unwrap();
    bot.send("a", "1", "three").await;
    bot.handler.cancel_all().await;
    assert!(bot.handler.busy_chats.lock().unwrap().is_empty());
    assert_eq!(bot.transport.texts(), ["re: one", "re: two"]);
}

#[tokio::test(start_paused = true)]
#[ignore = "needs the knik-ai commands and the knik-tools consent wording, which are other branches"]
async fn commands_and_consent_answers_are_taken_while_a_reply_streams() {
    let bot = bot(false, FakeTransport::default());
    bot.send("a", "1", "one").await;
    let mut prompt = bot.handler.consent.add("a", "usr_1");
    bot.send("a", "1", " Yes All ").await;
    assert_eq!(prompt.try_recv(), Ok(ConsentReply::YesAll));
    bot.send("a", "1", "/start@knik_bot").await;
    bot.send("a", "1", "/nope").await;

    let sent = bot.transport.sent.lock().unwrap().clone();
    assert_eq!(sent[0], reply("a", "Approved all.", Some("m: Yes All ")));
    assert!(sent[1].text.starts_with("New session started.\n\nAvailable commands:\n  /new"));
    assert_eq!(sent[2].text, BUSY_MESSAGE, "an unknown command is a message for the AI");
    bot.release().await;
    assert_eq!(bot.conversation("usr_1"), None);

    let names: Vec<String> = commands::menu().into_iter().map(|command| command.name).collect();
    assert_eq!(names, ["new", "resume", "sessions", "model", "provider", "status", "revoke", "help"]);
}
