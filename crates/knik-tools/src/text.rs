//! Working on a piece of text.

use std::sync::LazyLock;

use async_trait::async_trait;
use regex::{NoExpand, Regex, RegexBuilder};
use serde_json::{Value, json};

use crate::args::Args;
use crate::registry::{ToolGroup, error, no_implementation};

static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b").expect("a valid pattern"));
/// A URL is letters, everything from `$` to `_` in ASCII (digits, `%`, `/`, `?`, `=`...), `!`, `#` and `~`.
static URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https?://[a-z$-_!#~]+").expect("a valid pattern"));

pub struct TextTools;

#[async_trait]
impl ToolGroup for TextTools {
    fn name(&self) -> &'static str {
        "text"
    }

    fn needs_consent(&self) -> bool {
        false
    }

    fn definitions(&self) -> Vec<Value> {
        definitions()
    }

    async fn execute(&self, tool: &str, args: Args) -> Value {
        let text = args.text("text");
        match tool {
            "word_count" => word_count(text).into(),
            "find_and_replace" => {
                find_and_replace(text, args.text("find"), args.text("replace"), args.flag("case_sensitive"))
            }
            "extract_emails" => extract(&EMAIL, text, "email addresses").into(),
            "extract_urls" => extract(&URL, text, "URLs").into(),
            "text_case_convert" => convert_case(text, args.text("case_type")).into(),
            _ => no_implementation(tool),
        }
    }
}

fn word_count(text: &str) -> String {
    let chars = text.chars().count();
    format!(
        "Words: {}, Characters: {chars}, Characters (no spaces): {}, Lines: {}",
        text.split_whitespace().count(),
        chars - text.matches(' ').count(),
        count_lines(text)
    )
}

/// Counts every line break Unicode knows. One at the very end does not start another line.
pub fn count_lines(text: &str) -> usize {
    let is_break =
        |c| matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}');
    text.replace("\r\n", "\n").split_terminator(is_break).count()
}

fn find_and_replace(text: &str, find: &str, replacement: &str, case_sensitive: bool) -> Value {
    if case_sensitive {
        return text.replace(find, replacement).into();
    }
    match RegexBuilder::new(&regex::escape(find)).case_insensitive(true).build() {
        Ok(pattern) => pattern.replace_all(text, NoExpand(replacement)).into(),
        Err(e) => error(e),
    }
}

fn extract(pattern: &Regex, text: &str, what: &str) -> String {
    let found: Vec<_> = pattern.find_iter(text).map(|found| found.as_str()).collect();
    if found.is_empty() { format!("No {what} found") } else { found.join(", ") }
}

fn convert_case(text: &str, case_type: &str) -> String {
    match case_type.to_lowercase().as_str() {
        "upper" => text.to_uppercase(),
        "lower" => text.to_lowercase(),
        "title" => title(text),
        "capitalize" => capitalize(text),
        "snake" => separated(text, '_'),
        "camel" => camel(text),
        "kebab" => separated(text, '-'),
        _ => format!("Unknown case type: {case_type}. Use: upper, lower, title, capitalize, snake, camel, kebab"),
    }
}

/// Upper case for each letter that does not follow another one, lower case for the rest.
fn title(text: &str) -> String {
    let mut converted = String::new();
    let mut in_word = false;
    for c in text.chars() {
        if in_word {
            converted.extend(c.to_lowercase());
        } else {
            converted.extend(c.to_uppercase());
        }
        in_word = c.is_uppercase() || c.is_lowercase();
    }
    converted
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    let first: String = chars.next().into_iter().flat_map(char::to_uppercase).collect();
    first + &chars.as_str().to_lowercase()
}

/// Lower case with `separator` in place of spaces, `-` and `_`, and before each capital that starts a new word.
fn separated(text: &str, separator: char) -> String {
    let mut converted = String::new();
    for c in text.chars() {
        if matches!(c, ' ' | '-' | '_') {
            converted.push(separator);
            continue;
        }
        if c.is_ascii_uppercase() && !converted.is_empty() && !converted.ends_with(separator) {
            converted.push(separator);
        }
        converted.extend(c.to_lowercase());
    }
    converted
}

