//! Saved chats and the session commands against a real Postgres. Skipped unless KNIK_TEST_DATABASE_URL is set. In the
//! crate rather than in tests/, for the scripted provider. One test function, since the pool belongs to one runtime.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, bail};
use async_trait::async_trait;
use futures::StreamExt;
use knik_core::config::Config;
use knik_core::db::{self, ConversationMessage, ConversationScope, conversations};
use serde_json::{Value, json};

use crate::commands::{self, CommandContext, CommandResult};
use crate::providers::ProviderReply;
use crate::testing::{Fake, tool_run};
use crate::{AiClient, ChatRequest, Message, SaveTo, StreamEvent, Usage};

const USAGE: Usage = Usage { input_tokens: 10, output_tokens: 5, total_tokens: 15 };

#[tokio::test]
async fn saved_chats() {
    let Ok(url) = std::env::var("KNIK_TEST_DATABASE_URL") else {
        eprintln!("skipped: KNIK_TEST_DATABASE_URL is not set");
        return;
    };
    db::connect_to(&url).await.unwrap();
    db::migrations::run().await.unwrap();

    a_chat_is_saved_and_continued().await;
    a_failed_chat_discards_only_the_conversation_it_created().await;
    a_stream_ends_after_its_reply_is_saved().await;
    a_dropped_stream_still_saves_its_reply().await;
    a_long_conversation_is_compacted().await;
    a_user_reaches_only_their_own_conversations().await;
    db::close().await;
    without_a_database_a_chat_still_answers().await;
}

/// Titles and summaries as asked for, `reply` for everything else.
fn fake(reply: impl Fn() -> Result<ProviderReply> + Send + Sync + 'static) -> Arc<Fake> {
    let text = |text: &str| ProviderReply { text: text.into(), usage: Some(USAGE), ..Default::default() };
    Fake::new(move |prompt| {
        if prompt.starts_with("Generate a short") {
            Ok(text("\"A Title\""))
        } else if prompt.starts_with("You are summarizing") {
            Ok(text(" the summary "))
        } else {
            reply()
        }
    })
}

fn saying(text: &'static str) -> Arc<Fake> {
    fake(move || Ok(ProviderReply { text: text.into(), usage: Some(USAGE), ..Default::default() }))
}

fn client(fake: &Arc<Fake>) -> Arc<AiClient> {
    Arc::new(AiClient::with_provider(fake.clone(), None))
}

async fn new_user() -> String {
    db::users::get_or_create("telegram", &db::users::new_user_id(), None).await.unwrap().id
}

fn request(prompt: &str, conversation_id: Option<&str>, user_id: &str) -> ChatRequest {
    let save = SaveTo {
        conversation_id: conversation_id.map(str::to_string),
        user_id: Some(user_id.to_string()),
        source: Some("telegram".to_string()),
        meta: json!({"provider": "fake"}).as_object().cloned().unwrap(),
    };
    ChatRequest { prompt: prompt.to_string(), save: Some(save), ..Default::default() }
}

async fn contents(id: &str) -> Vec<(String, String)> {
    conversations::messages(id).await.unwrap().into_iter().map(|m| (m.role, m.content)).collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected.iter().map(|(role, content)| (role.to_string(), content.to_string())).collect()
}

