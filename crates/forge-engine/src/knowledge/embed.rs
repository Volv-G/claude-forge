//! Sentence embeddings: the [`Embedder`] trait, the local ONNX model
//! ([`FastEmbedder`], all-MiniLM-L6-v2 through `fastembed`) and a deterministic
//! [`HashEmbedder`] for tests.

use super::lock;
use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

/// Name recorded with every stored vector (a different name = re-embed).
pub const DEFAULT_MODEL: &str = "all-MiniLM-L6-v2";

/// Texts are cut to this many characters before embedding (the model reads ~256 tokens).
pub const MAX_EMBED_CHARS: usize = 1500;

pub trait Embedder: Send + Sync {
    fn model(&self) -> String;
    fn dim(&self) -> usize;
    /// Unit-length vectors, one per text. Blocking: call from `spawn_blocking`.
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelState {
    /// Nothing tried yet (full-text only).
    NotStarted,
    Downloading,
    Ready,
    Unavailable,
}

pub fn normalize(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
}

pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

pub fn truncate_chars(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// The local ONNX model, downloaded into `dir` on first use.
pub struct FastEmbedder {
    inner: Mutex<fastembed::TextEmbedding>,
}

impl FastEmbedder {
    pub fn load(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let opts = fastembed::TextInitOptions::new(fastembed::EmbeddingModel::AllMiniLML6V2)
            .with_cache_dir(dir.to_path_buf())
            .with_show_download_progress(false);
        let m = fastembed::TextEmbedding::try_new(opts).map_err(|e| anyhow::anyhow!("{e:#}"))?;
        Ok(FastEmbedder { inner: Mutex::new(m) })
    }
}

impl Embedder for FastEmbedder {
    fn model(&self) -> String {
        DEFAULT_MODEL.to_string()
    }
    fn dim(&self) -> usize {
        384
    }
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        let texts: Vec<&str> = texts.iter().map(|t| truncate_chars(t, MAX_EMBED_CHARS)).collect();
        let mut m = lock(&self.inner);
        let mut out = m.embed(texts, Some(16)).map_err(|e| anyhow::anyhow!("{e:#}"))?;
        out.iter_mut().for_each(|v| normalize(v));
        Ok(out)
    }
}

/// Deterministic bag-of-words embedder (feature hashing): texts sharing words are
/// similar. `synonyms` map a word to a canonical one, so tests can have vector-only
/// matches. Not for production.
pub struct HashEmbedder {
    name: String,
    dim: usize,
    synonyms: HashMap<String, String>,
}

impl HashEmbedder {
    pub fn new() -> Self {
        HashEmbedder { name: "hash-test-v1".into(), dim: 256, synonyms: HashMap::new() }
    }
    pub fn named(mut self, name: &str) -> Self {
        self.name = name.to_string();
        self
    }
    pub fn with_synonyms(mut self, pairs: &[(&str, &str)]) -> Self {
        for (a, b) in pairs {
            self.synonyms.insert(a.to_string(), b.to_string());
        }
        self
    }
    fn one(&self, text: &str) -> Vec<f32> {
        let mut v = vec![0f32; self.dim];
        for w in text.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1) {
            let mut w = w.to_lowercase();
            if w.len() > 3 && w.ends_with('s') {
                w.pop();
            }
            let w = self.synonyms.get(&w).cloned().unwrap_or(w);
            let h = w.bytes().fold(1469598103934665603u64, |h, b| (h ^ b as u64).wrapping_mul(1099511628211));
            v[(h % self.dim as u64) as usize] += 1.0;
        }
        normalize(&mut v);
        v
    }
}

impl Default for HashEmbedder {
    fn default() -> Self {
        Self::new()
    }
}

impl Embedder for HashEmbedder {
    fn model(&self) -> String {
        self.name.clone()
    }
    fn dim(&self) -> usize {
        self.dim
    }
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|t| self.one(t)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_embedder_is_deterministic_and_similar_for_shared_words() {
        let e = HashEmbedder::new();
        let v = e.embed(&["merge the worktree back".into(), "merge worktree".into(), "unrelated banana smoothie".into()]).unwrap();
        assert!((dot(&v[0], &v[0]) - 1.0).abs() < 1e-4);
        assert!(dot(&v[0], &v[1]) > 0.7);
        assert!(dot(&v[0], &v[2]) < 0.2);
        assert_eq!(v[0], e.embed(&["merge the worktree back".into()]).unwrap()[0]);
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        assert_eq!(truncate_chars("héllo", 2), "hé");
        assert_eq!(truncate_chars("abc", 10), "abc");
    }
}
