//! The interactive terminal chat.

mod commands;
mod history;
mod input;

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use futures::StreamExt;
use knik_ai::commands::CommandContext;
use knik_ai::{AiClient, ChatRequest, ClientSettings, StreamEvent, Usage};
use knik_core::config::{Config, knik_dir};
use knik_core::db::ConversationScope;
use knik_services::tts::Speaker;
use serde_json::{Map, Value};
use tracing::{error, info, warn};

use history::History;
use input::{ConsoleConsentGate, Input, show};

const USER_ID: &str = "console_user";
const ASSISTANT: &str = "AI: ";
const SPEECH_TIMEOUT: Duration = Duration::from_secs(500);

/// Chat on the terminal until the user leaves with /exit, Ctrl+C or the end of the input.
pub async fn run() -> Result<()> {
    info!("Initializing console application...");
    // A setting that is not valid only warns, so a typo in the file never blocks the console.
    let settings = local_settings(&knik_dir().join("settings.json"));
    let config = Config::from_env().with_overrides(&settings);
    Config::install(config.clone());

    let input = Input::stdin();
    let mut console = Console::new(config, &input).await;
    welcome();
    tokio::select! {
        () = console.chat(&input) => {}
        Ok(()) = tokio::signal::ctrl_c() => {
            println!("\n");
            warn!("Interrupted by user");
        }
    }

    info!("Shutting down console application...");
    knik_tools::cleanup_all().await;
    info!("Thanks for using Knik Console! 👋");
    Ok(())
}

fn welcome() {
    let line = "=".repeat(60);
    println!("\n{line}\n🤖 Knik Console - Your AI Assistant with Voice\n{line}");
    println!("\nType '/help' for available commands\nType '/exit' to quit\n");
}

/// The settings that override the env ones; none when there is no file or it is not a JSON object.
fn local_settings(path: &Path) -> Map<String, Value> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Map::new(),
        Err(e) => {
            warn!("Ignoring {}: {e}", path.display());
            return Map::new();
        }
    };
    serde_json::from_str(&text).unwrap_or_else(|e| {
        warn!("Ignoring {}: expected a JSON object: {e}", path.display());
        Map::new()
    })
}

struct Console {
    config: Config,
    session: Session,
    history: History,
    speaker: Option<Arc<Speaker>>,
    debug: bool,
    running: bool,
}

/// What the shared commands act on: the console has one user and one client.
struct Session {
    client: Arc<AiClient>,
    conversation_id: Mutex<Option<String>>,
}

#[async_trait]
impl CommandContext for Session {
    async fn client(&self, _user_id: &str) -> Result<Arc<AiClient>> {
        Ok(self.client.clone())
    }

    fn conversation_id(&self, _user_id: &str) -> Option<String> {
        self.conversation_id.lock().unwrap().clone()
    }

    fn set_conversation_id(&self, _user_id: &str, conversation_id: &str) {
        *self.conversation_id.lock().unwrap() = Some(conversation_id.into());
    }

    fn clear_conversation_id(&self, _user_id: &str) {
        *self.conversation_id.lock().unwrap() = None;
    }

    /// The console belongs to whoever runs the app, as the web app does, so it sees what the web sees; never a bot
    /// user's conversations.
    fn conversation_scope(&self, _user_id: &str) -> ConversationScope {
        ConversationScope::local()
    }
}

impl Console {
    async fn new(config: Config, input: &Arc<Input>) -> Self {
        let gate = Arc::new(ConsoleConsentGate(input.clone()));
        let tools = knik_tools::create_tool_registry(Some(gate), &HashSet::new());
        let client = Arc::new(AiClient::new(ClientSettings::from_config(&config), Some(tools)).await);
        let session = Session { client, conversation_id: Mutex::new(None) };
        let mut console =
            Console { config, session, history: History::default(), speaker: None, debug: false, running: true };
        console.start_speaker();
        console
    }

    /// Starts speech on first need, so a console that stays silent never loads the voice model.
    fn start_speaker(&mut self) {
        if self.config.enable_voice_output && self.speaker.is_none() {
            self.speaker = Some(Speaker::start(&self.config.voice_name));
        }
    }

