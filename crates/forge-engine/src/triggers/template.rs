//! The template language of trigger messages and run arguments.
//!
//! Triggers keep their own engine instead of `forge_pipeline::template` on purpose: a
//! template that is a single expression yields a typed JSON value (not a string), header
//! lookups are case-insensitive, and the roots are `event`, `body`, `headers` and `query`.
//! The two engines are not to be unified.

use super::*;

pub(super) const ROOTS: [&str; 4] = ["event", "body", "headers", "query"];

pub(super) enum Seg {
    Text(String),
    Expr(String),
}

pub(super) fn parse_template(t: &str) -> Result<Vec<Seg>, String> {
    let mut segs = vec![];
    let mut rest = t;
    let mut text = String::new();
    while let Some(i) = rest.find("{{") {
        if rest[i..].starts_with("{{{{") {
            text.push_str(&rest[..i]);
            text.push_str("{{");
            rest = &rest[i + 4..];
            continue;
        }
        text.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let end = after.find("}}").ok_or("unclosed `{{` in template")?;
        let expr = after[..end].trim();
        if expr.is_empty() {
            return Err("empty `{{ }}` in template".into());
        }
        if !text.is_empty() {
            segs.push(Seg::Text(std::mem::take(&mut text)));
        }
        segs.push(Seg::Expr(expr.to_string()));
        rest = &after[end + 2..];
    }
    text.push_str(rest);
    if !text.is_empty() {
        segs.push(Seg::Text(text));
    }
    Ok(segs)
}

/// Split `a.b[0].c` into path steps.
pub(super) fn path_steps(expr: &str) -> Result<Vec<String>, String> {
    let mut steps = vec![];
    for part in expr.split('.') {
        let (name, mut idx) = match part.find('[') {
            Some(i) => (&part[..i], &part[i..]),
            None => (part, ""),
        };
        if name.is_empty() && steps.is_empty() {
            return Err(format!("bad path `{expr}`"));
        }
        if !name.is_empty() {
            if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '@' | '$' | ' ')) {
                return Err(format!("bad path `{expr}`: unexpected character in `{name}`"));
            }
            steps.push(name.to_string());
        }
        while !idx.is_empty() {
            let close = idx.find(']').ok_or_else(|| format!("bad path `{expr}`: missing `]`"))?;
            let n = &idx[1..close];
            n.parse::<usize>().map_err(|_| format!("bad path `{expr}`: `[{n}]` is not an index"))?;
            steps.push(format!("[{n}]"));
            idx = &idx[close + 1..];
            if !idx.is_empty() && !idx.starts_with('[') {
                return Err(format!("bad path `{expr}`"));
            }
        }
    }
    Ok(steps)
}

/// Walk `steps` into `v`; `ci` compares object keys case-insensitively (headers).
pub(super) fn lookup<'a>(v: &'a Value, steps: &[String], ci: bool) -> Option<&'a Value> {
    let mut cur = v;
    for s in steps {
        cur = if let Some(n) = s.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            cur.as_array()?.get(n.parse::<usize>().ok()?)?
        } else {
            let m = cur.as_object()?;
            match m.get(s) {
                Some(x) => x,
                None if ci => m.iter().find(|(k, _)| k.eq_ignore_ascii_case(s)).map(|(_, v)| v)?,
                None => return None,
            }
        };
    }
    Some(cur)
}

/// Check a template's syntax and variable roots. `webhook`: `body`, `headers` and `query` exist.
pub fn validate_template(t: &str, webhook: bool) -> Result<(), String> {
    for seg in parse_template(t)? {
        if let Seg::Expr(e) = seg {
            let steps = path_steps(&e)?;
            let root = steps[0].as_str();
            if !ROOTS.contains(&root) {
                return Err(format!("unknown variable `{root}` in `{{{{ {e} }}}}` (use event.*, and for webhooks body.*, headers.*, query.*)"));
            }
            if root != "event" && !webhook {
                return Err(format!("`{{{{ {e} }}}}`: `{root}` is only available in webhook triggers"));
            }
        }
    }
    Ok(())
}

pub(super) fn stringify(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Render a template. A template that is exactly one `{{ x }}` gives the typed
/// value (missing: null); otherwise a string (missing parts are empty).
pub fn render_value(t: &str, ctx: &Value) -> Result<Value, String> {
    let segs = parse_template(t)?;
    let eval = |e: &str| -> Result<Value, String> {
        let steps = path_steps(e)?;
        let root = steps[0].as_str();
        Ok(ctx.get(root).and_then(|r| lookup(r, &steps[1..], root == "headers")).cloned().unwrap_or(Value::Null))
    };
    if let [Seg::Expr(e)] = segs.as_slice() {
        return eval(e);
    }
    let mut out = String::new();
    for s in &segs {
        match s {
            Seg::Text(x) => out.push_str(x),
            Seg::Expr(e) => out.push_str(&stringify(&eval(e)?)),
        }
    }
    Ok(Value::String(out))
}

pub fn render_string(t: &str, ctx: &Value) -> Result<String, String> {
    Ok(stringify(&render_value(t, ctx)?))
}

/// Render every string inside a JSON value.
pub fn render_json(v: &Value, ctx: &Value) -> Result<Value, String> {
    Ok(match v {
        Value::String(s) => render_value(s, ctx)?,
        Value::Array(a) => Value::Array(a.iter().map(|x| render_json(x, ctx)).collect::<Result<_, _>>()?),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| Ok((k.clone(), render_json(x, ctx)?))).collect::<Result<Map<_, _>, String>>()?),
        other => other.clone(),
    })
}

pub(super) fn validate_json_templates(v: &Value, webhook: bool, at: &str) -> Result<(), String> {
    match v {
        Value::String(s) => validate_template(s, webhook).map_err(|e| format!("{at}: {e}")),
        Value::Array(a) => a.iter().enumerate().try_for_each(|(i, x)| validate_json_templates(x, webhook, &format!("{at}[{i}]"))),
        Value::Object(m) => m.iter().try_for_each(|(k, x)| validate_json_templates(x, webhook, &format!("{at}.{k}"))),
        _ => Ok(()),
    }
}
