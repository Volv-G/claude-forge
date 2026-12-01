//! `{{ expr }}` string templates.
//!
//! A template that consists of exactly one `{{ ... }}` segment evaluates to the
//! typed value of the expression (so `"{{ nodes.plan.outputs.steps }}"` can pass
//! an array through). Otherwise every segment is rendered to text and spliced in.
//! `{{{{` produces a literal `{{`.

use crate::expr::{to_display, Expr, ExprError, PathSeg};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    Expr(Expr),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    pub parts: Vec<Part>,
}

impl Template {
    pub fn parse(src: &str) -> Result<Template, ExprError> {
        let mut parts = Vec::new();
        let mut text = String::new();
        let mut rest = src;
        while let Some(idx) = rest.find("{{") {
            if rest[idx..].starts_with("{{{{") {
                text.push_str(&rest[..idx]);
                text.push_str("{{");
                rest = &rest[idx + 4..];
                continue;
            }
            text.push_str(&rest[..idx]);
            let after = &rest[idx + 2..];
            let Some(end) = after.find("}}") else {
                return Err(ExprError {
                    pos: src.len() - rest.len() + idx,
                    message: "unclosed `{{`".into(),
                    source_text: src.into(),
                });
            };
            if !text.is_empty() {
                parts.push(Part::Text(std::mem::take(&mut text)));
            }
            parts.push(Part::Expr(Expr::parse(after[..end].trim())?));
            rest = &after[end + 2..];
        }
        text.push_str(rest);
        if !text.is_empty() {
            parts.push(Part::Text(text));
        }
        Ok(Template { parts })
    }

    pub fn is_static(&self) -> bool {
        self.parts.iter().all(|p| matches!(p, Part::Text(_)))
    }

    pub fn render_value(&self, scope: &Value) -> Value {
        match self.parts.as_slice() {
            [] => Value::String(String::new()),
            [Part::Expr(e)] => e.eval(scope),
            _ => Value::String(self.render_string(scope)),
        }
    }

    pub fn render_string(&self, scope: &Value) -> String {
        let mut out = String::new();
        for p in &self.parts {
            match p {
                Part::Text(t) => out.push_str(t),
                Part::Expr(e) => out.push_str(&to_display(&e.eval(scope))),
            }
        }
        out
    }

    pub fn paths(&self) -> Vec<Vec<PathSeg>> {
        self.parts
            .iter()
            .flat_map(|p| match p {
                Part::Expr(e) => e.paths(),
                Part::Text(_) => vec![],
            })
            .collect()
    }
}

/// Render a string template; on a parse error the error is returned so callers
/// can surface it on the execution.
pub fn render_str(src: &str, scope: &Value) -> Result<String, ExprError> {
    Ok(Template::parse(src)?.render_string(scope))
}

/// Recursively render every string inside a JSON value. Strings that are a
/// single `{{ }}` segment keep the evaluated type.
pub fn render_json(v: &Value, scope: &Value) -> Result<Value, ExprError> {
    Ok(match v {
        Value::String(s) => Template::parse(s)?.render_value(scope),
        Value::Array(items) => Value::Array(items.iter().map(|i| render_json(i, scope)).collect::<Result<_, _>>()?),
        Value::Object(m) => {
            let mut out = serde_json::Map::new();
            for (k, val) in m {
                out.insert(k.clone(), render_json(val, scope)?);
            }
            Value::Object(out)
        }
        other => other.clone(),
    })
}

/// Every path referenced anywhere inside a JSON value's string templates.
pub fn json_paths(v: &Value) -> Result<Vec<Vec<PathSeg>>, ExprError> {
    let mut out = Vec::new();
    match v {
        Value::String(s) => out.extend(Template::parse(s)?.paths()),
        Value::Array(items) => {
            for i in items {
                out.extend(json_paths(i)?);
            }
        }
        Value::Object(m) => {
            for val in m.values() {
                out.extend(json_paths(val)?);
            }
        }
        _ => {}
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn typed_and_interpolated() {
        let s = json!({"inputs": {"n": 3, "name": "x"}, "nodes": {"a": {"outputs": {"list": [1, 2]}}}});
        assert_eq!(Template::parse("{{ nodes.a.outputs.list }}").unwrap().render_value(&s), json!([1, 2]));
        assert_eq!(Template::parse("n={{inputs.n}} {{ inputs.name }}!").unwrap().render_value(&s), json!("n=3 x!"));
        assert_eq!(Template::parse("lit {{{{ x").unwrap().render_value(&s), json!("lit {{ x"));
        assert!(Template::parse("{{ oops").is_err());
    }
}
