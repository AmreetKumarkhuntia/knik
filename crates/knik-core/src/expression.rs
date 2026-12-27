//! A small, safe evaluator for the Python-style expressions in workflow conditions and the `calculate` tool.
//!
//! It knows numbers, strings, booleans, None, lists and dicts, the operators on them, a fixed set of functions and a
//! few methods. It evaluates while it parses, so nesting is the only recursion; as nothing in an expression has a side
//! effect, an operand that `and`, `or` or a comparison chain would skip is evaluated and its error dropped.

mod functions;
mod operators;
mod tokens;
mod value;

use std::collections::HashMap;

use serde_json::{Map, Value};

use functions::call;
use operators::{arithmetic, compare, item, signed};
use tokens::{Token, tokenize};
use value::Val::{self, Bool, Dict, Float, List, Str};

/// How deep parentheses, brackets, calls and signs may nest.
const MAX_DEPTH: usize = 100;
/// How many bytes and items the operations of one expression may go through.
const MAX_WORK: usize = 50_000_000;

const TOO_LARGE: &str = "the integer is too large";

/// The value of `expression`, with `variables` as its names. An error message when it is not valid.
///
/// An integer JSON numbers cannot hold (beyond 64 bits) comes back as a string of its digits.
pub fn evaluate(expression: &str, variables: &Map<String, Value>) -> Result<Value, String> {
    let mut parser = Parser { tokens: tokenize(expression)?, at: 0, variables, depth: 0, work: 0 };
    let result = parser.expression(OR)?;
    match parser.peek() {
        None => result?.into_json(),
        Some(token) => Err(format!("unexpected {}", token.describe())),
    }
}

/// Whether Python would count the value as true.
pub fn is_truthy(value: &Value) -> bool {
    Val::from(value).truthy()
}

/// The value as Python's `str()` writes it: `True`, `None`, `1.0`, `['a']`.
pub fn to_text(value: &Value) -> String {
    Val::from(value).text()
}

/// What evaluating gives. `Parsed` adds the syntax errors, which count even in an operand that is skipped.
type Evaluated = Result<Val, String>;
type Parsed<T = Val> = Result<Result<T, String>, String>;

// How tightly each operator binds.
const OR: u8 = 1;
const AND: u8 = 2;
const NOT: u8 = 3;
const COMPARISON: u8 = 4;
const SUM: u8 = 5;
const PRODUCT: u8 = 6;
const SIGN: u8 = 7;
const POWER: u8 = 8;