    async fn chat(&mut self, input: &Input) {
        while self.running {
            let Some(line) = input.ask("You: ").await else {
                println!("\n");
                return;
            };
            let text = line.trim();
            if text.is_empty() {
                continue;
            }
            info!("User query: {text}");
            if text.starts_with('/') {
                self.print_debug(&format!("Executing command: {text}"));
                let reply = self.command(text).await;
                println!("{ASSISTANT}{reply}\n");
            } else if let Err(e) = self.answer(text).await {
                println!("\n❌ Error: {e:#}");
                error!("Error: {e:#}");
            }
        }
    }

    async fn command(&mut self, text: &str) -> String {
        let Some((name, args)) = knik_ai::commands::parse(text) else {
            return "[VALIDATION FAILED] Invalid command format".into();
        };
        if name == "new" {
            self.history.clear();
        }
        match knik_ai::commands::run(&self.session, &name, &args, USER_ID).await {
            Some(result) => result.message,
            None => self.run_own(&name, &args).await,
        }
    }

    /// Prints the reply while it is produced and speaks it.
    async fn answer(&mut self, prompt: &str) -> Result<()> {
        self.print_debug(&format!("Processing input: {}...", prompt.chars().take(50).collect::<String>()));
        self.print_debug(&format!("Querying AI with provider: {}", self.session.client.provider_name()));
        let history = self.history.messages(self.config.history_context_size.try_into().unwrap_or(0));
        self.print_debug(&format!("Passing {} history messages to AI", history.len()));
        show(&format!("\n{ASSISTANT}"));

        let mut events = self.session.client.clone().stream(ChatRequest {
            prompt: prompt.into(),
            history: Some(history),
            max_tokens: self.config.max_tokens,
            temperature: Some(self.config.temperature),
            save: None,
        });

        let speaker = self.speaker.clone().filter(|_| self.config.enable_voice_output);
        let (mut reply, mut chunks, mut usage) = (String::new(), 0, None);
        while let Some(event) = events.next().await {
            match event? {
                StreamEvent::TextDelta(text) | StreamEvent::Error(text) => {
                    show(&text);
                    if let Some(speaker) = speaker.as_ref().filter(|_| !text.trim().is_empty()) {
                        speaker.say(&text);
                    }
                    reply += &text;
                    chunks += 1;
                }
                StreamEvent::Done { usage: reported, .. } => usage = reported,
                _ => {}
            }
        }
        // Gemini refuses a history with an empty reply in it.
        if !reply.trim().is_empty() {
            self.history.add(prompt, &reply);
        }
        println!("\n");
        self.print_summary(&reply, chunks, usage);

        if let Some(speaker) = speaker {
            self.print_debug("Waiting for audio playback to complete...");
            let speaking = async {
                while !speaker.is_idle() {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            };
            if tokio::time::timeout(SPEECH_TIMEOUT, speaking).await.is_err() {
                warn!("Still speaking after {}s, not waiting any longer", SPEECH_TIMEOUT.as_secs());
            }
            self.print_debug("Audio playback complete!");
        }
        Ok(())
    }

    fn print_summary(&self, reply: &str, chunks: usize, usage: Option<Usage>) {
        match usage {
            Some(Usage { input_tokens, output_tokens, total_tokens }) => {
                println!("  [tokens: {input_tokens} in / {output_tokens} out / {total_tokens} total]");
            }
            None => self.print_debug("No token usage data available"),
        }
        if reply.is_empty() {
            self.print_debug("No response received from AI!");
        } else {
            info!("AI response: {reply}");
            let (words, chars) = (reply.split_whitespace().count(), reply.chars().count());
            self.print_debug(&format!("Response stats: {words} words, {chars} chars"));
        }
        self.print_debug(&format!("Streaming complete! ({chunks} chunks)"));
    }

    fn print_debug(&self, text: &str) {
        if self.debug {
            println!("🐛 [DEBUG] {text}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_settings_file_is_optional_and_must_hold_an_object() {
        let path = std::env::temp_dir().join(format!("knik-console-{}.json", std::process::id()));
        let read = |content: &str| {
            std::fs::write(&path, content).unwrap();
            local_settings(&path)
        };
        assert_eq!(read(r#"{"ai_model": "m2"}"#)["ai_model"], "m2");
        for unusable in ["{not json", "[1, 2]", "null"] {
            assert!(read(unusable).is_empty(), "{unusable}");
        }
        std::fs::remove_file(&path).unwrap();
        assert!(local_settings(&path).is_empty());
    }
}
