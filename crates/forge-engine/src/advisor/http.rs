//! The HTTP advisor: a **local** OpenAI-compatible `POST <url>/v1/chat/completions` (llama.cpp server, Ollama,
//! LM Studio) with a JSON response format. The URL must be loopback unless remote use is allowed explicitly,
//! because task text goes to the endpoint.

use super::{parse_advice, Advice, AdviceRequest, ModelAdvisor};
use serde_json::{json, Value};
use std::net::IpAddr;
use std::time::Duration;

const SYSTEM: &str = "You choose which model should run one turn of a coding agent. You get JSON with the task text, what kind of turn it is, how it has gone before and the allowed models (cheapest first). Answer with a JSON object only: {\"difficulty\": 1-5, \"model\": one of the allowed models, \"effort\": null, \"confidence\": 0-1, \"reason\": \"one short sentence\"}. Pick the cheapest model that will do the turn well; a stronger one after failures or retries.";

pub struct HttpAdvisor {
    base: String,
    /// The `model` field of the request (many local servers ignore it).
    model: String,
    agent: ureq::Agent,
}

/// The host of an `http(s)://host[:port][/path]` URL; refused when it has user info or is no URL.
fn host_of(url: &str) -> anyhow::Result<String> {
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://")).ok_or_else(|| anyhow::anyhow!("the advisor URL must start with http:// or https://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    anyhow::ensure!(!authority.is_empty() && !authority.contains('@'), "bad advisor URL `{url}`");
    Ok(match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or("").to_string(),
        None => authority.split(':').next().unwrap_or("").to_string(),
    })
}

/// Is the URL's host this machine (`localhost`, `127.x.x.x`, `::1`)?
pub fn is_loopback_url(url: &str) -> bool {
    match host_of(url) {
        Ok(h) => h.eq_ignore_ascii_case("localhost") || h.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()),
        Err(_) => false,
    }
}

impl HttpAdvisor {
    pub fn new(url: &str, allow_remote: bool, timeout: Duration) -> anyhow::Result<HttpAdvisor> {
        let url = url.trim().trim_end_matches('/');
        host_of(url)?;
        anyhow::ensure!(allow_remote || is_loopback_url(url), "the advisor URL `{url}` is not on this machine: task text would leave it (pass --model-advisor-allow-remote to allow that)");
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(timeout)).build().into();
        Ok(HttpAdvisor { base: url.to_string(), model: "local".into(), agent })
    }
}

impl ModelAdvisor for HttpAdvisor {
    fn name(&self) -> &str {
        "http"
    }

    fn advise(&self, req: &AdviceRequest) -> anyhow::Result<Advice> {
        let ctx = json!({"task": req.task, "turn": req.kind, "role": req.role_summary, "attempt": req.attempt, "round": req.round, "session_model": req.session_model, "history": req.history, "allowed": req.allowed, "floor": req.floor});
        let body = json!({
            "model": self.model,
            "messages": [{"role": "system", "content": SYSTEM}, {"role": "user", "content": ctx.to_string()}],
            "response_format": {"type": "json_object"},
            "temperature": 0,
        });
        let mut resp = self.agent.post(&format!("{}/v1/chat/completions", self.base)).header("Content-Type", "application/json").send(body.to_string())?;
        let text = resp.body_mut().read_to_string()?;
        let v: Value = serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("the advisor endpoint didn't answer JSON: {e}"))?;
        let content = v.pointer("/choices/0/message/content").and_then(Value::as_str).ok_or_else(|| anyhow::anyhow!("no message content in the advisor endpoint's answer"))?;
        let answer = super::extract_json(content).ok_or_else(|| anyhow::anyhow!("the advisor's message was not JSON"))?;
        parse_advice(&answer, req)
    }
}