fn camel(text: &str) -> String {
    let spaced = text.replace(['_', '-'], " ");
    let mut words = spaced.split_whitespace();
    match words.next() {
        Some(first) => first.to_lowercase() + &words.map(capitalize).collect::<String>(),
        None => text.to_string(),
    }
}

fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "word_count",
            "description": "Count words, characters, and lines in text",
            "parameters": {
                "type": "object",
                "properties": {"text": {"type": "string", "description": "Text to analyze"}},
                "required": ["text"],
            },
        }),
        json!({
            "name": "find_and_replace",
            "description": "Find and replace text in a string",
            "parameters": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "Text to process"},
                    "find": {"type": "string", "description": "Text to find"},
                    "replace": {"type": "string", "description": "Text to replace with"},
                    "case_sensitive": {
                        "type": "boolean",
                        "description": "Whether search is case-sensitive (default: true)",
                        "default": true,
                    },
                },
                "required": ["text", "find", "replace"],
            },
        }),
        json!({
            "name": "extract_emails",
            "description": "Extract email addresses from text",
            "parameters": {
                "type": "object",
                "properties": {"text": {"type": "string", "description": "Text to extract emails from"}},
                "required": ["text"],
            },
        }),
        json!({
            "name": "extract_urls",
            "description": "Extract URLs from text",
            "parameters": {
                "type": "object",
                "properties": {"text": {"type": "string", "description": "Text to extract URLs from"}},
                "required": ["text"],
            },
        }),
        json!({
            "name": "text_case_convert",
            "description": "Convert text to different cases (upper, lower, title, capitalize, snake_case, camelCase, kebab-case)",
            "parameters": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "Text to convert"},
                    "case_type": {
                        "type": "string",
                        "description": "Case type: upper, lower, title, capitalize, snake, camel, kebab",
                    },
                },
                "required": ["text", "case_type"],
            },
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts() {
        assert_eq!(word_count("two wörds\n"), "Words: 2, Characters: 10, Characters (no spaces): 9, Lines: 1");
        assert_eq!(word_count(""), "Words: 0, Characters: 0, Characters (no spaces): 0, Lines: 0");
        assert_eq!(count_lines("a\r\nb\rc\n\nd"), 5);
    }

    #[test]
    fn replaces() {
        assert_eq!(find_and_replace("Hello world", "world", "Rust", true), "Hello Rust");
        assert_eq!(find_and_replace("Hello HELLO", "hello", r"$0 \1", false), r"$0 \1 $0 \1");
        assert_eq!(find_and_replace("a.b", ".", "-", false), "a-b");
        assert_eq!(find_and_replace("ab", "", "-", true), "-a-b-");
    }

    #[test]
    fn extracts() {
        let emails = |text| extract(&EMAIL, text, "email addresses");
        assert_eq!(emails("a.b+c@x.co.uk, me@y.org|you"), "a.b+c@x.co.uk, me@y.org");
        assert_eq!(emails("bad@addr.x"), "No email addresses found");
        let urls = |text| extract(&URL, text, "URLs");
        assert_eq!(
            urls("see http://a.b/~me/p%20q?x=1&y=2#top or https://C.d"),
            "http://a.b/~me/p%20q?x=1&y=2#top, https://C.d"
        );
        assert_eq!(urls("ftp://a.b"), "No URLs found");
    }

    #[test]
    fn converts_case() {
        for (text, case_type, expected) in [
            ("straße", "UPPER", "STRASSE"),
            ("HELLO", "lower", "hello"),
            ("hello wORLD they're 3d", "title", "Hello World They'Re 3D"),
            ("éCOLE Nord", "capitalize", "École nord"),
            ("camelCase", "snake", "camel_case"),
            ("Hello World-foo", "snake", "hello_world_foo"),
            ("HTTPGet", "snake", "h_t_t_p_get"),
            ("snake_case Text", "kebab", "snake-case-text"),
            ("snake_case-and more", "camel", "snakeCaseAndMore"),
            ("", "camel", ""),
        ] {
            assert_eq!(convert_case(text, case_type), expected, "{text} {case_type}");
        }
        let unknown = "Unknown case type: loud. Use: upper, lower, title, capitalize, snake, camel, kebab";
        assert_eq!(convert_case("x", "loud"), unknown);
    }
}
