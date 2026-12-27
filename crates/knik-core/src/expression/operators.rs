use std::collections::HashMap;

use super::value::{
    Num,
    Val::{self, Bool, Dict, Float, Int, List, Str},
};
use super::{Evaluated, TOO_LARGE};

pub(super) fn signed(sign: &str, value: Val) -> Evaluated {
    match value.number() {
        Some(Num::Int(n)) if sign == "-" => n.checked_neg().map(Int).ok_or_else(|| TOO_LARGE.into()),
        Some(Num::Float(f)) if sign == "-" => Ok(Float(-f)),
        Some(Num::Int(n)) => Ok(Int(n)),
        Some(Num::Float(f)) => Ok(Float(f)),
        None => Err(format!("bad operand type for unary {sign}: '{}'", value.type_name())),
    }
}

pub(super) fn arithmetic(op: &str, left: Val, right: Val) -> Evaluated {
    let (a, b) = match (left, right) {
        (Str(mut left), Str(right)) if op == "+" => {
            left.push_str(&right);
            return Ok(Str(left));
        }
        (List(mut left), List(right)) if op == "+" => {
            left.extend(right);
            return Ok(List(left));
        }
        (left, right) => match (left.number(), right.number()) {
            (Some(a), Some(b)) => (a, b),
            _ => {
                let (left, right) = (left.type_name(), right.type_name());
                return Err(format!("unsupported operand type(s) for {op}: '{left}' and '{right}'"));
            }
        },
    };
    if matches!(op, "/" | "//" | "%") && b.float() == 0.0 {
        return Err("division by zero".into());
    }
    match (a, b) {
        (_, _) if op == "**" => power(a, b),
        (Num::Int(a), Num::Int(b)) if op != "/" => match op {
            "+" => a.checked_add(b),
            "-" => a.checked_sub(b),
            "*" => a.checked_mul(b),
            "//" => a.checked_div_euclid(b).map(|q| if b < 0 && a.rem_euclid(b) != 0 { q - 1 } else { q }),
            _ => a.checked_rem_euclid(b).map(|r| if b < 0 && r != 0 { r + b } else { r }),
        }
        .map(Int)
        .ok_or_else(|| TOO_LARGE.into()),
        _ => {
            let (a, b) = (a.float(), b.float());
            // Rust's remainder has the sign of `a`, Python's that of `b`; a zero quotient keeps the sign it stands for.
            let remainder = match a % b {
                0.0 => 0f64.copysign(b),
                r if (r < 0.0) != (b < 0.0) => r + b,
                r => r,
            };
            let quotient = match ((a - remainder) / b).round() {
                0.0 => 0f64.copysign(a / b),
                q => q,
            };
            Ok(Float(match op {
                "+" => a + b,
                "-" => a - b,
                "*" => a * b,
                "/" => a / b,
                "//" => quotient,
                _ => remainder,
            }))
        }
    }
}

fn power(base: Num, exponent: Num) -> Evaluated {
    if let (Num::Int(base), Num::Int(exponent @ 0..)) = (base, exponent) {
        // An exponent past 32 bits overflows for every base but -1, 0 and 1, which nobody raises that high.
        return u32::try_from(exponent).ok().and_then(|n| base.checked_pow(n)).map(Int).ok_or_else(|| TOO_LARGE.into());
    }
    let (base, exponent) = (base.float(), exponent.float());
    if base == 0.0 && exponent < 0.0 {
        return Err("0.0 cannot be raised to a negative power".into());
    }
    in_range(base.powf(exponent), base.is_finite() && exponent.is_finite())
}

/// A function's float result; when its arguments were finite, a result that is not means they were outside its range.
pub(super) fn in_range(result: f64, finite_arguments: bool) -> Evaluated {
    match result {
        r if r.is_nan() && finite_arguments => Err("math domain error".into()),
        r if r.is_infinite() && finite_arguments => Err("math range error".into()),
        r => Ok(Float(r)),
    }
}

pub(super) fn compare(op: &str, left: &Val, right: &Val) -> Result<bool, String> {
    match op {
        "==" => return Ok(equal(left, right)),
        "!=" => return Ok(!equal(left, right)),
        "is" | "is not" => {
            let same = match (left, right) {
                (Val::None, Val::None) => true,
                (Bool(a), Bool(b)) => a == b,
                (_, Val::None | Bool(_)) => false,
                _ => return Err(format!("'{op}' only works with None, True and False; use == or !=")),
            };
            return Ok(same == (op == "is"));
        }
        "in" | "not in" => {
            let found = match (left, right) {
                (Str(part), Str(text)) => text.contains(part.as_str()),
                (_, Str(_)) => {
                    let kind = left.type_name();
                    return Err(format!("'in <string>' requires string as left operand, not {kind}"));
                }
                (_, List(items)) => items.iter().any(|item| equal(left, item)),
                (Str(key), Dict(entries)) => entries.iter().any(|(k, _)| k == key),
                (_, Dict(_)) => false,
                _ => return Err(format!("argument of type '{}' is not iterable", right.type_name())),
            };
            return Ok(found == (op == "in"));
        }
        _ => {}
    }
    let order = match (left, right) {
        (Str(a), Str(b)) => Some(a.cmp(b)),
        _ => match (left.number(), right.number()) {
            (Some(Num::Int(a)), Some(Num::Int(b))) => Some(a.cmp(&b)),
            (Some(a), Some(b)) => a.float().partial_cmp(&b.float()),
            _ => {
                let (left, right) = (left.type_name(), right.type_name());
                return Err(format!("'{op}' not supported between instances of '{left}' and '{right}'"));
            }
        },
    };
    Ok(order.is_some_and(|order| match op {
        "<" => order.is_lt(),
        "<=" => order.is_le(),
        ">" => order.is_gt(),
        _ => order.is_ge(),
    }))
}

fn equal(left: &Val, right: &Val) -> bool {
    match (left, right) {
        (Val::None, Val::None) => true,
        (Str(a), Str(b)) => a == b,
        (List(a), List(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equal(a, b)),
        (Dict(a), Dict(b)) => {
            let b: HashMap<_, _> = b.iter().map(|(k, v)| (k, v)).collect();
            a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|other| equal(v, other)))
        }
        _ => match (left.number(), right.number()) {
            (Some(Num::Int(a)), Some(Num::Int(b))) => a == b,
            (Some(a), Some(b)) => a.float() == b.float(),
            _ => false,
        },
    }
}

/// `value[index]`
pub(super) fn item(value: Val, index: Val) -> Evaluated {
    let position = |length: usize| {
        let index =
            index.int("an index").map_err(|_| format!("indexes must be integers, not {}", index.type_name()))?;
        let position = if index < 0 { index + length as i128 } else { index };
        usize::try_from(position).ok().filter(|p| *p < length).ok_or("index out of range".to_string())
    };
    match (value, &index) {
        (List(mut items), _) => Ok(items.swap_remove(position(items.len())?)),
        (Str(text), _) => {
            let position = position(text.chars().count())?;
            Ok(Str(text.chars().skip(position).take(1).collect()))
        }
        (Dict(entries), Str(key)) => {
            let found = entries.into_iter().find(|(k, _)| k == key);
            found.map(|(_, value)| value).ok_or_else(|| format!("key '{key}' not found"))
        }
        (Dict(_), _) => Err(format!("key {} not found", index.text())),
        (value, _) => Err(format!("'{}' object is not subscriptable", value.type_name())),
    }
}
