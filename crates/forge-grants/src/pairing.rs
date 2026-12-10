//! The pairing-code flow (device-code style): how the helper gets its pairing key without a copy-paste, so that a
//! passive observer of the helper↔Forge connection learns nothing.
//!
//! The helper makes a random 32-byte `secret` and sends only `commit = SHA-256(secret)`; Forge answers with a short
//! `code`. The helper shows the code and opens `<forge>/#/grants/pair?code=<code>&secret=<hex>` in the browser: the
//! secret travels only from the helper's process to the user's browser. The signed-in admin confirms in Forge, the
//! browser sends code and secret, Forge checks `SHA-256(secret) == commit`, makes the pairing key and hands it to the
//! helper's pending poll **sealed** under the secret (one-time pad from HMAC, plus a MAC). Whoever only watches the
//! connection sees the code, the commit and the sealed key, and can open none of them.
//!
//! Pure: no I/O, no randomness (callers pass bytes), no clock.

use crate::channel::KEY_LEN;
use crate::request::hex;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

pub const CODE_LEN: usize = 8;
/// No 0/O/1/I/L: the code is read from a screen.
pub const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
pub const SECRET_LEN: usize = 32;
/// A code is valid this long, seconds.
pub const CODE_TTL_S: u64 = 600;

/// A code from random bytes (one per character; the modulo bias is irrelevant for a rate-limited, short-lived code).
pub fn code_from(random: &[u8; CODE_LEN]) -> String {
    random
        .iter()
        .map(|b| CODE_ALPHABET[*b as usize % CODE_ALPHABET.len()] as char)
        .collect()
}

/// The canonical form of a typed or linked code: upper case, without spaces and dashes. `None` when it is not a code.
pub fn normalize_code(s: &str) -> Option<String> {
    let c: String = s
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (c.len() == CODE_LEN && c.bytes().all(|b| CODE_ALPHABET.contains(&b))).then_some(c)
}

/// The code as shown: `ABCD-2345`.
pub fn display_code(code: &str) -> String {
    if code.len() == CODE_LEN {
        format!("{}-{}", &code[..4], &code[4..])
    } else {
        code.to_string()
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// A secret or commit in hex (64 digits) as bytes.
pub fn parse_hex32(s: &str) -> Option<[u8; 32]> {
    unhex(s.trim())?.try_into().ok()
}

/// `SHA-256(secret)` in hex: what the helper sends when it asks for a code.
pub fn commit(secret: &[u8; SECRET_LEN]) -> String {
    hex(&Sha256::digest(secret))
}

fn mac(secret: &[u8], parts: &[&str]) -> HmacSha256 {
    let mut m = HmacSha256::new_from_slice(secret).expect("HMAC takes any key length");
    m.update(parts.join("\n").as_bytes());
    m
}

/// The helper's proof that it holds the secret, bound to the code and a one-time nonce of its poll.
pub fn poll_proof(secret: &[u8; SECRET_LEN], code: &str, nonce: &str) -> String {
    hex(&mac(secret, &["helper-pair", code, nonce])
        .finalize()
        .into_bytes())
}

/// Forge's side: is `proof` the helper's proof for this poll?
pub fn verify_poll_proof(secret: &[u8; SECRET_LEN], code: &str, nonce: &str, proof: &str) -> bool {
    unhex(proof.trim()).is_some_and(|t| {
        mac(secret, &["helper-pair", code, nonce])
            .verify_slice(&t)
            .is_ok()
    })
}

/// The pairing key sealed for the helper: `(ciphertext hex, MAC hex)`.
pub fn seal(secret: &[u8; SECRET_LEN], code: &str, key: &[u8; KEY_LEN]) -> (String, String) {
    let pad = mac(secret, &["forge-pair-key", code])
        .finalize()
        .into_bytes();
    let ct: Vec<u8> = key.iter().zip(pad.iter()).map(|(k, p)| k ^ p).collect();
    let ct_hex = hex(&ct);
    let tag = hex(&mac(secret, &["forge-pair-mac", code, &ct_hex])
        .finalize()
        .into_bytes());
    (ct_hex, tag)
}

/// The helper's side: verify and open a sealed key. `None` for anything that was not sealed under this secret and code.
pub fn open(
    secret: &[u8; SECRET_LEN],
    code: &str,
    ct_hex: &str,
    tag_hex: &str,
) -> Option<[u8; KEY_LEN]> {
    let tag = unhex(tag_hex.trim())?;
    mac(secret, &["forge-pair-mac", code, ct_hex])
        .verify_slice(&tag)
        .ok()?;
    let ct = unhex(ct_hex)?;
    if ct.len() != KEY_LEN {
        return None;
    }
    let pad = mac(secret, &["forge-pair-key", code])
        .finalize()
        .into_bytes();
    let mut key = [0u8; KEY_LEN];
    for i in 0..KEY_LEN {
        key[i] = ct[i] ^ pad[i];
    }
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_is_readable_and_normalizes() {
        let c = code_from(&[0, 1, 2, 3, 4, 5, 6, 255]);
        assert_eq!(c.len(), 8);
        assert!(c.bytes().all(|b| CODE_ALPHABET.contains(&b)));
        assert_eq!(normalize_code(&display_code(&c).to_lowercase()), Some(c));
        assert_eq!(
            normalize_code("ABCD-23O5"),
            None,
            "O is not in the alphabet"
        );
        assert_eq!(normalize_code("ABC"), None);
    }

    #[test]
    fn sealed_key_opens_only_with_the_secret_and_code() {
        let (secret, key) = ([7u8; 32], [9u8; 32]);
        let (ct, tag) = seal(&secret, "ABCD2345", &key);
        assert_ne!(ct, hex(&key), "the key is not in the clear");
        assert_eq!(open(&secret, "ABCD2345", &ct, &tag), Some(key));
        assert_eq!(open(&[8u8; 32], "ABCD2345", &ct, &tag), None);
        assert_eq!(open(&secret, "ABCD2346", &ct, &tag), None);
        let mut bad = ct.clone();
        bad.replace_range(0..2, "00");
        assert_eq!(open(&secret, "ABCD2345", &bad, &tag), None);
    }

    #[test]
    fn poll_proof_is_bound_to_secret_code_and_nonce() {
        let s = [1u8; 32];
        let p = poll_proof(&s, "ABCD2345", "n1");
        assert!(verify_poll_proof(&s, "ABCD2345", "n1", &p));
        assert!(!verify_poll_proof(&s, "ABCD2345", "n2", &p));
        assert!(!verify_poll_proof(&[2u8; 32], "ABCD2345", "n1", &p));
        assert!(!verify_poll_proof(&s, "ABCD2345", "n1", "zz"));
    }

    #[test]
    fn commit_is_a_hash_of_the_secret() {
        let s = [3u8; 32];
        assert_eq!(commit(&s).len(), 64);
        assert_eq!(parse_hex32(&commit(&s)).unwrap().len(), 32);
        assert_ne!(commit(&s), hex(&s));
    }
}
