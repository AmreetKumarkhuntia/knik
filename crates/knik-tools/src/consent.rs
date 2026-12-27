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
pub fn parse_reply(text: &str) -> Option<ConsentReply> {
    match text.trim().to_lowercase().as_str() {
        "yes all" | "ya" => Some(ConsentReply::YesAll),
        "yes" | "y" => Some(ConsentReply::Yes),
        "no" | "n" => Some(ConsentReply::No),
        _ => None,
    }
}

pub const DEFAULT_CHOICES: &str = "Reply yes (y) / yes all (ya) / no";

const MAX_ARGUMENT_CHARS: usize = 300;

/// `choices` is the part each app words its own way.
pub fn format_prompt(request: &ConsentRequest, choices: &str) -> String {
    let shown = |value| {
        let text = repr(value);
        match text.char_indices().nth(MAX_ARGUMENT_CHARS) {
            // Said out loud, so nobody approves a command whose end they did not see.
            Some((end, _)) => format!("{}… (+{} more characters)", &text[..end], text[end..].chars().count()),
            None => text,
        }
    };
    let args: Vec<_> = request.args.iter().map(|(name, value)| format!("{name}={}", shown(value))).collect();
    format!("Allow {}({})? {choices}", request.tool_name, args.join(", "))
}

/// The value as Python writes it: `'text'`, `True`, `None`, `[1, 2]`, `{'a': 1}`.
pub(crate) fn repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => repr_text(text),
        Value::Array(items) => format!("[{}]", items.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Object(fields) => {
            let fields: Vec<_> = fields.iter().map(|(name, v)| format!("{}: {}", repr_text(name), repr(v))).collect();
            format!("{{{}}}", fields.join(", "))
        }
    }
}

/// What does not print (control characters, text-direction marks) is escaped: users read this before approving a call.
fn repr_text(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut shown = String::from(quote);
    for c in text.chars() {
        match c {
            '\\' | '\n' | '\r' | '\t' => shown.extend(c.escape_default()),
            '\'' | '"' if c == quote => shown.extend(['\\', c]),
            '\'' | '"' => shown.push(c),
            // escape_debug leaves what prints as the one character it is.
            _ if c.escape_debug().count() == 1 => shown.push(c),
            _ => shown.push_str(&match u32::from(c) {
                code @ ..=0xff => format!("\\x{code:02x}"),
                code @ ..=0xffff => format!("\\u{code:04x}"),
                code => format!("\\U{code:08x}"),
            }),
        }
    }
    shown.push(quote);
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn prompt(args: Value) -> String {
        let args = args.as_object().unwrap().clone();
        format_prompt(&ConsentRequest { tool_name: "shell".into(), args }, DEFAULT_CHOICES)
    }

    #[test]
    fn replies() {
        for (text, reply) in [
            ("yes all", Some(ConsentReply::YesAll)),
            ("  YA \n", Some(ConsentReply::YesAll)),
            ("Y", Some(ConsentReply::Yes)),
            ("no", Some(ConsentReply::No)),
            ("", None),
            ("yes please", None),
        ] {
            assert_eq!(parse_reply(text), reply, "{text:?}");
        }
    }

    #[test]
    fn prompts_show_the_arguments() {
        assert_eq!(prompt(json!({})), "Allow shell()? Reply yes (y) / yes all (ya) / no");
        assert_eq!(
            prompt(json!({"command": "ls", "timeout": 5, "a": true, "b": null, "c": {"d": [1.5, "e"]}})),
            "Allow shell(command='ls', timeout=5, a=True, b=None, c={'d': [1.5, 'e']})? \
             Reply yes (y) / yes all (ya) / no"
        );
        let long = format!("Allow shell(content='{}… (+102 more characters))? {DEFAULT_CHOICES}", "é".repeat(299));
        assert_eq!(prompt(json!({"content": "é".repeat(400)})), long);
    }

    #[test]
    fn hidden_characters_are_escaped() {
        assert_eq!(repr(&json!("a\nb\r\t\\")), r"'a\nb\r\t\\'");
        assert_eq!(repr(&json!("\u{1b}[2K\u{0}\u{202e}\u{200b}\u{e0001}")), r"'\x1b[2K\x00\u202e\u200b\U000e0001'");
        assert_eq!(repr(&json!("it's")), r#""it's""#);
        assert_eq!(repr(&json!("'\"")), r#"'\'"'"#);
    }
}
