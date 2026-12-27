use super::TOO_LARGE;
use super::value::Val::{self, Float, Int, Str};

#[derive(Clone, Debug)]
pub(super) enum Token {
    Literal(Val),
    Name(String),
    Op(&'static str),
}

impl Token {
    pub(super) fn describe(&self) -> String {
        match self {
            Token::Literal(value) => format!("{} value", value.type_name()),
            Token::Name(name) => format!("'{name}'"),
            Token::Op(op) => format!("'{op}'"),
        }
    }
}

/// Longer ones first, so that `**` is not read as two `*`.
const OPERATORS: &[&str] = &[
    "**", "//", "==", "!=", "<=", ">=", "+", "-", "*", "/", "%", "<", ">", "(", ")", "[", "]", "{", "}", ",", ":", ".",
];

pub(super) fn tokenize(source: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut rest = source.trim_start();
    while let Some(c) = rest.chars().next() {
        let length;
        if c == '"' || c == '\'' {
            let (text, after) = string_literal(rest)?;
            tokens.push(Token::Literal(Str(text)));
            length = rest.len() - after.len();
        } else if c.is_ascii_digit() || (c == '.' && rest[1..].starts_with(|c: char| c.is_ascii_digit())) {
            length = number_length(rest);
            tokens.push(Token::Literal(number_literal(&rest[..length])?));
        } else if c.is_alphabetic() || c == '_' {
            length = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len());
            tokens.push(Token::Name(rest[..length].to_string()));
        } else if let Some(op) = OPERATORS.iter().find(|op| rest.starts_with(**op)) {
            length = op.len();
            tokens.push(Token::Op(op));
        } else if c == '^' {
            return Err("'^' is not supported; use ** for a power".into());
        } else {
            return Err(format!("unexpected character '{c}'"));
        }
        rest = rest[length..].trim_start();
    }
    Ok(tokens)
}

/// How much of `source` belongs to the number it starts with, letters included so that `5px` is refused as a whole.
fn number_length(source: &str) -> usize {
    let mut previous = ' ';
    source
        .find(|c: char| {
            let exponent_sign = (c == '+' || c == '-') && matches!(previous, 'e' | 'E');
            let part = c.is_alphanumeric() || c == '_' || c == '.' || exponent_sign;
            previous = c;
            !part
        })
        .unwrap_or(source.len())
}

fn number_literal(text: &str) -> Result<Val, String> {
    let invalid = || format!("invalid number '{text}'");
    let lone_underscore = |c| c == '_';
    if text.contains("__") || text.starts_with(lone_underscore) || text.ends_with(lone_underscore) {
        return Err(invalid());
    }
    let digits = text.replace('_', "");
    if digits.bytes().all(|b| b.is_ascii_digit()) {
        if digits.starts_with('0') && digits.bytes().any(|b| b != b'0') {
            return Err(format!("invalid number '{text}': leading zeros are not allowed"));
        }
        return digits.parse().map(Int).map_err(|_| TOO_LARGE.into());
    }
    if !digits.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b)) {
        return Err(invalid());
    }
    digits.parse().map(Float).map_err(|_| invalid())
}

/// The string `source` starts with, and what follows it.
fn string_literal(source: &str) -> Result<(String, &str), String> {
    const UNTERMINATED: &str = "a string is missing its closing quote";
    let triple = source.starts_with("'''") || source.starts_with("\"\"\"");
    let quote = &source[..if triple { 3 } else { 1 }];
    let mut rest = &source[quote.len()..];
    let mut text = String::new();
    loop {
        if let Some(after) = rest.strip_prefix(quote) {
            return Ok((text, after));
        }
        let mut chars = rest.chars();
        match chars.next().ok_or(UNTERMINATED)? {
            '\n' if !triple => return Err(UNTERMINATED.into()),
            '\\' => {
                let escaped = chars.next().ok_or(UNTERMINATED)?;
                let digits = match escaped {
                    'x' => 2,
                    'u' => 4,
                    'U' => 8,
                    _ => 0,
                };
                if digits > 0 {
                    let hex = chars.as_str().get(..digits).filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()));
                    let code = hex.and_then(|hex| u32::from_str_radix(hex, 16).ok()).and_then(char::from_u32);
                    text.push(code.ok_or_else(|| format!("invalid \\{escaped} escape in a string"))?);
                    rest = &chars.as_str()[digits..];
                    continue;
                }
                match escaped {
                    '\n' => {}
                    'n' => text.push('\n'),
                    't' => text.push('\t'),
                    'r' => text.push('\r'),
                    '\\' | '\'' | '"' => text.push(escaped),
                    '0'..='7' | 'a' | 'b' | 'f' | 'v' | 'N' => {
                        return Err(format!("the escape \\{escaped} is not supported in a string"));
                    }
                    // Python keeps the backslash of an escape it does not know.
                    other => text.extend(['\\', other]),
                }
            }
            c => text.push(c),
        }
        rest = chars.as_str();
    }
}
