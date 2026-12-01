//! Wire syntax: `<node>.<output>` plus an optional JSON path
//! (`.field`, `[0]`, `["key with spaces"]`), or `pipeline.<input>`.

use crate::expr::PathSeg;
use serde_json::Value;

/// The reserved pseudo-node that exposes pipeline inputs.
pub const PIPELINE: &str = "pipeline";

#[derive(Debug, Clone, PartialEq)]
pub struct WireRef {
    /// Source node id, or `pipeline`.
    pub node: String,
    /// Output (or pipeline input) name.
    pub output: String,
    pub path: Vec<PathSeg>,
}

impl WireRef {
    pub fn is_pipeline(&self) -> bool {
        self.node == PIPELINE
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

struct Cursor<'a> {
    src: &'a str,
    chars: Vec<char>,
    pos: usize,
}

impl Cursor<'_> {
    fn err<T>(&self, msg: &str) -> Result<T, String> {
        Err(format!("bad wire `{}`: {msg} (at position {})", self.src, self.pos))
    }
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn ident(&mut self, what: &str) -> Result<String, String> {
        let start = self.pos;
        match self.peek() {
            Some(c) if is_ident_start(c) => {}
            _ => return self.err(&format!("expected {what}")),
        }
        while self.peek().is_some_and(is_ident_char) {
            self.pos += 1;
        }
        Ok(self.chars[start..self.pos].iter().collect())
    }
}

/// Parse a JSON path such as `.a[0]["b c"]` (possibly empty).
pub fn parse_path(src: &str) -> Result<Vec<PathSeg>, String> {
    let mut c = Cursor { src, chars: src.chars().collect(), pos: 0 };
    let segs = path_tail(&mut c)?;
    if c.pos < c.chars.len() {
        return c.err("unexpected character");
    }
    Ok(segs)
}

fn path_tail(c: &mut Cursor) -> Result<Vec<PathSeg>, String> {
    let mut segs = Vec::new();
    while let Some(ch) = c.peek() {
        match ch {
            '.' => {
                c.pos += 1;
                let start = c.pos;
                while c.peek().is_some_and(is_ident_char) {
                    c.pos += 1;
                }
                if start == c.pos {
                    return c.err("expected a field name after `.`");
                }
                let key: String = c.chars[start..c.pos].iter().collect();
                segs.push(match key.parse::<usize>() {
                    Ok(i) => PathSeg::Index(i),
                    Err(_) => PathSeg::Key(key),
                });
            }
            '[' => {
                c.pos += 1;
                match c.peek() {
                    Some(q @ ('"' | '\'')) => {
                        c.pos += 1;
                        let mut key = String::new();
                        loop {
                            match c.peek() {
                                None => return c.err("unterminated string in `[...]`"),
                                Some('\\') => {
                                    c.pos += 1;
                                    match c.peek() {
                                        Some(e) => key.push(e),
                                        None => return c.err("unterminated string in `[...]`"),
                                    }
                                    c.pos += 1;
                                }
                                Some(e) if e == q => {
                                    c.pos += 1;
                                    break;
                                }
                                Some(e) => {
                                    key.push(e);
                                    c.pos += 1;
                                }
                            }
                        }
                        segs.push(PathSeg::Key(key));
                    }
                    Some(d) if d.is_ascii_digit() => {
                        let start = c.pos;
                        while c.peek().is_some_and(|d| d.is_ascii_digit()) {
                            c.pos += 1;
                        }
                        let n: String = c.chars[start..c.pos].iter().collect();
                        match n.parse::<usize>() {
                            Ok(i) => segs.push(PathSeg::Index(i)),
                            Err(_) => return c.err("index out of range"),
                        }
                    }
                    _ => return c.err("expected a number or a quoted key inside `[...]`"),
                }
                if c.peek() != Some(']') {
                    return c.err("expected `]`");
                }
                c.pos += 1;
            }
            _ => return c.err("unexpected character"),
        }
    }
    Ok(segs)
}

/// Parse `<node>.<output>[path]` or `pipeline.<input>[path]`.
pub fn parse_wire(src: &str) -> Result<WireRef, String> {
    let trimmed = src.trim();
    let mut c = Cursor { src: trimmed, chars: trimmed.chars().collect(), pos: 0 };
    let node = c.ident("a node id")?;
    if c.peek() != Some('.') {
        return c.err("expected `.<output>` after the node id");
    }
    c.pos += 1;
    let output = c.ident("an output name")?;
    let path = path_tail(&mut c)?;
    Ok(WireRef { node, output, path })
}

/// Render a JSON path back to wire syntax (`.field`, `[0]`, `["key with spaces"]`).
pub fn render_path(path: &[PathSeg]) -> String {
    let mut out = String::new();
    for seg in path {
        match seg {
            PathSeg::Index(i) => out.push_str(&format!("[{i}]")),
            PathSeg::Key(k) if !k.is_empty() && k.chars().all(is_ident_char) => {
                out.push('.');
                out.push_str(k);
            }
            PathSeg::Key(k) => out.push_str(&format!("[\"{}\"]", k.replace('\\', "\\\\").replace('"', "\\\""))),
        }
    }
    out
}

/// Look a path up in a value; missing paths give `null`.
pub fn resolve_path(v: &Value, path: &[PathSeg]) -> Value {
    crate::expr::lookup(v, path).cloned().unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_wires() {
        let w = parse_wire("review.approved").unwrap();
        assert_eq!((w.node.as_str(), w.output.as_str()), ("review", "approved"));
        assert!(w.path.is_empty());
        let w = parse_wire("pipeline.task").unwrap();
        assert!(w.is_pipeline());
        let w = parse_wire(r#"a-b.out.items[0]["key with spaces"].x"#).unwrap();
        assert_eq!(w.node, "a-b");
        assert_eq!(
            w.path,
            vec![PathSeg::Key("items".into()), PathSeg::Index(0), PathSeg::Key("key with spaces".into()), PathSeg::Key("x".into())]
        );
        assert_eq!(parse_wire("a.b.0").unwrap().path, vec![PathSeg::Index(0)]);
    }

    #[test]
    fn rejects_bad_wires() {
        for bad in ["", "review", "review.", ".x", "a b.c", "a.b[", "a.b[x]", "a.b[\"x]", "a.b.", "a.b]", "1a.b"] {
            assert!(parse_wire(bad).is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn renders_paths() {
        let w = parse_wire(r#"a.b.items[0]["k k"].x"#).unwrap();
        assert_eq!(render_path(&w.path), r#".items[0]["k k"].x"#);
        assert_eq!(parse_path(&render_path(&w.path)).unwrap(), w.path);
    }

    #[test]
    fn resolves_paths() {
        let v = json!({"items": [{"name": "x"}], "k k": 5});
        let p = parse_path(r#".items[0].name"#).unwrap();
        assert_eq!(resolve_path(&v, &p), json!("x"));
        assert_eq!(resolve_path(&v, &parse_path(r#"["k k"]"#).unwrap()), json!(5));
        assert_eq!(resolve_path(&v, &parse_path(".nope.deeper").unwrap()), Value::Null);
        assert_eq!(resolve_path(&v, &[]), v);
    }
}
