//! A small expression language used for `when` conditions, loop `until`
//! conditions and `{{ ... }}` template segments.
//!
//! Grammar (lowest to highest precedence):
//!
//! ```text
//! expr    := or
//! or      := and ( "||" and )*
//! and     := cmp ( "&&" cmp )*
//! cmp     := unary ( ("==" | "!=" | "<" | "<=" | ">" | ">=") unary )?
//! unary   := "!" unary | primary
//! primary := literal | call | path | "(" expr ")"
//! call    := ident "(" ( expr ( "," expr )* )? ")"
//! path    := ident ( "." ident | "[" (number | string) "]" )*
//! literal := number | string | true | false | null
//! ```
//!
//! Paths are resolved against a JSON scope, e.g. `nodes.test.outputs.exit_code`.
//! Missing paths evaluate to `null` rather than failing, so conditions over
//! skipped or not-yet-run nodes stay well defined.

use serde_json::Value;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Literal(Value),
    Path(Vec<PathSeg>),
    Not(Box<Expr>),
    Binary(Box<Expr>, BinOp, Box<Expr>),
    Call(String, Vec<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum PathSeg {
    Key(String),
    Index(usize),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("expression error at {pos}: {message} (in `{source_text}`)")]
pub struct ExprError {
    pub pos: usize,
    pub message: String,
    pub source_text: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Num(f64),
    Str(String),
    Dot,
    LBracket,
    RBracket,
    LParen,
    RParen,
    Comma,
    Not,
    And,
    Or,
    Op(BinOp),
}

fn tokenize(src: &str) -> Result<Vec<(usize, Tok)>, ExprError> {
    let err = |pos: usize, msg: &str| ExprError {
        pos,
        message: msg.to_string(),
        source_text: src.to_string(),
    };
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        let start = i;
        match c {
            c if c.is_whitespace() => {
                i += 1;
            }
            '.' => {
                out.push((start, Tok::Dot));
                i += 1;
            }
            '[' => {
                out.push((start, Tok::LBracket));
                i += 1;
            }
            ']' => {
                out.push((start, Tok::RBracket));
                i += 1;
            }
            '(' => {
                out.push((start, Tok::LParen));
                i += 1;
            }
            ')' => {
                out.push((start, Tok::RParen));
                i += 1;
            }
            ',' => {
                out.push((start, Tok::Comma));
                i += 1;
            }
            '!' => {
                if chars.get(i + 1) == Some(&'=') {
                    out.push((start, Tok::Op(BinOp::Ne)));
                    i += 2;
                } else {
                    out.push((start, Tok::Not));
                    i += 1;
                }
            }
            '=' => {
                if chars.get(i + 1) == Some(&'=') {
                    out.push((start, Tok::Op(BinOp::Eq)));
                    i += 2;
                } else {
                    return Err(err(start, "expected `==`"));
                }
            }
            '<' => {
                if chars.get(i + 1) == Some(&'=') {
                    out.push((start, Tok::Op(BinOp::Le)));
                    i += 2;
                } else {
                    out.push((start, Tok::Op(BinOp::Lt)));
                    i += 1;
                }
            }
            '>' => {
                if chars.get(i + 1) == Some(&'=') {
                    out.push((start, Tok::Op(BinOp::Ge)));
                    i += 2;
                } else {
                    out.push((start, Tok::Op(BinOp::Gt)));
                    i += 1;
                }
            }
            '&' => {
                if chars.get(i + 1) == Some(&'&') {
                    out.push((start, Tok::And));
                    i += 2;
                } else {
                    return Err(err(start, "expected `&&`"));
                }
            }
            '|' => {
                if chars.get(i + 1) == Some(&'|') {
                    out.push((start, Tok::Or));
                    i += 2;
                } else {
                    return Err(err(start, "expected `||`"));
                }
            }
            '\'' | '"' => {
                let quote = c;
                i += 1;
                let mut s = String::new();
                loop {
                    match chars.get(i) {
                        None => return Err(err(start, "unterminated string")),
                        Some('\\') => {
                            match chars.get(i + 1) {
                                Some('n') => s.push('\n'),
                                Some('t') => s.push('\t'),
                                Some(other) => s.push(*other),
                                None => return Err(err(i, "dangling escape")),
                            }
                            i += 2;
                        }
                        Some(ch) if *ch == quote => {
                            i += 1;
                            break;
                        }
                        Some(ch) => {
                            s.push(*ch);
                            i += 1;
                        }
                    }
                }
                out.push((start, Tok::Str(s)));
            }
            c if c.is_ascii_digit() || (c == '-' && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit())) => {
                i += 1;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                let n: f64 = text.parse().map_err(|_| err(start, "invalid number"))?;
                out.push((start, Tok::Num(n)));
            }
            c if c.is_alphabetic() || c == '_' => {
                i += 1;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '-') {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                out.push((start, Tok::Ident(text)));
            }
            _ => return Err(err(start, &format!("unexpected character `{c}`"))),
        }
    }
    Ok(out)
}

