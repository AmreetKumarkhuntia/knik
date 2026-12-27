use serde_json::Value;

/// A value in an expression: a JSON value whose integers may be larger.
#[derive(Clone, Debug)]
pub(super) enum Val {
    None,
    Bool(bool),
    Int(i128),
    Float(f64),
    Str(String),
    List(Vec<Val>),
    Dict(Vec<(String, Val)>),
}

use Val::{Bool, Dict, Float, Int, List, Str};

impl From<&Value> for Val {
    fn from(value: &Value) -> Val {
        match value {
            Value::Null => Val::None,
            Value::Bool(b) => Bool(*b),
            Value::Number(n) => match (n.as_i64(), n.as_u64()) {
                (Some(i), _) => Int(i.into()),
                (_, Some(u)) => Int(u.into()),
                _ => Float(n.as_f64().unwrap_or(f64::NAN)),
            },
            Value::String(s) => Str(s.clone()),
            Value::Array(items) => List(items.iter().map(Val::from).collect()),
            Value::Object(map) => Dict(map.iter().map(|(k, v)| (k.clone(), Val::from(v))).collect()),
        }
    }
}

impl Val {
    pub(super) fn into_json(self) -> Result<Value, String> {
        Ok(match self {
            Val::None => Value::Null,
            Bool(b) => b.into(),
            Int(n) => match (i64::try_from(n), u64::try_from(n)) {
                (Ok(i), _) => i.into(),
                (_, Ok(u)) => u.into(),
                _ => n.to_string().into(),
            },
            Float(f) if f.is_finite() => f.into(),
            Float(_) => return Err("the result is not a finite number".into()),
            Str(s) => s.into(),
            List(items) => items.into_iter().map(Val::into_json).collect::<Result<Vec<_>, _>>()?.into(),
            Dict(entries) => {
                let entries = entries.into_iter().map(|(k, v)| Ok((k, v.into_json()?)));
                Value::Object(entries.collect::<Result<_, String>>()?)
            }
        })
    }

    pub(super) fn type_name(&self) -> &'static str {
        match self {
            Val::None => "NoneType",
            Bool(_) => "bool",
            Int(_) => "int",
            Float(_) => "float",
            Str(_) => "str",
            List(_) => "list",
            Dict(_) => "dict",
        }
    }

    pub(super) fn truthy(&self) -> bool {
        match self {
            Val::None => false,
            Bool(b) => *b,
            Int(n) => *n != 0,
            Float(f) => *f != 0.0,
            Str(s) => !s.is_empty(),
            List(items) => !items.is_empty(),
            Dict(entries) => !entries.is_empty(),
        }
    }

    /// Bytes of text plus one per item, all levels counted.
    pub(super) fn size(&self) -> usize {
        match self {
            Str(s) => 1 + s.len(),
            List(items) => 1 + items.iter().map(Val::size).sum::<usize>(),
            Dict(entries) => 1 + entries.iter().map(|(k, v)| k.len() + v.size()).sum::<usize>(),
            _ => 1,
        }
    }

    pub(super) fn text(&self) -> String {
        if let Str(s) = self {
            return s.clone();
        }
        let mut out = String::new();
        self.write_repr(&mut out);
        out
    }

    fn write_repr(&self, out: &mut String) {
        match self {
            Val::None => out.push_str("None"),
            Bool(b) => out.push_str(if *b { "True" } else { "False" }),
            Int(n) => out.push_str(&n.to_string()),
            Float(f) => {
                // Rust and Python switch to an exponent at the same sizes but write it differently: 1e16, 1e+16.
                let text = format!("{f:?}").to_lowercase();
                match text.split_once('e') {
                    Some((digits, exponent)) => {
                        let exponent: i32 = exponent.parse().unwrap_or_default();
                        out.push_str(&format!("{digits}e{exponent:+03}"));
                    }
                    None => out.push_str(&text),
                }
            }
            Str(s) => write_quoted(s, out),
            List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    out.push_str(if i > 0 { ", " } else { "" });
                    item.write_repr(out);
                }
                out.push(']');
            }
            Dict(entries) => {
                out.push('{');
                for (i, (key, value)) in entries.iter().enumerate() {
                    out.push_str(if i > 0 { ", " } else { "" });
                    write_quoted(key, out);
                    out.push_str(": ");
                    value.write_repr(out);
                }
                out.push('}');
            }
        }
    }

    /// The number an int, float or bool stands for in arithmetic: bools count as 0 and 1.
    pub(super) fn number(&self) -> Option<Num> {
        match self {
            Bool(b) => Some(Num::Int((*b).into())),
            Int(n) => Some(Num::Int(*n)),
            Float(f) => Some(Num::Float(*f)),
            _ => None,
        }
    }

    pub(super) fn float(&self, function: &str) -> Result<f64, String> {
        let number = self.number().ok_or_else(|| format!("{function}() needs a number, not '{}'", self.type_name()))?;
        Ok(number.float())
    }

    pub(super) fn int(&self, function: &str) -> Result<i128, String> {
        match self.number() {
            Some(Num::Int(n)) => Ok(n),
            _ => Err(format!("{function}() needs an integer, not '{}'", self.type_name())),
        }
    }
}

fn write_quoted(text: &str, out: &mut String) {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    out.push(quote);
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            c if c == quote => out.extend(['\\', c]),
            c if c.is_control() || (c.is_whitespace() && c != ' ') => {
                let code = c as u32;
                out.push_str(&if code < 0x100 { format!("\\x{code:02x}") } else { format!("\\u{code:04x}") });
            }
            c => out.push(c),
        }
    }
    out.push(quote);
}

#[derive(Clone, Copy)]
pub(super) enum Num {
    Int(i128),
    Float(f64),
}

impl Num {
    pub(super) fn float(self) -> f64 {
        match self {
            Num::Int(n) => n as f64,
            Num::Float(f) => f,
        }
    }
}
