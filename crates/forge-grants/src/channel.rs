//! The helper↔Forge channel (design 9.3): every helper request and every Forge response is authenticated with
//! HMAC-SHA256 under the pairing key, which never crosses the connection.
//!
//! - request MAC: `HMAC(K, "helper\n" method "\n" path "\n" nonce "\n" time "\n" hex(sha256(body)))`;
//! - response MAC: `HMAC(K, "forge\n" request-nonce "\n" status "\n" hex(sha256(body)))`.
//!
//! The nonce is 16 random bytes as lower-case hex, the time Unix seconds. Forge accepts requests within
//! [`MAX_SKEW_S`] and remembers nonces for [`NONCE_TTL_S`] ([`NonceCache`]).

use crate::request::hex;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

type HmacSha256 = Hmac<Sha256>;

/// Header names.
pub const NONCE_HEADER: &str = "x-grant-nonce";
pub const TIME_HEADER: &str = "x-grant-time";
pub const MAC_HEADER: &str = "x-grant-mac";

/// Accepted clock difference between helper and Forge, seconds.
pub const MAX_SKEW_S: i64 = 60;
/// How long a nonce is remembered, seconds.
pub const NONCE_TTL_S: i64 = 120;
/// Pairing key length in bytes.
pub const KEY_LEN: usize = 32;

/// Why a MAC check failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelError {
    BadKey,
    BadNonce,
    BadMac,
    Stale,
    Replayed,
}

impl std::fmt::Display for ChannelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ChannelError::BadKey => "invalid pairing key",
            ChannelError::BadNonce => "invalid nonce",
            ChannelError::BadMac => "invalid MAC",
            ChannelError::Stale => "request time outside the accepted window",
            ChannelError::Replayed => "nonce already used",
        })
    }
}

impl std::error::Error for ChannelError {}

/// Parse a pairing key from its hex form (64 hex digits).
pub fn parse_key(s: &str) -> Result<[u8; KEY_LEN], ChannelError> {
    let s = s.trim();
    let bytes = unhex(s).ok_or(ChannelError::BadKey)?;
    bytes.try_into().map_err(|_| ChannelError::BadKey)
}

/// The hex form of a pairing key.
pub fn key_hex(key: &[u8; KEY_LEN]) -> String {
    hex(key)
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn body_hash(body: &[u8]) -> String {
    hex(&Sha256::digest(body))
}

fn mac_over(key: &[u8], parts: &[&str]) -> HmacSha256 {
    let mut m = HmacSha256::new_from_slice(key).expect("HMAC takes any key length");
    m.update(parts.join("\n").as_bytes());
    m
}

/// A nonce is 32 lower-case hex digits.
pub fn valid_nonce(n: &str) -> bool {
    n.len() == 32
        && n.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The MAC (hex) of a helper request.
pub fn request_mac(
    key: &[u8],
    method: &str,
    path: &str,
    nonce: &str,
    time: i64,
    body: &[u8],
) -> String {
    hex(&mac_over(
        key,
        &[
            "helper",
            method,
            path,
            nonce,
            &time.to_string(),
            &body_hash(body),
        ],
    )
    .finalize()
    .into_bytes())
}

/// The MAC (hex) of a Forge response to the request with `nonce`.
pub fn response_mac(key: &[u8], nonce: &str, status: u16, body: &[u8]) -> String {
    hex(&mac_over(
        key,
        &["forge", nonce, &status.to_string(), &body_hash(body)],
    )
    .finalize()
    .into_bytes())
}

fn verify(m: HmacSha256, mac_hex: &str) -> Result<(), ChannelError> {
    let tag = unhex(mac_hex.trim()).ok_or(ChannelError::BadMac)?;
    m.verify_slice(&tag).map_err(|_| ChannelError::BadMac)
}

/// Check a helper request's MAC, time window and nonce (recorded in `nonces` only when everything else passed).
#[allow(clippy::too_many_arguments)]
pub fn verify_request(
    key: &[u8],
    method: &str,
    path: &str,
    nonce: &str,
    time: i64,
    body: &[u8],
    mac_hex: &str,
    now: i64,
    nonces: &mut NonceCache,
) -> Result<(), ChannelError> {
    if !valid_nonce(nonce) {
        return Err(ChannelError::BadNonce);
    }
    verify(
        mac_over(
            key,
            &[
                "helper",
                method,
                path,
                nonce,
                &time.to_string(),
                &body_hash(body),
            ],
        ),
        mac_hex,
    )?;
    if (now - time).abs() > MAX_SKEW_S {
        return Err(ChannelError::Stale);
    }
    nonces.check_and_insert(nonce, now)
}

/// Check a Forge response's MAC (the helper's side).
pub fn verify_response(
    key: &[u8],
    nonce: &str,
    status: u16,
    body: &[u8],
    mac_hex: &str,
) -> Result<(), ChannelError> {
    verify(
        mac_over(
            key,
            &["forge", nonce, &status.to_string(), &body_hash(body)],
        ),
        mac_hex,
    )
}

/// Nonces seen in the last [`NONCE_TTL_S`] seconds.
#[derive(Debug, Default)]
pub struct NonceCache {
    seen: HashMap<String, i64>,
}

impl NonceCache {
    /// Refuse a nonce seen within the window; otherwise remember it. Old entries are dropped on the way.
    pub fn check_and_insert(&mut self, nonce: &str, now: i64) -> Result<(), ChannelError> {
        self.seen.retain(|_, t| now - *t <= NONCE_TTL_S);
        if self.seen.contains_key(nonce) {
            return Err(ChannelError::Replayed);
        }
        if self.seen.len() >= 10_000 {
            // A flood of valid MACs means the key is known; refusing is safe (the helper retries).
            return Err(ChannelError::Replayed);
        }
        self.seen.insert(nonce.to_string(), now);
        Ok(())
    }
}
