use super::operators::{arithmetic, compare, in_range};
use super::value::{
    Num,
    Val::{self, Bool, Dict, Float, Int, List, Str},
};
use super::{Evaluated, TOO_LARGE};

/// What `round` needs at most to show every digit of a float.
const MAX_DIGITS: i128 = 330;

pub(super) fn call(name: &str, args: Vec<Val>) -> Evaluated {
    if let Some(function) = float_function(name) {
        let [arg] = args.as_slice() else { return Err(format!("{name}() takes one argument")) };
        let x = arg.float(name)?;
        return in_range(function(x), x.is_finite());
    }
    match (name, args.as_slice()) {
        ("len", [Str(s)]) => Ok(Int(s.chars().count() as i128)),
        ("len", [List(items)]) => Ok(Int(items.len() as i128)),
        ("len", [Dict(entries)]) => Ok(Int(entries.len() as i128)),
        ("len", [other]) => Err(format!("object of type '{}' has no len()", other.type_name())),
        ("str", []) => Ok(Str(String::new())),
        ("str", [value]) => Ok(Str(value.text())),
        ("bool", [value]) => Ok(Bool(value.truthy())),
        ("int", [value]) => to_int(value),
        ("float", [Str(s)]) => {
            let number = s.trim().parse().map(Float);
            number.map_err(|_| format!("could not convert string to float: '{s}'"))
        }
        ("float", [value]) => Ok(Float(value.float(name)?)),
        ("abs", [value]) => match value.number() {
            Some(Num::Int(n)) => n.checked_abs().map(Int).ok_or_else(|| TOO_LARGE.into()),
            Some(Num::Float(f)) => Ok(Float(f.abs())),
            None => Err(format!("bad operand type for abs(): '{}'", value.type_name())),
        },
        ("min" | "max", [List(items)]) => extreme(name, items),
        ("min" | "max", [_, _, ..]) => extreme(name, &args),
        ("sum", [List(items)] | [List(items), _]) => {
            let start = args.get(1).cloned().unwrap_or(Int(0));
            if matches!(start, Str(_)) {
                return Err("sum() can't sum strings".into());
            }
            items.iter().cloned().try_fold(start, |total, item| arithmetic("+", total, item))
        }
        ("any", [List(items)]) => Ok(Bool(items.iter().any(Val::truthy))),
        ("all", [List(items)]) => Ok(Bool(items.iter().all(Val::truthy))),
        ("round", [value] | [value, Val::None]) => match value.number() {
            Some(Num::Float(f)) => whole(f.round_ties_even()),
            Some(Num::Int(n)) => Ok(Int(n)),
            None => Err(format!("round() needs a number, not '{}'", value.type_name())),
        },
        ("round", [value, digits]) => round(value, digits.int(name)?),
        ("pow", [base, exponent]) => arithmetic("**", base.clone(), exponent.clone()),
        ("pow", [base, exponent, modulus]) => power_modulo(base.int(name)?, exponent.int(name)?, modulus.int(name)?),
        ("log", [x]) => logarithm(x.float(name)?),
        ("log", [x, base]) => arithmetic("/", logarithm(x.float(name)?)?, logarithm(base.float(name)?)?),
        ("ceil", [value]) if !matches!(value, Int(_)) => whole(value.float(name)?.ceil()),
        ("floor", [value]) if !matches!(value, Int(_)) => whole(value.float(name)?.floor()),
        ("ceil" | "floor", [value]) => Ok(value.clone()),
        ("factorial", [value]) => match value.int(name)? {
            ..0 => Err("factorial() not defined for negative values".into()),
            // 34! is past 128 bits, so this never goes far.
            n => (1..=n).try_fold(1i128, |product, k| product.checked_mul(k)).map(Int).ok_or(TOO_LARGE.into()),
        },
        ("gcd", _) => {
            let mut result = 0u128;
            for arg in &args {
                let mut other = arg.int(name)?.unsigned_abs();
                while other != 0 {
                    (result, other) = (other, result % other);
                }
            }
            i128::try_from(result).map(Int).map_err(|_| TOO_LARGE.into())
        }
        (
            "len" | "str" | "bool" | "int" | "float" | "abs" | "min" | "max" | "sum" | "any" | "all" | "round" | "pow"
            | "log" | "ceil" | "floor" | "factorial",
            _,
        ) => Err(format!("{name}() got arguments it does not support")),
        _ => Err(format!("function '{name}' is not supported")),
    }
}