struct Parser<'a> {
    tokens: Vec<Token>,
    at: usize,
    variables: &'a Map<String, Value>,
    depth: usize,
    work: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    /// Step over the operator or keyword if it comes next.
    fn take(&mut self, wanted: &str) -> bool {
        let found = match self.peek() {
            Some(Token::Op(op)) => *op == wanted,
            Some(Token::Name(name)) => name == wanted,
            _ => false,
        };
        self.at += found as usize;
        found
    }

    fn expect(&mut self, wanted: &str) -> Result<(), String> {
        if self.take(wanted) {
            return Ok(());
        }
        let found = self.peek().map_or("the end".to_string(), Token::describe);
        Err(format!("expected '{wanted}' but found {found}"))
    }

    fn spend(&mut self, work: usize) -> Result<(), String> {
        self.work = self.work.saturating_add(work);
        if self.work > MAX_WORK { Err("the expression is too expensive to evaluate".into()) } else { Ok(()) }
    }

    /// Everything up to an operator that binds looser than `min`.
    fn expression(&mut self, min: u8) -> Parsed {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("the expression is nested too deeply".into());
        }
        let mut left = self.operand()?;
        while let Some((op, binding)) = self.next_operator().filter(|(_, binding)| *binding >= min) {
            if binding == COMPARISON {
                left = self.comparisons(left)?;
                continue;
            }
            self.at += 1;
            // A power groups to the right (2**3**2 is 2**9) and takes a signed exponent; the rest group to the left.
            let right = self.expression(if binding == POWER { SIGN } else { binding + 1 })?;
            left = match op {
                "and" => left.and_then(|value| if value.truthy() { right } else { Ok(value) }),
                "or" => left.and_then(|value| if value.truthy() { Ok(value) } else { right }),
                _ => left.and_then(|left| arithmetic(op, left, right?)),
            };
        }
        self.depth -= 1;
        Ok(left)
    }

    fn next_operator(&self) -> Option<(&'static str, u8)> {
        Some(match self.peek()? {
            Token::Op(op) => match *op {
                "+" | "-" => (op, SUM),
                "*" | "/" | "//" | "%" => (op, PRODUCT),
                "**" => (op, POWER),
                "==" | "!=" | "<" | "<=" | ">" | ">=" => (op, COMPARISON),
                _ => return None,
            },
            Token::Name(name) => match name.as_str() {
                "or" => ("or", OR),
                "and" => ("and", AND),
                "in" | "is" | "not" => ("in", COMPARISON),
                _ => return None,
            },
            Token::Literal(_) => return None,
        })
    }

    /// `a < b <= c`: true when each neighbouring pair is.
    fn comparisons(&mut self, first: Evaluated) -> Parsed {
        let mut left = first;
        let mut result = Ok(Bool(true));
        while let Some((mut op, COMPARISON)) = self.next_operator() {
            if self.take("not") {
                self.expect("in")?;
                op = "not in";
            } else if self.take("is") {
                op = if self.take("not") { "is not" } else { "is" };
            } else {
                self.at += 1;
            }
            let right = self.expression(SUM)?;
            if matches!(result, Ok(Bool(true))) {
                result = match (&left, &right) {
                    (Ok(l), Ok(r)) => self.spend(l.size() + r.size()).and_then(|()| compare(op, l, r)).map(Bool),
                    (Err(e), _) | (_, Err(e)) => Err(e.clone()),
                };
            }
            left = right;
        }
        Ok(result)
    }

    /// A signed or negated operand, or a value with the indexes and method calls after it.
    fn operand(&mut self) -> Parsed {
        if self.take("not") {
            return Ok(self.expression(NOT)?.map(|value| Bool(!value.truthy())));
        }
        for sign in ["-", "+"] {
            if self.take(sign) {
                return Ok(self.expression(SIGN)?.and_then(|value| signed(sign, value)));
            }
        }
        let mut value = self.atom()?;
        loop {
            if self.take("[") {
                let index = self.expression(OR)?;
                self.expect("]")?;
                value = value.and_then(|value| item(value, index?));
            } else if self.take(".") {
                let name = self.name()?;
                if !self.take("(") {
                    return Err(format!("attribute '{name}' is not supported; use [\"{name}\"] for a dict key"));
                }
                let args = self.items(")")?;
                value = value.and_then(|value| self.method(value, &name, args?));
            } else {
                return Ok(value);
            }
        }
    }

    fn name(&mut self) -> Result<String, String> {
        match self.peek() {
            Some(Token::Name(name)) => {
                let name = name.clone();
                self.at += 1;
                Ok(name)
            }
            _ => Err("expected a name after '.'".into()),
        }
    }

    fn atom(&mut self) -> Parsed {
        let token = self.peek().cloned().ok_or("the expression ends too early")?;
        self.at += 1;
        match token {
            Token::Literal(value) => Ok(Ok(value)),
            Token::Name(name)
                if matches!(name.as_str(), "and" | "or" | "in" | "is" | "if" | "else" | "for" | "lambda") =>
            {
                Err(format!("unexpected '{name}'"))
            }
            Token::Name(name) if self.take("(") => {
                let args = self.items(")")?;
                Ok(args.and_then(|args| {
                    self.spend(args.iter().map(Val::size).sum())?;
                    call(&name, args)
                }))
            }
            Token::Name(name) => Ok(self.named(&name)),
            Token::Op("(") => {
                // Parentheses around several values, or none, make a tuple; it behaves as a list here.
                if self.take(")") {
                    return Ok(Ok(List(Vec::new())));
                }
                let first = self.expression(OR)?;
                if self.take(")") {
                    return Ok(first);
                }
                self.expect(",")?;
                let rest = self.items(")")?;
                Ok(first.and_then(|first| {
                    let mut items = vec![first];
                    items.extend(rest?);
                    Ok(List(items))
                }))
            }
            Token::Op("[") => Ok(self.items("]")?.map(List)),
            Token::Op("{") => self.dict(),
            other => Err(format!("unexpected {}", other.describe())),
        }
    }

    fn named(&mut self, name: &str) -> Evaluated {
        if let Some(value) = self.variables.get(name) {
            let value = Val::from(value);
            self.spend(value.size())?;
            return Ok(value);
        }
        Ok(match name {
            "True" | "true" => Bool(true),
            "False" | "false" => Bool(false),
            "None" | "null" => Val::None,
            "pi" => Float(std::f64::consts::PI),
            "e" => Float(std::f64::consts::E),
            "tau" => Float(std::f64::consts::TAU),
            _ => return Err(format!("name '{name}' is not defined")),
        })
    }

    /// Values separated by commas, up to and including `close`.
    fn items(&mut self, close: &str) -> Parsed<Vec<Val>> {
        let mut items = Ok(Vec::new());
        while !self.take(close) {
            let item = self.expression(OR)?;
            items = items.and_then(|mut items: Vec<Val>| {
                items.push(item?);
                Ok(items)
            });
            if !self.take(",") {
                self.expect(close)?;
                break;
            }
        }
        Ok(items)
    }

    fn dict(&mut self) -> Parsed {
        let mut entries: Result<Vec<(String, Val)>, String> = Ok(Vec::new());
        let mut positions = HashMap::new();
        while !self.take("}") {
            let key = self.expression(OR)?;
            self.expect(":")?;
            let value = self.expression(OR)?;
            entries = entries.and_then(|mut entries| {
                let Str(key) = key? else { return Err("dict keys must be strings".into()) };
                let position = *positions.entry(key.clone()).or_insert(entries.len());
                match entries.get_mut(position) {
                    Some(entry) => entry.1 = value?,
                    None => entries.push((key, value?)),
                }
                Ok(entries)
            });
            if !self.take(",") {
                self.expect("}")?;
                break;
            }
        }
        Ok(entries.map(Dict))
    }

    fn method(&mut self, value: Val, name: &str, args: Vec<Val>) -> Evaluated {
        self.spend(value.size() + args.iter().map(Val::size).sum::<usize>())?;
        Ok(match (value, name, args.as_slice()) {
            (Dict(entries), "get", [Str(key)] | [Str(key), _]) => match entries.into_iter().find(|(k, _)| k == key) {
                Some((_, found)) => found,
                None => args.get(1).cloned().unwrap_or(Val::None),
            },
            (Str(s), "lower", []) => Str(s.to_lowercase()),
            (Str(s), "upper", []) => Str(s.to_uppercase()),
            (Str(s), "strip", [] | [Val::None]) => Str(s.trim().into()),
            (Str(s), "strip", [Str(chars)]) => Str(s.trim_matches(|c| chars.contains(c)).into()),
            (Str(s), "startswith" | "endswith", [Str(_)] | [List(_)]) => {
                let parts = if let [List(parts)] = args.as_slice() { parts } else { &args };
                Bool(parts.iter().any(|part| match part {
                    Str(part) if name == "startswith" => s.starts_with(part.as_str()),
                    Str(part) => s.ends_with(part.as_str()),
                    _ => false,
                }))
            }
            (Str(s), "split", [] | [Val::None]) => List(s.split_whitespace().map(|part| Str(part.into())).collect()),
            (Str(_), "split", [Str(separator)]) if separator.is_empty() => return Err("empty separator".into()),
            (Str(s), "split", [Str(separator)]) => List(s.split(separator.as_str()).map(|p| Str(p.into())).collect()),
            (Str(s), "replace", [Str(old), Str(new)]) => {
                self.spend(s.matches(old.as_str()).count().saturating_mul(new.len()))?;
                Str(s.replace(old.as_str(), new))
            }
            (value, ..) => {
                let known = match value {
                    Dict(_) => name == "get",
                    Str(_) => ["lower", "upper", "strip", "startswith", "endswith", "split", "replace"].contains(&name),
                    _ => false,
                };
                let problem = if known { "got arguments it does not support" } else { "is not supported" };
                return Err(format!("{}.{name}() {problem}", value.type_name()));
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{evaluate, is_truthy, to_text};
    use serde_json::{Map, Value, json};

    fn variables() -> Map<String, Value> {
        let inputs =
            json!({"input": {"n": 3, "name": "Ada"}, "fetch": {"items": ["a", "b"], "ok": true, "none": null}});
        Map::from_iter([("inputs".to_string(), inputs)])
    }

    /// The results as Python's `str()` writes them, or "error: ..." .
    fn check(cases: &[(&str, &str)]) {
        for (expression, expected) in cases {
            let result = evaluate(expression, &variables()).map_or_else(|e| format!("error: {e}"), |v| to_text(&v));
            assert_eq!(result, *expected, "{expression}");
        }
    }

    #[test]
    fn numbers_follow_python() {
        check(&[
            ("2 + 3 * 4", "14"),
            ("(2 + 3) * 4", "20"),
            ("10 / 5", "2.0"),
            ("[7 // 2, -7 // 2, 7 // -2, -7 // -2, 7.5 // -2]", "[3, -4, -4, 3, -4.0]"),
            ("[7 % 3, -7 % 3, 7 % -3, -7 % -3, -7.5 % 2, -1 % 0.5]", "[1, 2, -2, -1, 0.5, 0.0]"),
            ("[2 ** 10, 2 ** -1, -2 ** 2, 2 ** 3 ** 2, 2.0 ** 3]", "[1024, 0.5, -4, 512, 8.0]"),
            (
                "[1e16, 1e15, 0.0001, 0.00001, 1_000, .5, 5.]",
                "[1e+16, 1000000000000000.0, 0.0001, 1e-05, 1000, 0.5, 5.0]",
            ),
            ("True + True", "2"),
            ("2 ** 100", "1267650600228229401496703205376"),
            ("factorial(30) / factorial(28)", "870.0"),
            (
                "[round(2.5), round(3.5), round(2.675, 2), round(10 / 3, 2), round(1250, -2), round(7, 2)]",
                "[2, 4, 2.67, 3.33, 1200, 7]",
            ),
        ]);
    }

    #[test]
    fn the_calculator_functions() {
        check(&[
            ("sqrt(16)", "4.0"),
            ("sin(pi/2)", "1.0"),
            ("log(e)", "1.0"),
            ("[log(8, 2), log10(1000), log2(8), exp(0)]", "[3.0, 3.0, 3.0, 1.0]"),
            ("[ceil(3.2), floor(3.8), floor(-3.2), ceil(4)]", "[4, 3, -4, 4]"),
            ("[gcd(12, 18), gcd(-4, 6, 8), gcd()]", "[6, 2, 0]"),
            ("pow(2, 3) + abs(-5)", "13"),
            ("[pow(3, 200, 1000007), pow(2, 10, -7)]", "[959082, -5]"),
            ("[max(1, 2.5, 2), min([3, 1]), sum([1, 2, 3.5]), sum([1], 10)]", "[2.5, 1, 6.5, 11]"),
            ("sqrt(-1)", "error: math domain error"),
            ("log(0)", "error: math domain error"),
            ("exp(1000)", "error: math range error"),
        ]);
    }

    #[test]
    fn conditions_with_strings_dicts_and_logic() {
        check(&[
            ("'success' == 'success'", "True"),
            ("len('WORKFLOWS') > 20", "False"),
            ("true and not false", "True"),
            ("1 < 2 <= 2 < 3", "True"),
            ("3 > 2 > 2", "False"),
            ("0 or 'x'", "x"),
            ("[] and 1", "[]"),
            ("'a' in 'cat' and 'b' not in ('a', 'c') and 'k' in {'k': 1}", "True"),
            ("inputs['fetch']['none'] is None and inputs['fetch']['ok'] is not None", "True"),
            ("inputs['fetch']['items'][-1]", "b"),
            ("inputs.get('missing', {}).get('x', 5) + inputs['input']['n']", "8"),
            ("'  Hi '.strip().lower().replace('h', 'j').startswith('j')", "True"),
            ("'a,b'.split(',') + 'c d'.split()", "['a', 'b', 'c', 'd']"),
            ("'xxaxx'.strip('x') + 'a'.upper()", "aA"),
            ("{'a': [1, 'it\\'s'], 'b': None}['a'][1]", "it's"),
            ("{'a': 1, 'b': 2} == {'b': 2.0, 'a': True}", "True"),
            ("int(' 42 ') + int(2.9) + float('1.5')", "45.5"),
            ("str(1.0) + str(None) + str(['a', True])", "1.0None['a', True]"),
            ("any([0, 1]) and all([1, 2]) and bool('x')", "True"),
            ("'''two\nlines''' == \"two\\nlines\"", "True"),
        ]);
    }

    #[test]
    fn a_skipped_operand_may_fail_but_must_parse() {
        check(&[
            ("False and missing", "False"),
            ("True or 1 / 0", "True"),
            ("1 > 2 > 1 / 0", "False"),
            ("True and missing", "error: name 'missing' is not defined"),
            ("False and (1 +", "error: the expression ends too early"),
        ]);
    }

    #[test]
    fn everything_else_is_refused() {
        check(&[
            ("", "error: the expression ends too early"),
            ("2 +* 3", "error: unexpected '*'"),
            ("1 2", "error: unexpected int value"),
            ("5px", "error: invalid number '5px'"),
            ("007", "error: invalid number '007': leading zeros are not allowed"),
            ("'open", "error: a string is missing its closing quote"),
            ("'a\nb'", "error: a string is missing its closing quote"),
            ("2 ^ 3", "error: '^' is not supported; use ** for a power"),
            ("a = 1", "error: unexpected character '='"),
            ("__import__('os')", "error: function '__import__' is not supported"),
            ("open('x')", "error: function 'open' is not supported"),
            ("().__class__", "error: attribute '__class__' is not supported; use [\"__class__\"] for a dict key"),
            ("'x'.format(1)", "error: str.format() is not supported"),
            ("[x for x in [1]]", "error: expected ']' but found 'for'"),
            ("lambda: 1", "error: unexpected 'lambda'"),
            ("1 / 0", "error: division by zero"),
            ("1 + 'a'", "error: unsupported operand type(s) for +: 'int' and 'str'"),
            ("1 < 'a'", "error: '<' not supported between instances of 'int' and 'str'"),
            ("[1][5]", "error: index out of range"),
            ("{'a': 1}['b']", "error: key 'b' not found"),
            ("{1: 2}", "error: dict keys must be strings"),
            ("1e400", "error: the result is not a finite number"),
            ("'a' * 1000000000", "error: unsupported operand type(s) for *: 'str' and 'int'"),
        ]);
    }

    #[test]
    fn nothing_hangs_or_overflows() {
        let error = |expression: &str| evaluate(expression, &Map::new()).unwrap_err();
        for expression in
            ["9 ** 9 ** 9", "2 ** 200", "factorial(100000000000)", "10 ** 38 * 10", "1e9999999999999999999"]
        {
            assert!(!error(expression).is_empty(), "{expression}");
        }
        for (open, close) in
            [("(", ")"), ("[", "]"), ("(1, ", ")"), ("-", ""), ("not ", ""), ("abs(", ")"), ("2 ** ", "")]
        {
            let expression = format!("{}1{}", open.repeat(100_000), close.repeat(100_000));
            assert_eq!(error(&expression), "the expression is nested too deeply", "{open}");
            assert!(
                evaluate(&format!("{}1{}", open.repeat(40), close.repeat(40)), &Map::new()).is_ok() || open == "2 ** "
            );
        }
        let doubled = format!("'a'{}", ".replace('a', 'aa')".repeat(60));
        assert_eq!(error(&doubled), "the expression is too expensive to evaluate");
        let long = format!("0{}", " + 1".repeat(100_000));
        assert_eq!(evaluate(&long, &Map::new()), Ok(json!(100_000)));
    }

    #[test]
    fn text_and_truth_of_json_values() {
        let value = json!({"a": [1, 2.0, null, true], "b": "it's", "c": "x\n\"'", "d": "é"});
        assert_eq!(to_text(&value), r#"{'a': [1, 2.0, None, True], 'b': "it's", 'c': 'x\n"\'', 'd': 'é'}"#);
        assert_eq!(to_text(&json!("plain")), "plain");
        assert!([json!(null), json!(0), json!(0.0), json!(""), json!([]), json!({})].iter().all(|v| !is_truthy(v)));
        assert!([json!(1), json!("0"), json!([0]), json!(-0.5)].iter().all(is_truthy));
    }
}
