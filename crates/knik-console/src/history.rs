use std::collections::VecDeque;

use chrono::{DateTime, Local};
use knik_ai::Message;

const MAX_TURNS: usize = 50;

/// The turns of this chat, kept in memory only.
#[derive(Default)]
pub struct History {
    turns: VecDeque<Turn>,
}

struct Turn {
    at: DateTime<Local>,
    user: String,
    assistant: String,
}

impl History {
    pub fn add(&mut self, user: &str, assistant: &str) {
        if self.turns.len() == MAX_TURNS {
            self.turns.pop_front();
        }
        self.turns.push_back(Turn { at: Local::now(), user: user.into(), assistant: assistant.into() });
    }

    pub fn clear(&mut self) {
        self.turns.clear();
    }

    /// The last `turns` turns as context for the model.
    pub fn messages(&self, turns: usize) -> Vec<Message> {
        let skipped = self.turns.len().saturating_sub(turns);
        let shown = self.turns.iter().skip(skipped);
        shown
            .flat_map(|turn| {
                let reply = Message::Assistant { text: turn.assistant.clone(), tool_calls: vec![] };
                [Message::User(turn.user.clone()), reply]
            })
            .collect()
    }

    /// What /history shows.
    pub fn show(&self) -> String {
        if self.turns.is_empty() {
            return "No conversation history yet.".into();
        }
        let mut text = String::from("\n📜 Conversation History:");
        for (index, turn) in self.turns.iter().enumerate() {
            let reply: String = turn.assistant.chars().take(100).collect();
            let (number, at) = (index + 1, turn.at.format("%H:%M:%S"));
            text += &format!("\n\n[{number}] {at}\n  You: {}\n  AI:  {reply}...", turn.user);
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_turns_become_messages_and_only_fifty_are_kept() {
        let mut history = History::default();
        for number in 0..60 {
            history.add(&format!("q{number}"), "a");
        }
        assert!(history.messages(0).is_empty());
        let reply = Message::Assistant { text: "a".into(), tool_calls: vec![] };
        assert_eq!(history.messages(1), [Message::User("q59".into()), reply]);
        let all = history.messages(100);
        assert_eq!((all.len(), &all[0]), (100, &Message::User("q10".into())));
    }

    #[test]
    fn the_listing_cuts_long_replies_by_characters() {
        let mut history = History::default();
        assert_eq!(history.show(), "No conversation history yet.");
        history.add("hi", &"é".repeat(150));
        let shown = history.show();
        assert!(shown.starts_with("\n📜 Conversation History:\n\n[1] "), "{shown}");
        assert!(shown.ends_with(&format!("\n  You: hi\n  AI:  {}...", "é".repeat(100))), "{shown}");
    }
}