/// The functions that take one float and give one back.
fn float_function(name: &str) -> Option<fn(f64) -> f64> {
    Some(match name {
        "sqrt" => f64::sqrt,
        "sin" => f64::sin,
        "cos" => f64::cos,
        "tan" => f64::tan,
        "asin" => f64::asin,
        "acos" => f64::acos,
        "atan" => f64::atan,
        "log10" => f64::log10,
        "log2" => f64::log2,
        "exp" => f64::exp,
        _ => return None,
    })
}

fn logarithm(x: f64) -> Evaluated {
    if x <= 0.0 { Err("math domain error".into()) } else { Ok(Float(x.ln())) }
}

/// A float without a fraction as an int.
fn whole(f: f64) -> Evaluated {
    // Just under 2^127, the first float an i128 cannot hold.
    if f.abs() < 1.7e38 { Ok(Int(f as i128)) } else { Err("cannot convert the float to an integer".into()) }
}

fn to_int(value: &Val) -> Evaluated {
    if let Str(s) = value {
        let digits = s.trim().replace('_', "");
        return digits.parse().map(Int).map_err(|_| format!("invalid literal for int() with base 10: '{s}'"));
    }
    match value.number() {
        Some(Num::Int(n)) => Ok(Int(n)),
        Some(Num::Float(f)) => whole(f.trunc()),
        None => Err(format!("int() needs a string or a number, not '{}'", value.type_name())),
    }
}

fn extreme(name: &str, items: &[Val]) -> Evaluated {
    let (first, rest) = items.split_first().ok_or_else(|| format!("{name}() needs at least one value"))?;
    let mut best = first;
    for item in rest {
        if compare(if name == "min" { "<" } else { ">" }, item, best)? {
            best = item;
        }
    }
    Ok(best.clone())
}

fn round(value: &Val, digits: i128) -> Evaluated {
    let number = value.number().ok_or_else(|| format!("round() needs a number, not '{}'", value.type_name()))?;
    match number {
        Num::Int(n) if digits >= 0 => Ok(Int(n)),
        Num::Float(f) if digits > MAX_DIGITS || !f.is_finite() => Ok(Float(f)),
        // Formatting rounds the exact decimal value, as Python does; scaling by a power of ten would round 2.675 up.
        Num::Float(f) if digits >= 0 => {
            format!("{f:.0$}", digits as usize).parse().map(Float).map_err(|_| "cannot round the number".into())
        }
        // Tens, hundreds, ...: a unit past 10^38 is larger than twice any i128.
        Num::Int(n) => {
            let unit = u32::try_from(-digits).ok().and_then(|n| 10i128.checked_pow(n));
            let Some(unit) = unit else { return Ok(Int(0)) };
            let (down, rest) = (n.div_euclid(unit), n.rem_euclid(unit));
            let up = rest > unit / 2 || (rest == unit / 2 && down % 2 != 0);
            (down + up as i128).checked_mul(unit).map(Int).ok_or_else(|| TOO_LARGE.into())
        }
        Num::Float(f) => {
            let unit = 10f64.powf(-digits as f64);
            Ok(Float(if unit.is_finite() { (f / unit).round_ties_even() * unit } else { 0.0 }))
        }
    }
}

fn power_modulo(base: i128, mut exponent: i128, modulus: i128) -> Evaluated {
    if modulus == 0 {
        return Err("pow() 3rd argument cannot be 0".into());
    }
    if exponent < 0 {
        return Err("pow() with a modulus needs a positive exponent".into());
    }
    let step = |a: i128, b: i128| a.checked_mul(b).and_then(|n| n.checked_rem_euclid(modulus)).ok_or(TOO_LARGE);
    let mut factor = step(base, 1)?;
    let mut result = step(1, 1)?;
    while exponent > 0 {
        if exponent & 1 == 1 {
            result = step(result, factor)?;
        }
        exponent >>= 1;
        if exponent > 0 {
            factor = step(factor, factor)?;
        }
    }
    arithmetic("%", Int(result), Int(modulus))
}