/// Waits for what a background task writes.
async fn eventually<T>(mut check: impl AsyncFnMut() -> Option<T>) -> T {
    for _ in 0..100 {
        if let Some(found) = check().await {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("nothing was written");
}

async fn a_chat_is_saved_and_continued() {
    let user = new_user().await;
    let owned = ConversationScope::owned_by(&user);
    let provider = fake(|| {
        let text = " Two files. ".to_string();
        Ok(ProviderReply { text, usage: Some(USAGE), tool_runs: vec![tool_run()], context_tokens: 4 })
    });
    let client = client(&provider);

    let reply = client.chat(request("list", None, &user)).await.unwrap();
    // Without the "Looking. " said before the tool call.
    assert_eq!((reply.text.as_str(), reply.usage), (" Two files. ", Some(USAGE)));
    let id = reply.conversation_id.unwrap();
    let title = eventually(async || conversations::get(&id, &owned).await.unwrap().unwrap().title).await;
    assert_eq!(title, "A Title");

    let stored = conversations::get(&id, &owned).await.unwrap().unwrap();
    assert_eq!((stored.source.as_deref(), stored.total_tokens), (Some("telegram"), 15));
    let [user_message, answer]: &[ConversationMessage; 2] = stored.messages[..].try_into().unwrap();
    assert_eq!((user_message.role.as_str(), user_message.content.as_str()), ("user", "list"));
    assert_eq!(Value::Object(user_message.metadata.clone()), json!({"provider": "fake"}));
    assert_eq!((answer.role.as_str(), answer.content.as_str()), ("assistant", "Two files."));
    assert_eq!(
        Value::Object(answer.metadata.clone()),
        json!({
            "provider": "fake",
            "usage": {"input_tokens": 10, "output_tokens": 5, "total_tokens": 15, "tool_input_tokens": 0,
                "tool_output_tokens": 0, "context_tokens": 4},
            "tool_calls": [{"tool_name": "ls", "tool_args": {"path": "."}, "tool_result": "a b",
                "tokens": {"output_tokens": 3, "input_tokens": 5}}],
        })
    );

    provider.turns.lock().unwrap().clear();
    let again = client.chat(request("and now?", Some(&id), "someone else")).await.unwrap();
    assert_eq!(again.conversation_id.as_ref(), Some(&id));
    let sent = provider.turns.lock().unwrap()[0].messages.clone();
    // The question, the call, its result and the answer, then the new prompt, once.
    assert_eq!(sent.len(), 5);
    assert_eq!((&sent[0], &sent[4]), (&Message::User("list".into()), &Message::User("and now?".into())));
    let usage = conversations::token_usage(&id).await.unwrap();
    assert_eq!((usage.db_total, usage.total, usage.last_input_tokens), (30, 30, 10));
    assert_eq!(conversations::get(&id, &owned).await.unwrap().unwrap().user_id, Some(user));
}

async fn a_failed_chat_discards_only_the_conversation_it_created() {
    let user = new_user().await;
    let owned = ConversationScope::owned_by(&user);
    let failing = client(&fake(|| bail!("quota exceeded")));

    // A new conversation, and the one an unknown id starts in its place.
    for id in [None, Some("gone")] {
        assert_eq!(failing.chat(request("hello", id, &user)).await.unwrap_err().to_string(), "quota exceeded");
    }
    assert!(conversations::list(&owned, 10, 0).await.unwrap().is_empty());

    let id = conversations::create(None, Some(&user), None).await.unwrap();
    failing.chat(request("hello", Some(&id), &user)).await.unwrap_err();
    assert_eq!(contents(&id).await, pairs(&[("user", "hello")]));
    // The retry is the first reply, so it still titles the conversation.
    client(&saying("hi")).chat(request("hello", Some(&id), &user)).await.unwrap();
    eventually(async || conversations::get(&id, &owned).await.unwrap().unwrap().title).await;
}

async fn a_stream_ends_after_its_reply_is_saved() {
    let user = new_user().await;
    let events =
        client(&fake(|| Ok(ProviderReply { text: "Two.".into(), tool_runs: vec![tool_run()], ..Default::default() })))
            .stream(request("list", None, &user))
            .map(Result::unwrap)
            .collect::<Vec<_>>()
            .await;
    let [
        StreamEvent::ConversationReady { conversation_id: id },
        StreamEvent::TextDelta(_),
        StreamEvent::ToolCallStarted { .. },
        StreamEvent::ToolCallFinished { .. },
        StreamEvent::TextDelta(_),
        StreamEvent::Done { conversation_id, usage: None, full_response },
    ] = &events[..]
    else {
        panic!("{events:?}");
    };
    assert_eq!((conversation_id.as_ref(), full_response.as_str()), (Some(id), "Looking. Two."));
    let messages = conversations::messages(id).await.unwrap();
    assert_eq!(messages[1].content, "Looking. Two.");
    assert_eq!(messages[1].metadata["usage"]["estimated"], true);

    // A provider failure is part of the reply, and the conversation stays: its id has been sent.
    let failing = client(&fake(|| bail!("quota exceeded")));
    let events: Vec<_> = failing.clone().stream(request("hello", None, &user)).map(Result::unwrap).collect().await;
    let error = "Chat streaming error: quota exceeded";
    let [StreamEvent::ConversationReady { conversation_id: id }, StreamEvent::Error(message), StreamEvent::Done { .. }] =
        &events[..]
    else {
        panic!("{events:?}");
    };
    assert_eq!(message, error);
    assert_eq!(contents(id).await, pairs(&[("user", "hello"), ("assistant", error)]));

    // Not saved, there is no conversation.
    let unsaved = ChatRequest { prompt: "hello".into(), ..Default::default() };
    let events: Vec<_> = failing.stream(unsaved).map(Result::unwrap).collect().await;
    let done = StreamEvent::Done { conversation_id: None, usage: None, full_response: error.into() };
    assert_eq!(events, [StreamEvent::Error(error.into()), done]);
}

async fn a_dropped_stream_still_saves_its_reply() {
    let user = new_user().await;
    let mut stream = client(&saying("done anyway")).stream(request("hello", None, &user));
    let Some(Ok(StreamEvent::ConversationReady { conversation_id: id })) = stream.next().await else {
        panic!("no conversation");
    };
    drop(stream);
    let expected = pairs(&[("user", "hello"), ("assistant", "done anyway")]);
    eventually(async || (contents(&id).await == expected).then_some(())).await;
}

async fn a_long_conversation_is_compacted() {
    let user = new_user().await;
    // The fake model has the default window of 8192 tokens.
    let usage = Usage { input_tokens: 8000, output_tokens: 5, total_tokens: 8005 };
    let provider = fake(move || Ok(ProviderReply { text: "long".into(), usage: Some(usage), ..Default::default() }));
    let client = client(&provider);
    let id = client.chat(request("hello", None, &user)).await.unwrap().conversation_id.unwrap();

    let messages = conversations::messages(&id).await.unwrap();
    let summary = &messages[2];
    assert_eq!((summary.role.as_str(), summary.content.as_str()), ("assistant", "the summary"));
    assert_eq!(summary.metadata["is_compaction_summary"], true);
    let summary_id = summary.metadata["message_id"].as_str().map(str::to_string);
    assert_eq!(conversations::compaction_state(&id).await.unwrap(), (summary_id.clone(), 0));

    // The next turn starts from the summary, and with the circuit breaker open it is not compacted again.
    for _ in 0..Config::current().compaction_circuit_breaker {
        conversations::increment_compacted_count(&id).await.unwrap();
    }
    provider.turns.lock().unwrap().clear();
    client.chat(request("next", Some(&id), &user)).await.unwrap();
    let sent = provider.turns.lock().unwrap()[0].messages.clone();
    assert_eq!(sent, [Message::User("the summary".into()), Message::User("next".into())]);
    assert_eq!(conversations::compaction_state(&id).await.unwrap().0, summary_id);

    // A summary that fails is counted and changes nothing else.
    let id = conversations::create(None, Some(&user), None).await.unwrap();
    let failing = Fake::new(move |prompt| {
        if prompt.starts_with("You are") {
            bail!("overloaded");
        }
        Ok(ProviderReply { text: "long".into(), usage: Some(usage), ..Default::default() })
    });
    self::client(&failing).chat(request("hello", Some(&id), &user)).await.unwrap();
    assert_eq!(conversations::compaction_state(&id).await.unwrap(), (None, 1));
    assert_eq!(contents(&id).await, pairs(&[("user", "hello"), ("assistant", "long")]));
}

/// A bot user, in the conversation they resumed.
struct BotUser(Mutex<Option<String>>);

#[async_trait]
impl CommandContext for BotUser {
    async fn client(&self, _: &str) -> Result<Arc<AiClient>> {
        bail!("not needed")
    }
    fn conversation_id(&self, _: &str) -> Option<String> {
        self.0.lock().unwrap().clone()
    }
    fn set_conversation_id(&self, _: &str, conversation_id: &str) {
        *self.0.lock().unwrap() = Some(conversation_id.to_string());
    }
    fn clear_conversation_id(&self, _: &str) {
        *self.0.lock().unwrap() = None;
    }
    fn conversation_scope(&self, user_id: &str) -> ConversationScope {
        ConversationScope::owned_by(user_id)
    }
}

async fn a_user_reaches_only_their_own_conversations() {
    let (alice, bob) = (new_user().await, new_user().await);
    let context = BotUser(Mutex::default());
    let command =
        async |name: &str, args: &str| -> CommandResult { commands::run(&context, name, args, &alice).await.unwrap() };
    assert_eq!(command("resume", "").await.message, "No previous conversations found.");
    assert_eq!(command("sessions", "").await.message, "No conversations found.");

    let bobs = conversations::create(Some("Bob's"), Some(&bob), Some("telegram")).await.unwrap();
    let web = conversations::create(Some("Web"), None, Some("web")).await.unwrap();
    let mut mine = Vec::new();
    for title in [None, Some("Two"), Some("Three"), Some("Four"), Some("Five"), Some("Six")] {
        mine.push(conversations::create(title, Some(&alice), Some("telegram")).await.unwrap());
    }
    conversations::append_message(&mine[5], "user", "hi", Default::default(), 0).await.unwrap();

    for other in [&bobs, &web, &bobs[..8].to_string(), &"#7".to_string(), &"#0".to_string(), &"#x".to_string()] {
        let result = command("resume", other).await;
        assert_eq!((result.success, result.message), (false, format!("Could not find conversation: {other}")));
    }
    assert_eq!(context.conversation_id(&alice), None);

    for (reference, id, message) in [
        (mine[5][..8].to_string(), &mine[5], "Resumed: Six (1 messages)"),
        ("#6".to_string(), &mine[0], "Resumed: Untitled (0 messages)"),
        (mine[1].clone(), &mine[1], "Resumed: Two (0 messages)"),
    ] {
        let result = command("resume", &reference).await;
        assert_eq!((result.success, result.message.as_str()), (true, message));
        assert_eq!(context.conversation_id(&alice).as_ref(), Some(id));
    }

    let first = command("sessions", "0").await.message;
    assert!(first.starts_with("Conversations (page 1):\n\n  #1 Six\n     "), "{first}");
    assert!(first.contains(&format!(" | 1 msgs\n     {}\n\n  #2 Five\n", mine[5])), "{first}");
    let end = format!("     {}\n\n/resume #<number> or /resume <id> to continue\n/sessions 2 for next page", mine[1]);
    assert!(first.ends_with(&end), "{first}");
    let second = command("sessions", "2").await.message;
    assert!(second.starts_with("Conversations (page 2):\n\n  #6 Untitled\n"), "{second}");
    assert!(second.ends_with("\n\n/resume #<number> or /resume <id> to continue"), "{second}");
    assert_eq!(command("sessions", "3").await.message, "No conversations on page 3.");
    assert_eq!(command("sessions", "two").await.message, "Usage: /sessions [page]\nExample: /sessions 2");
    let recent = command("resume", "").await.message;
    assert!(recent.starts_with("Recent conversations:\n\n  #1 Six\n"), "{recent}");
    assert!(recent.ends_with("\n\nUsage: /resume <id> or /resume #<number>"), "{recent}");
}

async fn without_a_database_a_chat_still_answers() {
    // Nothing listens there; after a failed attempt every query fails at once.
    db::connect_to("postgres://knik@127.0.0.1:1/knik").await.unwrap_err();
    let client = client(&saying("hi"));

    let reply = client.chat(request("hello", Some("some-id"), "usr_1")).await.unwrap();
    assert_eq!((reply.text.as_str(), reply.conversation_id), ("hi", None));
    let events: Vec<_> = client.stream(request("hello", None, "usr_1")).map(Result::unwrap).collect().await;
    assert!(matches!(&events[..], [StreamEvent::TextDelta(_), StreamEvent::Done { conversation_id: None, .. }]));

    let context = BotUser(Mutex::default());
    let resumed = commands::run(&context, "resume", "some-id", "usr_1").await.unwrap();
    let message = "The conversation database is unavailable right now. Please try again later.";
    assert_eq!((resumed.success, resumed.message.as_str()), (false, message));
    assert_eq!(commands::run(&context, "sessions", "", "usr_1").await.unwrap().message, "No conversations found.");
}
