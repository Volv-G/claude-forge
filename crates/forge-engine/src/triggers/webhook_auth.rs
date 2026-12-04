//! Webhook authentication: shared secrets and GitHub signatures.

use super::*;

/// Constant-time string comparison (hashes first so lengths don't leak).
pub fn ct_eq(a: &str, b: &str) -> bool {
    let (ha, hb) = (Sha256::digest(a.as_bytes()), Sha256::digest(b.as_bytes()));
    ha.ct_eq(&hb).into()
}

pub(super) fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// `X-Hub-Signature-256: sha256=<hex hmac of the raw body>`.
pub fn github_signature_valid(secret: &str, header: &str, body: &[u8]) -> bool {
    let Some(sig) = header.trim().strip_prefix("sha256=").and_then(hex_decode) else { return false };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else { return false };
    mac.update(body);
    mac.verify_slice(&sig).is_ok()
}

/// The credentials a webhook call presented.
#[derive(Default)]
pub struct Presented<'a> {
    pub secret_header: Option<&'a str>,
    pub authorization: Option<&'a str>,
    pub query_secret: Option<&'a str>,
    pub github_signature: Option<&'a str>,
}

/// How a webhook call proved itself: `secret` or `github`; None when it did not.
pub fn verify_webhook(secret: &str, github_secret: Option<&str>, p: &Presented, body: &[u8]) -> Option<&'static str> {
    // Evaluate everything (no early exit) so timing doesn't reveal which check passed.
    let bearer = p.authorization.and_then(|a| a.strip_prefix("Bearer ").or_else(|| a.strip_prefix("bearer ")));
    let mut ok_secret = false;
    for cand in [p.secret_header, bearer, p.query_secret].into_iter().flatten() {
        ok_secret |= ct_eq(cand.trim(), secret) && !secret.is_empty();
    }
    let ok_github = match (github_secret.filter(|s| !s.is_empty()), p.github_signature) {
        (Some(gs), Some(sig)) => github_signature_valid(gs, sig, body),
        _ => false,
    };
    if ok_secret {
        Some("secret")
    } else if ok_github {
        Some("github")
    } else {
        None
    }
}

pub(super) fn generate_secret() -> String {
    use rand::RngCore;
    let mut b = [0u8; SECRET_BYTES];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(super) fn mask(s: &str) -> String {
    let tail: String = s.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{MASK_PREFIX}{tail}")
}