struct Parser<'a> {
    toks: Vec<(usize, Tok)>,
    pos: usize,
    src: &'a str,
}

impl<'a> Parser<'a> {
    fn err(&self, msg: &str) -> ExprError {
        let pos = self.toks.get(self.pos).map(|t| t.0).unwrap_or(self.src.len());
        ExprError {
            pos,
            message: msg.to_string(),
            source_text: self.src.to_string(),
        }
    }
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|t| &t.1)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).map(|t| t.1.clone());
        self.pos += 1;
        t
    }
    fn expect(&mut self, tok: Tok, what: &str) -> Result<(), ExprError> {
        if self.peek() == Some(&tok) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.err(&format!("expected {what}")))
        }
    }

    fn parse_or(&mut self) -> Result<Expr, ExprError> {
        let mut lhs = self.parse_and()?;
        while self.peek() == Some(&Tok::Or) {
            self.pos += 1;
            let rhs = self.parse_and()?;
            lhs = Expr::Binary(Box::new(lhs), BinOp::Or, Box::new(rhs));
        }
        Ok(lhs)
    }
    fn parse_and(&mut self) -> Result<Expr, ExprError> {
        let mut lhs = self.parse_cmp()?;
        while self.peek() == Some(&Tok::And) {
            self.pos += 1;
            let rhs = self.parse_cmp()?;
            lhs = Expr::Binary(Box::new(lhs), BinOp::And, Box::new(rhs));
        }
        Ok(lhs)
    }
    fn parse_cmp(&mut self) -> Result<Expr, ExprError> {
        let lhs = self.parse_unary()?;
        if let Some(Tok::Op(op)) = self.peek().cloned() {
            self.pos += 1;
            let rhs = self.parse_unary()?;
            return Ok(Expr::Binary(Box::new(lhs), op, Box::new(rhs)));
        }
        Ok(lhs)
    }
    fn parse_unary(&mut self) -> Result<Expr, ExprError> {
        if self.peek() == Some(&Tok::Not) {
            self.pos += 1;
            let inner = self.parse_unary()?;
            return Ok(Expr::Not(Box::new(inner)));
        }
        self.parse_primary()
    }
    fn parse_primary(&mut self) -> Result<Expr, ExprError> {
        match self.next() {
            Some(Tok::Num(n)) => Ok(Expr::Literal(num_value(n))),
            Some(Tok::Str(s)) => Ok(Expr::Literal(Value::String(s))),
            Some(Tok::LParen) => {
                let e = self.parse_or()?;
                self.expect(Tok::RParen, "`)`")?;
                Ok(e)
            }
            Some(Tok::Ident(id)) => match id.as_str() {
                "true" => Ok(Expr::Literal(Value::Bool(true))),
                "false" => Ok(Expr::Literal(Value::Bool(false))),
                "null" => Ok(Expr::Literal(Value::Null)),
                _ if self.peek() == Some(&Tok::LParen) => {
                    self.pos += 1;
                    let mut args = Vec::new();
                    if self.peek() != Some(&Tok::RParen) {
                        loop {
                            args.push(self.parse_or()?);
                            if self.peek() == Some(&Tok::Comma) {
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    self.expect(Tok::RParen, "`)`")?;
                    Ok(Expr::Call(id, args))
                }
                _ => {
                    let mut segs = vec![PathSeg::Key(id)];
                    loop {
                        match self.peek() {
                            Some(Tok::Dot) => {
                                self.pos += 1;
                                match self.next() {
                                    Some(Tok::Ident(k)) => segs.push(PathSeg::Key(k)),
                                    Some(Tok::Num(n)) if n >= 0.0 && n.fract() == 0.0 => {
                                        segs.push(PathSeg::Index(n as usize))
                                    }
                                    _ => return Err(self.err("expected a name after `.`")),
                                }
                            }
                            Some(Tok::LBracket) => {
                                self.pos += 1;
                                match self.next() {
                                    Some(Tok::Num(n)) if n >= 0.0 && n.fract() == 0.0 => {
                                        segs.push(PathSeg::Index(n as usize))
                                    }
                                    Some(Tok::Str(s)) => segs.push(PathSeg::Key(s)),
                                    _ => return Err(self.err("expected an index or a quoted key")),
                                }
                                self.expect(Tok::RBracket, "`]`")?;
                            }
                            _ => break,
                        }
                    }
                    Ok(Expr::Path(segs))
                }
            },
            _ => {
                self.pos = self.pos.saturating_sub(1);
                Err(self.err("expected a value"))
            }
        }
    }
}

fn num_value(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n).map(Value::Number).unwrap_or(Value::Null)
    }
}

