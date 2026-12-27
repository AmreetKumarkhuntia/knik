//! The AI client: one interface over every provider, with stored conversations, tools and the chat commands.

mod cache;
mod client;
pub mod commands;
mod compaction;
mod conversation;
#[cfg(test)]
mod db_tests;
mod events;
mod history;
mod messages;
mod model;
pub mod pricing;
pub mod providers;
mod settings;
#[cfg(test)]
mod testing;
mod titles;
pub mod tokens;
mod tools;

pub use cache::ClientCache;
pub use client::{AiClient, ChatReply, ChatRequest, SaveTo};
pub use events::StreamEvent;
pub use messages::{Message, ToolCall, Usage};
pub use providers::ModelInfo;
pub use settings::ClientSettings;
pub use tools::ToolProvider;
