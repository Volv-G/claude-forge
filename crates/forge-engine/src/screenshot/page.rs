//! The fixed in-page functions of a capture. They are Forge's own code; the caller's options reach
//! them only as a JSON argument of `Runtime.callFunctionOn`, never by string concatenation, so no
//! caller-supplied JavaScript ever runs.
//!
//! Each function takes one object argument `a` with `selector` and, where it applies, `text` (of the
//! elements matching `selector`, those whose trimmed `textContent` starts with `text`).

use super::cdp::Cdp;
use serde_json::{json, Value};

/// The shared matcher, prepended to each function body.
const MATCH: &str = "const all = Array.from(document.querySelectorAll(a.selector)); \
     const els = (a.text == null) ? all : all.filter(e => (e.textContent || '').trim().startsWith(a.text));";

/// Whether an element matches.
pub fn exists_fn() -> String {
    format!("function forgeExists(a) {{ {MATCH} return els.length > 0; }}")
}

/// The union box of the matching elements in document coordinates, or null.
pub fn box_fn() -> String {
    format!(
        "function forgeBox(a) {{ {MATCH} \
         let l = Infinity, t = Infinity, r = -Infinity, b = -Infinity; \
         for (const e of els) {{ const x = e.getBoundingClientRect(); if (x.width === 0 && x.height === 0) continue; \
           l = Math.min(l, x.left + scrollX); t = Math.min(t, x.top + scrollY); \
           r = Math.max(r, x.right + scrollX); b = Math.max(b, x.bottom + scrollY); }} \
         return (l === Infinity) ? null : {{ x: l, y: t, width: r - l, height: b - t }}; }}"
    )
}

/// Click the first match (`a.action == "click"`) or scroll it to the top (`"scroll"`); false when none.
pub fn act_fn() -> String {
    format!(
        "function forgeAct(a) {{ {MATCH} const e = els[0]; if (!e) return false; \
         if (a.action === 'click') e.click(); else e.scrollIntoView({{ block: 'start' }}); return true; }}"
    )
}

/// Hide the elements matching each of `a.selectors` with one stylesheet. Each rule is added with
/// `insertRule`, which takes exactly one rule, so a selector can't smuggle in other CSS. Returns the
/// first selector that is invalid, or null.
pub fn hide_fn() -> &'static str {
    "function forgeHide(a) { const s = document.createElement('style'); document.head.appendChild(s); \
     for (const sel of a.selectors) { try { document.querySelector(sel); s.sheet.insertRule(sel + ' { display: none !important; }', s.sheet.cssRules.length); } \
       catch (e) { return sel; } } return null; }"
}

/// The document's scroll size.
pub fn size_fn() -> &'static str {
    "function forgeSize() { const d = document.documentElement, b = document.body || d; \
     return { width: Math.max(d.scrollWidth, b.scrollWidth), height: Math.max(d.scrollHeight, b.scrollHeight) }; }"
}

/// The main frame's origin.
pub fn origin_fn() -> &'static str {
    "function forgeOrigin() { return location.origin; }"
}

/// Call `function` in the page with `arg` as its only argument; the result by value. A thrown
/// exception (an invalid selector) is an `Err` with its description.
pub async fn call(cdp: &Cdp, session: &str, function: &str, arg: Value) -> Result<Value, String> {
    let global = cdp.call(Some(session), "Runtime.evaluate", json!({"expression": "globalThis"})).await?;
    let object_id = global.pointer("/result/objectId").and_then(Value::as_str).ok_or("no global object in the page")?.to_string();
    let r = cdp
        .call(
            Some(session),
            "Runtime.callFunctionOn",
            json!({
                "functionDeclaration": function,
                "objectId": object_id,
                "arguments": [{"value": arg}],
                "returnByValue": true,
                "awaitPromise": true,
            }),
        )
        .await?;
    if let Some(ex) = r.get("exceptionDetails") {
        let text =
            ex.pointer("/exception/description").and_then(Value::as_str).or_else(|| ex.get("text").and_then(Value::as_str)).unwrap_or("exception in the page");
        return Err(text.lines().next().unwrap_or(text).to_string());
    }
    Ok(r.pointer("/result/value").cloned().unwrap_or(Value::Null))
}