impl Expr {
    pub fn parse(src: &str) -> Result<Expr, ExprError> {
        let toks = tokenize(src)?;
        if toks.is_empty() {
            return Err(ExprError {
                pos: 0,
                message: "empty expression".into(),
                source_text: src.into(),
            });
        }
        let mut p = Parser { toks, pos: 0, src };
        let e = p.parse_or()?;
        if p.pos < p.toks.len() {
            return Err(p.err("unexpected trailing input"));
        }
        Ok(e)
    }

    /// Evaluate against a JSON scope. Never fails: missing paths are `null`,
    /// unknown functions evaluate to `null`.
    pub fn eval(&self, scope: &Value) -> Value {
        match self {
            Expr::Literal(v) => v.clone(),
            Expr::Path(segs) => lookup(scope, segs).cloned().unwrap_or(Value::Null),
            Expr::Not(e) => Value::Bool(!truthy(&e.eval(scope))),
            Expr::Binary(l, op, r) => match op {
                BinOp::Or => {
                    let lv = l.eval(scope);
                    if truthy(&lv) {
                        lv
                    } else {
                        r.eval(scope)
                    }
                }
                BinOp::And => {
                    let lv = l.eval(scope);
                    if !truthy(&lv) {
                        lv
                    } else {
                        r.eval(scope)
                    }
                }
                BinOp::Eq => Value::Bool(loose_eq(&l.eval(scope), &r.eval(scope))),
                BinOp::Ne => Value::Bool(!loose_eq(&l.eval(scope), &r.eval(scope))),
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    let (lv, rv) = (l.eval(scope), r.eval(scope));
                    let ord = match (as_f64(&lv), as_f64(&rv)) {
                        (Some(a), Some(b)) => a.partial_cmp(&b),
                        _ => match (lv.as_str(), rv.as_str()) {
                            (Some(a), Some(b)) => Some(a.cmp(b)),
                            _ => None,
                        },
                    };
                    let Some(ord) = ord else { return Value::Bool(false) };
                    use std::cmp::Ordering::*;
                    Value::Bool(match op {
                        BinOp::Lt => ord == Less,
                        BinOp::Le => ord != Greater,
                        BinOp::Gt => ord == Greater,
                        BinOp::Ge => ord != Less,
                        _ => unreachable!(),
                    })
                }
            },
            Expr::Call(name, args) => {
                let vals: Vec<Value> = args.iter().map(|a| a.eval(scope)).collect();
                call(name, &vals)
            }
        }
    }

    /// Every path referenced by this expression.
    pub fn paths(&self) -> Vec<Vec<PathSeg>> {
        let mut out = Vec::new();
        self.collect_paths(&mut out);
        out
    }

    fn collect_paths(&self, out: &mut Vec<Vec<PathSeg>>) {
        match self {
            Expr::Literal(_) => {}
            Expr::Path(p) => out.push(p.clone()),
            Expr::Not(e) => e.collect_paths(out),
            Expr::Binary(l, _, r) => {
                l.collect_paths(out);
                r.collect_paths(out);
            }
            Expr::Call(_, args) => args.iter().for_each(|a| a.collect_paths(out)),
        }
    }
}

pub const FUNCTIONS: &[&str] = &["contains", "len", "empty", "trim", "lower", "upper", "json", "default", "tail"];

