//! What the user types: chat messages, and answers to consent prompts.

use std::io::Write;
use std::sync::Arc;

use async_trait::async_trait;
use knik_tools::consent::{ConsentGate, ConsentReply, ConsentRequest, format_prompt, parse_reply};
use tokio::sync::Mutex;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tracing::{info, warn};

const CONSENT_CHOICES: &str = "[yes (y) / yes all (ya) / no]";

/// Each line goes to whoever asks for it, and those who ask at the same time take turns. So an answer typed at a
/// consent prompt never becomes a chat message, and parallel tool calls ask one after the other.
pub struct Input {
    lines: Mutex<UnboundedReceiver<String>>,
}

impl Input {
    /// Reads stdin on its own thread, because a blocked read can be neither awaited nor cancelled.
    pub fn stdin() -> Arc<Self> {
        let (sender, lines) = unbounded_channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Arc::new(Input { lines: Mutex::new(lines) })
    }

    /// Shows the prompt and waits for a line; `None` once the input has ended.
    pub async fn ask(&self, prompt: &str) -> Option<String> {
        let mut lines = self.lines.lock().await;
        show(prompt);
        lines.recv().await
    }
}

/// Prints without a line break, at once.
pub fn show(text: &str) {
    print!("{text}");
    let _ = std::io::stdout().flush();
}

/// Asks on the terminal, for as long as the user takes.
pub struct ConsoleConsentGate(pub Arc<Input>);

#[async_trait]
impl ConsentGate for ConsoleConsentGate {
    async fn request(&self, request: ConsentRequest) -> ConsentReply {
        let tool = &request.tool_name;
        info!("Consent prompt for {tool}");
        let Some(answer) = self.0.ask(&format!("\n{}: ", format_prompt(&request, CONSENT_CHOICES))).await else {
            warn!("Consent interrupted for {tool}");
            return ConsentReply::No;
        };
        let reply = parse_reply(&answer).unwrap_or(ConsentReply::No);
        info!("Consent for {tool}: {reply:?}");
        reply
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lines_go_to_those_who_ask_in_turn_until_the_input_ends() {
        let (sender, lines) = unbounded_channel();
        let input = Input { lines: Mutex::new(lines) };
        let typing = async {
            tokio::task::yield_now().await;
            sender.send("y".into()).unwrap();
            sender.send("no".into()).unwrap();
            drop(sender);
        };
        let (first, second, ()) = tokio::join!(input.ask("first? "), input.ask("second? "), typing);
        assert_eq!((first.as_deref(), second.as_deref()), (Some("y"), Some("no")));
        assert_eq!(input.ask("third? ").await, None);
    }

    #[tokio::test]
    #[ignore = "needs the knik-tools consent wording, which is another branch"]
    async fn an_unclear_answer_or_the_end_of_the_input_denies() {
        let (sender, lines) = unbounded_channel();
        let gate = ConsoleConsentGate(Arc::new(Input { lines: Mutex::new(lines) }));
        let request = ConsentRequest { tool_name: "shell".into(), args: Default::default() };
        for answer in ["Yes All", " y ", "whatever"] {
            sender.send(answer.into()).unwrap();
        }
        drop(sender);
        for expected in [ConsentReply::YesAll, ConsentReply::Yes, ConsentReply::No, ConsentReply::No] {
            assert_eq!(gate.request(request.clone()).await, expected);
        }
    }
}
