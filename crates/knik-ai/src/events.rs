use serde_json::{Map, Value};

use crate::messages::Usage;

/// What `AiClient::stream` yields.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    /// The conversation the reply belongs to, created if needed. Sent before any text; never sent when the chat is
    /// not saved or the database is unavailable.
    ConversationReady { conversation_id: String },
    /// The next piece of the reply.
    TextDelta(String),
    /// The model called a tool; `ToolCallFinished` with the same id follows once it returns.
    ToolCallStarted { tool_name: String, tool_call_id: String, tool_args: Map<String, Value> },
    /// A tool returned; `result_preview` is the first 200 characters of its result.
    ToolCallFinished { tool_name: String, tool_call_id: String, result_preview: String },
    /// The provider failed mid-stream. Reads "Chat streaming error: ..." and is part of the reply text, so the apps
    /// show it like a `TextDelta` and it is saved with the reply. Only `Done` follows.
    Error(String),
    /// The last event, after the reply is saved. `usage` is `None` if the provider reported none.
    Done { conversation_id: Option<String>, usage: Option<Usage>, full_response: String },
}