fn call(name: &str, args: &[Value]) -> Value {
    let a0 = args.first().cloned().unwrap_or(Value::Null);
    match name {
        "contains" => {
            let needle = args.get(1).cloned().unwrap_or(Value::Null);
            Value::Bool(match &a0 {
                Value::String(s) => s.contains(&to_display(&needle)),
                Value::Array(items) => items.iter().any(|i| loose_eq(i, &needle)),
                Value::Object(m) => needle.as_str().is_some_and(|k| m.contains_key(k)),
                _ => false,
            })
        }
        "len" => Value::from(match &a0 {
            Value::String(s) => s.chars().count(),
            Value::Array(a) => a.len(),
            Value::Object(m) => m.len(),
            _ => 0,
        }),
        "empty" => Value::Bool(!truthy(&a0)),
        "trim" => Value::String(to_display(&a0).trim().to_string()),
        "lower" => Value::String(to_display(&a0).to_lowercase()),
        "upper" => Value::String(to_display(&a0).to_uppercase()),
        "json" => Value::String(serde_json::to_string(&a0).unwrap_or_default()),
        "tail" => {
            // Last N lines of a text (default 40): keeps long logs out of prompts.
            let n = args.get(1).and_then(Value::as_u64).unwrap_or(40) as usize;
            let text = to_display(&a0);
            let lines: Vec<&str> = text.lines().collect();
            let start = lines.len().saturating_sub(n);
            Value::String(lines[start..].join("\n"))
        }
        "default" => {
            if a0.is_null() || a0 == Value::String(String::new()) {
                args.get(1).cloned().unwrap_or(Value::Null)
            } else {
                a0
            }
        }
        _ => Value::Null,
    }
}

pub fn lookup<'v>(scope: &'v Value, segs: &[PathSeg]) -> Option<&'v Value> {
    let mut cur = scope;
    for seg in segs {
        cur = match (seg, cur) {
            (PathSeg::Key(k), Value::Object(m)) => m.get(k)?,
            (PathSeg::Index(i), Value::Array(a)) => a.get(*i)?,
            (PathSeg::Key(k), Value::Array(a)) => a.get(k.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty() && s != "false" && s != "0",
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Equality that tolerates the string/number/bool mix that comes out of
/// command-line programs (`"0" == 0`, `"true" == true`).
pub fn loose_eq(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    match (a, b) {
        (Value::Number(_), Value::String(_)) | (Value::String(_), Value::Number(_)) => {
            matches!((as_f64(a), as_f64(b)), (Some(x), Some(y)) if x == y)
        }
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Bool(x), Value::String(s)) | (Value::String(s), Value::Bool(x)) => {
            s.trim().eq_ignore_ascii_case(if *x { "true" } else { "false" })
        }
        _ => false,
    }
}

/// How a value is rendered when interpolated into a larger string.
pub fn to_display(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

impl fmt::Display for PathSeg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathSeg::Key(k) => write!(f, "{k}"),
            PathSeg::Index(i) => write!(f, "[{i}]"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(src: &str, scope: &Value) -> Value {
        Expr::parse(src).unwrap().eval(scope)
    }

    #[test]
    fn comparisons_and_paths() {
        let s = json!({"nodes": {"test": {"outputs": {"exit_code": 0, "stdout": "ok"}}}, "loop": {"iteration": 3}});
        assert_eq!(ev("nodes.test.outputs.exit_code == 0", &s), json!(true));
        assert_eq!(ev("nodes.test.outputs.exit_code != 0 || loop.iteration >= 3", &s), json!(true));
        assert_eq!(ev("!nodes.missing.outputs.x", &s), json!(true));
        assert_eq!(ev("contains(nodes.test.outputs.stdout, 'o')", &s), json!(true));
        assert_eq!(ev("'0' == 0", &s), json!(true));
        assert_eq!(ev("(1 < 2) && \"b\" > 'a'", &s), json!(true));
        assert_eq!(ev("default(nodes.x.outputs.y, 'fallback')", &s), json!("fallback"));
        assert_eq!(ev(r"tail('a\nb\nc', 2)", &s), json!("b\nc"));
    }

    #[test]
    fn parse_errors() {
        assert!(Expr::parse("a ==").is_err());
        assert!(Expr::parse("a = b").is_err());
        assert!(Expr::parse("").is_err());
        assert!(Expr::parse("a b").is_err());
    }

    #[test]
    fn hyphenated_ids_and_indexes() {
        let s = json!({"nodes": {"run-tests": {"outputs": {"items": [10, 20]}}}});
        assert_eq!(ev("nodes.run-tests.outputs.items[1]", &s), json!(20));
        assert_eq!(ev("len(nodes.run-tests.outputs.items)", &s), json!(2));
    }
}
