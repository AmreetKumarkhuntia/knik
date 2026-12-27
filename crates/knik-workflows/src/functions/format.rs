//! `string_format`: the part of Python's `str.format` that named values use.

use std::sync::LazyLock;

use knik_core::expression::to_text;
use regex::Regex;
use serde_json::{Map, Value};

/// Longest padding and most decimals a placeholder may ask for.
const MAX_WIDTH: usize = 1000;

static SPEC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:(.)?([<>^]))?(0)?(\d+)?(,)?(?:\.(\d+))?([sdf%])?$").expect("a valid pattern"));

/// `template` with each `{name}`, `{name[key]}` and `{name:spec}` replaced by its value; `{{` and `}}` are braces.
pub(super) fn format(template: &str, values: &Map<String, Value>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(at) = rest.find(['{', '}']) {
        out.push_str(&rest[..at]);
        let brace = &rest[at..at + 1];
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix(brace) {
            out.push_str(brace);
            rest = after;
        } else if brace == "}" {
            return Err("Single '}' encountered in format string".into());
        } else {
            let (placeholder, after) = rest.split_once('}').ok_or("expected '}' before end of string")?;
            let (path, spec) = placeholder.split_once(':').unwrap_or((placeholder, ""));
            out.push_str(&format_value(lookup(path, values)?, spec)?);
            rest = after;
        }
    }
    out.push_str(rest);
    Ok(out)
}

fn lookup<'a>(path: &str, values: &'a Map<String, Value>) -> Result<&'a Value, String> {
    let (name, keys) = path.split_at(path.find('[').unwrap_or(path.len()));
    if name.contains(['.', '!']) {
        return Err(format!("'{{{path}}}' is not supported; use {{name}}, {{name[key]}} or {{name:spec}}"));
    }
    let mut value = values.get(name).ok_or_else(|| format!("'{name}'"))?;
    let mut rest = keys;
    while !rest.is_empty() {
        let part = rest.strip_prefix('[').and_then(|r| r.split_once(']'));
        let (key, after) = part.ok_or_else(|| format!("cannot read '{path}'"))?;
        let found = match value {
            Value::Array(items) => key.parse::<usize>().ok().and_then(|i| items.get(i)),
            other => other.get(key),
        };
        value = found.ok_or_else(|| format!("'{key}'"))?;
        rest = after;
    }
    Ok(value)
}

fn format_value(value: &Value, spec: &str) -> Result<String, String> {
    if spec.is_empty() {
        return Ok(to_text(value));
    }
    let unsupported = || format!("unsupported format '{spec}' for {value}");
    let parts = SPEC.captures(spec).ok_or_else(unsupported)?;
    let size = |i: usize| match parts.get(i).map(|m| m.as_str().parse::<usize>()) {
        None => Ok(None),
        Some(Ok(n)) if n <= MAX_WIDTH => Ok(Some(n)),
        Some(_) => Err(format!("format sizes go up to {MAX_WIDTH}")),
    };
    let (width, precision) = (size(4)?.unwrap_or(0), size(6)?);
    let kind = parts.get(7).map_or("", |m| m.as_str());
    let mut text = match (value, kind) {
        (Value::String(s), "" | "s") => s.chars().take(precision.unwrap_or(usize::MAX)).collect(),
        (Value::Number(n), "f") => format!("{:.*}", precision.unwrap_or(6), n.as_f64().ok_or_else(unsupported)?),
        (Value::Number(n), "%") => {
            format!("{:.*}%", precision.unwrap_or(6), n.as_f64().ok_or_else(unsupported)? * 100.0)
        }
        (Value::Number(n), "d") if n.is_i64() || n.is_u64() => n.to_string(),
        (Value::Number(_), "") if precision.is_none() => to_text(value),
        _ => return Err(unsupported()),
    };
    if parts.get(5).is_some() {
        if !value.is_number() {
            return Err(unsupported());
        }
        text = group_thousands(&text);
    }

    let missing = width.saturating_sub(text.chars().count());
    let default = if value.is_number() { ">" } else { "<" };
    let align = parts.get(2).map_or(default, |m| m.as_str());
    let fill = parts.get(1).map_or(if parts.get(3).is_some() { "0" } else { " " }, |m| m.as_str());
    if parts.get(3).is_some() && parts.get(2).is_none() && value.is_number() {
        // Zeros go between the sign and the digits.
        let (sign, digits) = text.split_at(usize::from(text.starts_with('-')));
        return Ok(format!("{sign}{}{digits}", "0".repeat(missing)));
    }
    let before = match align {
        "<" => 0,
        ">" => missing,
        _ => missing / 2,
    };
    Ok(format!("{}{text}{}", fill.repeat(before), fill.repeat(missing - before)))
}

/// `-1234567.5` as `-1,234,567.5`.
fn group_thousands(number: &str) -> String {
    let start = usize::from(number.starts_with('-'));
    let end = number[start..].find(|c: char| !c.is_ascii_digit()).map_or(number.len(), |i| start + i);
    let mut out = number[..start].to_string();
    for (i, digit) in number[start..end].chars().enumerate() {
        if i > 0 && (end - start - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out + &number[end..]
}

#[cfg(test)]
mod tests {
    use super::format;
    use serde_json::json;

    #[test]
    fn formats_like_python() {
        let values = json!({"name": "Ada", "n": 1234567.891, "i": -42, "user": {"id": 7}, "l": ["x"], "none": null});
        let values = values.as_object().unwrap();
        let cases = [
            ("{name} {i} {none} {user[id]} {l[0]} {{x}}", "Ada -42 None 7 x {x}"),
            ("{n:.2f}|{n:,.1f}|{i:06d}|{i:,d}", "1234567.89|1,234,567.9|-00042|-42"),
            ("{name:>6}|{name:*^7}|{name:<5}|{i:5}|{name:.2}", "   Ada|**Ada**|Ada  |  -42|Ad"),
            ("{user}", "{'id': 7}"),
        ];
        for (template, expected) in cases {
            assert_eq!(format(template, values).as_deref(), Ok(expected));
        }
        let error = |template| format(template, values).unwrap_err();
        assert_eq!(error("{missing}"), "'missing'");
        assert_eq!(error("a } b"), "Single '}' encountered in format string");
        assert_eq!(error("a {name"), "expected '}' before end of string");
        assert!(error("{name.__class__}").contains("is not supported"));
        assert!(error("{name:>1000000000}").contains("go up to 1000"));
    }
}
