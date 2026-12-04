//! Token usage of a turn, as reported by the runtime's `result` event (docs/design/self-improvement.md 4.1).

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Tokens of one kind of model call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_creation: u64,
}

impl Tokens {
    pub fn add(&mut self, o: &Tokens) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_creation += o.cache_creation;
    }

    /// Everything the model read: fresh input plus cached input.
    pub fn input_total(&self) -> u64 {
        self.input + self.cache_read + self.cache_creation
    }

    /// `cache_read / (input + cache_read + cache_creation)`; `None` without any input.
    pub fn cache_hit_ratio(&self) -> Option<f64> {
        let t = self.input_total();
        (t > 0).then(|| self.cache_read as f64 / t as f64)
    }
}

/// Usage of one turn: totals, the size of the context at the end, and the split by model.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(flatten)]
    pub tokens: Tokens,
    /// Input tokens of the last model call (an estimate of the context size), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub by_model: IndexMap<String, Tokens>,
}

fn n(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

impl Usage {
    /// Parse the `usage` and `modelUsage` fields of a stream-json `result` event; `None` when
    /// the event carries neither.
    pub fn from_result_event(ev: &Value, context_tokens: Option<u64>) -> Option<Usage> {
        let u = ev.get("usage").filter(|u| u.is_object());
        let mu = ev.get("modelUsage").and_then(Value::as_object);
        if u.is_none() && mu.is_none() {
            return None;
        }
        let mut by_model = IndexMap::new();
        for (model, m) in mu.into_iter().flatten() {
            by_model.insert(
                model.clone(),
                Tokens { input: n(m, "inputTokens"), output: n(m, "outputTokens"), cache_read: n(m, "cacheReadInputTokens"), cache_creation: n(m, "cacheCreationInputTokens") },
            );
        }
        let tokens = match u {
            Some(u) => Tokens { input: n(u, "input_tokens"), output: n(u, "output_tokens"), cache_read: n(u, "cache_read_input_tokens"), cache_creation: n(u, "cache_creation_input_tokens") },
            // No top-level usage: the models' sum.
            None => by_model.values().fold(Tokens::default(), |mut a, t| {
                a.add(t);
                a
            }),
        };
        Some(Usage { tokens, context_tokens, by_model })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_a_result_event() {
        let ev = json!({"type": "result", "subtype": "success", "total_cost_usd": 0.5,
            "usage": {"input_tokens": 10, "output_tokens": 200, "cache_read_input_tokens": 3000, "cache_creation_input_tokens": 90, "server_tool_use": {}},
            "modelUsage": {"claude-opus-4-5": {"inputTokens": 8, "outputTokens": 150, "cacheReadInputTokens": 2000, "cacheCreationInputTokens": 90, "costUSD": 0.4},
                           "claude-haiku-4-5": {"inputTokens": 2, "outputTokens": 50, "cacheReadInputTokens": 1000, "cacheCreationInputTokens": 0, "costUSD": 0.1}}});
        let u = Usage::from_result_event(&ev, Some(1234)).unwrap();
        assert_eq!(u.tokens, Tokens { input: 10, output: 200, cache_read: 3000, cache_creation: 90 });
        assert_eq!(u.context_tokens, Some(1234));
        assert_eq!(u.by_model.keys().collect::<Vec<_>>(), ["claude-opus-4-5", "claude-haiku-4-5"]);
        assert_eq!(u.by_model["claude-haiku-4-5"].cache_read, 1000);
        let ratio = u.tokens.cache_hit_ratio().unwrap();
        assert!((ratio - 3000.0 / 3100.0).abs() < 1e-9);
        // round trip: flattened tokens, additive on read
        let back: Usage = serde_json::from_value(serde_json::to_value(&u).unwrap()).unwrap();
        assert_eq!(back, u);
    }

    #[test]
    fn missing_or_partial_usage() {
        assert!(Usage::from_result_event(&json!({"type": "result"}), None).is_none());
        let u = Usage::from_result_event(&json!({"usage": {"input_tokens": 5}}), None).unwrap();
        assert_eq!((u.tokens.input, u.tokens.output, u.by_model.len()), (5, 0, 0));
        assert!(u.tokens.cache_hit_ratio().is_some());
        // only modelUsage: summed
        let u = Usage::from_result_event(&json!({"modelUsage": {"a": {"inputTokens": 1, "outputTokens": 2}, "b": {"inputTokens": 3}}}), None).unwrap();
        assert_eq!((u.tokens.input, u.tokens.output), (4, 2));
        assert_eq!(Tokens::default().cache_hit_ratio(), None);
    }
}
