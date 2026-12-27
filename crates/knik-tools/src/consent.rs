//! Asking the user before a tool runs, plus the prompt and reply wording the apps share.

use async_trait::async_trait;
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsentReply {
    /// Approve this call only.
    Yes,
    /// Approve every later call of this tool too.
    YesAll,
    No,
}

#[derive(Clone, Debug)]
pub struct ConsentRequest {
    pub tool_name: String,
    pub args: Map<String, Value>,
}

/// How long a gate waits for the user's answer before it counts as a no.
pub const CONSENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

#[async_trait]
pub trait ConsentGate: Send + Sync {
    async fn request(&self, request: ConsentRequest) -> ConsentReply;
}

/// `None` when the text is not a recognised answer; the gates treat that as a denial.
#[allow(unused_variables)]
pub fn parse_reply(text: &str) -> Option<ConsentReply> {
    todo!()
}

pub const DEFAULT_CHOICES: &str = "Reply yes (y) / yes all (ya) / no";

/// `choices` is the part each app words its own way.
#[allow(unused_variables)]
pub fn format_prompt(request: &ConsentRequest, choices: &str) -> String {
    todo!()
}
