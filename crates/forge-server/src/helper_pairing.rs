//! Pairing codes of the grant helper (device-code style; `forge_grants::pairing` has the protocol). Forge keeps the
//! pending codes in memory only: a code is valid 10 minutes, confirmed once, and every step is rate limited.
//!
//! - `start` (helper, loopback, no login): the helper's commit; answers a short code.
//! - `confirm` (admin's browser session): code + secret; Forge makes the pairing key and seals it under the secret.
//! - `poll` (helper): the sealed key, once, to the one who proves it holds the secret.

use forge_grants::channel::KEY_LEN;
use forge_grants::pairing::{self, CODE_LEN, CODE_TTL_S};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Codes issued per minute, and live (unexpired, unconfirmed) codes at a time.
pub(crate) const STARTS_PER_MINUTE: usize = 6;
pub(crate) const MAX_LIVE: usize = 8;
/// Failed confirmations per minute (a wrong or unknown code or secret), over all callers.
pub(crate) const FAILED_CONFIRMS_PER_MINUTE: usize = 10;
/// Wrong secrets for one code before the code is dropped.
const MAX_BAD_SECRETS: u8 = 3;
const WINDOW: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PairError {
    BadRequest(&'static str),
    RateLimited,
    /// No such live code (unknown, expired, already confirmed or dropped).
    NotFound,
    /// The proof of the poll is wrong or reused.
    Unauthorized,
    Failed(String),
}

enum State {
    Waiting {
        bad_secrets: u8,
    },
    Confirmed {
        secret: [u8; 32],
        sealed: (String, String),
        nonces: Vec<String>,
    },
}

struct Pending {
    commit: [u8; 32],
    created: Instant,
    state: State,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Polled {
    Waiting,
    Key { ciphertext: String, mac: String },
}

#[derive(Default)]
struct Inner {
    codes: HashMap<String, Pending>,
    starts: Vec<Instant>,
    failures: Vec<Instant>,
}

#[derive(Default)]
pub(crate) struct Pairings(Mutex<Inner>);

fn recent(v: &mut Vec<Instant>, now: Instant) -> usize {
    v.retain(|t| now.saturating_duration_since(*t) < WINDOW);
    v.len()
}

impl Inner {
    fn purge(&mut self, now: Instant) {
        self.codes.retain(|_, p| {
            now.saturating_duration_since(p.created) < Duration::from_secs(CODE_TTL_S)
        });
    }
}

impl Pairings {
    /// A code for the helper that holds the secret behind `commit` (hex of its SHA-256).
    pub(crate) fn start(
        &self,
        commit: &str,
        random: [u8; CODE_LEN],
        now: Instant,
    ) -> Result<(String, u64), PairError> {
        let commit = pairing::parse_hex32(commit)
            .ok_or(PairError::BadRequest("commit must be 64 hex digits"))?;
        let mut g = self.0.lock().unwrap();
        g.purge(now);
        if recent(&mut g.starts, now) >= STARTS_PER_MINUTE {
            return Err(PairError::RateLimited);
        }
        let live = g
            .codes
            .values()
            .filter(|p| matches!(p.state, State::Waiting { .. }))
            .count();
        if live >= MAX_LIVE {
            return Err(PairError::RateLimited);
        }
        let code = pairing::code_from(&random);
        if g.codes.contains_key(&code) {
            // A collision of 31^8: ask again rather than overwrite someone's code.
            return Err(PairError::RateLimited);
        }
        g.starts.push(now);
        g.codes.insert(
            code.clone(),
            Pending {
                commit,
                created: now,
                state: State::Waiting { bad_secrets: 0 },
            },
        );
        Ok((code, CODE_TTL_S))
    }

    /// The confirming session: `make_key` creates and stores the new pairing key (hex, called only when code and
    /// secret are right). The code works once.
    pub(crate) fn confirm(
        &self,
        code: &str,
        secret: &str,
        now: Instant,
        make_key: impl FnOnce() -> Result<[u8; KEY_LEN], String>,
    ) -> Result<(), PairError> {
        let mut g = self.0.lock().unwrap();
        g.purge(now);
        if recent(&mut g.failures, now) >= FAILED_CONFIRMS_PER_MINUTE {
            return Err(PairError::RateLimited);
        }
        let (Some(code), Some(secret)) =
            (pairing::normalize_code(code), pairing::parse_hex32(secret))
        else {
            g.failures.push(now);
            return Err(PairError::BadRequest("that is not a pairing code"));
        };
        let waiting = matches!(
            g.codes.get(&code).map(|p| &p.state),
            Some(State::Waiting { .. })
        );
        if !waiting {
            g.failures.push(now);
            return Err(PairError::NotFound);
        }
        let p = g.codes.get_mut(&code).unwrap();
        if pairing::commit(&secret) != forge_grants::request::hex(&p.commit) {
            g.failures.push(now);
            let drop = match &mut g.codes.get_mut(&code).unwrap().state {
                State::Waiting { bad_secrets } => {
                    *bad_secrets += 1;
                    *bad_secrets >= MAX_BAD_SECRETS
                }
                _ => false,
            };
            if drop {
                g.codes.remove(&code);
            }
            return Err(PairError::NotFound);
        }
        let key = make_key().map_err(PairError::Failed)?;
        let sealed = pairing::seal(&secret, &code, &key);
        g.codes.get_mut(&code).unwrap().state = State::Confirmed {
            secret,
            sealed,
            nonces: vec![],
        };
        Ok(())
    }

    /// The helper's poll: waiting, or the sealed key (once; the code is gone afterwards).
    pub(crate) fn poll(
        &self,
        code: &str,
        nonce: &str,
        proof: &str,
        now: Instant,
    ) -> Result<Polled, PairError> {
        let mut g = self.0.lock().unwrap();
        g.purge(now);
        let code = pairing::normalize_code(code)
            .ok_or(PairError::BadRequest("that is not a pairing code"))?;
        if nonce.is_empty() || nonce.len() > 64 {
            return Err(PairError::BadRequest("bad nonce"));
        }
        let Some(p) = g.codes.get_mut(&code) else {
            return Err(PairError::NotFound);
        };
        match &mut p.state {
            State::Waiting { .. } => Ok(Polled::Waiting),
            State::Confirmed {
                secret,
                sealed,
                nonces,
            } => {
                if nonces.iter().any(|n| n == nonce)
                    || !pairing::verify_poll_proof(secret, &code, nonce, proof)
                {
                    // A bad proof or a replay delivers nothing and keeps the code for the real helper.
                    nonces.push(nonce.to_string());
                    nonces.truncate(32);
                    return Err(PairError::Unauthorized);
                }
                let out = Polled::Key {
                    ciphertext: sealed.0.clone(),
                    mac: sealed.1.clone(),
                };
                g.codes.remove(&code);
                Ok(out)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RND: [u8; CODE_LEN] = [1, 2, 3, 4, 5, 6, 7, 8];
    const SECRET: [u8; 32] = [42; 32];

    fn commit() -> String {
        pairing::commit(&SECRET)
    }
    fn secret_hex() -> String {
        forge_grants::request::hex(&SECRET)
    }
    fn key() -> Result<[u8; KEY_LEN], String> {
        Ok([5u8; KEY_LEN])
    }

    #[test]
    fn issue_confirm_poll_delivers_the_sealed_key_once() {
        let (p, now) = (Pairings::default(), Instant::now());
        let (code, ttl) = p.start(&commit(), RND, now).unwrap();
        assert_eq!((code.len(), ttl), (8, 600));
        let proof = |n: &str| pairing::poll_proof(&SECRET, &code, n);
        assert_eq!(p.poll(&code, "n0", &proof("n0"), now), Ok(Polled::Waiting));
        p.confirm(&code, &secret_hex(), now, key).unwrap();
        let Ok(Polled::Key { ciphertext, mac }) = p.poll(&code, "n1", &proof("n1"), now) else {
            panic!("no key")
        };
        assert_eq!(
            pairing::open(&SECRET, &code, &ciphertext, &mac),
            Some([5u8; KEY_LEN])
        );
        assert_eq!(
            p.poll(&code, "n2", &proof("n2"), now),
            Err(PairError::NotFound),
            "single use"
        );
    }

    #[test]
    fn expiry_after_ten_minutes() {
        let (p, now) = (Pairings::default(), Instant::now());
        let (code, _) = p.start(&commit(), RND, now).unwrap();
        let late = now + Duration::from_secs(CODE_TTL_S);
        assert_eq!(
            p.confirm(&code, &secret_hex(), late, key),
            Err(PairError::NotFound)
        );
    }

    #[test]
    fn a_code_is_confirmed_once() {
        let (p, now) = (Pairings::default(), Instant::now());
        let (code, _) = p.start(&commit(), RND, now).unwrap();
        p.confirm(&code, &secret_hex(), now, key).unwrap();
        assert_eq!(
            p.confirm(&code, &secret_hex(), now, key),
            Err(PairError::NotFound)
        );
    }

    #[test]
    fn only_the_holder_of_the_secret_confirms_and_polls() {
        let (p, now) = (Pairings::default(), Instant::now());
        let (code, _) = p.start(&commit(), RND, now).unwrap();
        let other = forge_grants::request::hex(&[1u8; 32]);
        assert_eq!(p.confirm(&code, &other, now, key), Err(PairError::NotFound));
        p.confirm(&code, &secret_hex(), now, key).unwrap();
        // An observer who saw the code but has no secret cannot make a valid proof, and the real helper still can.
        let fake = pairing::poll_proof(&[0u8; 32], &code, "x");
        assert_eq!(p.poll(&code, "x", &fake, now), Err(PairError::Unauthorized));
        let good = pairing::poll_proof(&SECRET, &code, "y");
        assert!(matches!(
            p.poll(&code, "y", &good, now),
            Ok(Polled::Key { .. })
        ));
    }

    #[test]
    fn a_code_is_dropped_after_three_wrong_secrets() {
        let (p, now) = (Pairings::default(), Instant::now());
        let (code, _) = p.start(&commit(), RND, now).unwrap();
        let other = forge_grants::request::hex(&[1u8; 32]);
        for _ in 0..3 {
            let _ = p.confirm(&code, &other, now, key);
        }
        assert_eq!(
            p.confirm(&code, &secret_hex(), now, key),
            Err(PairError::NotFound)
        );
    }

    #[test]
    fn start_is_rate_limited_and_recovers() {
        let (p, now) = (Pairings::default(), Instant::now());
        for i in 0..STARTS_PER_MINUTE as u8 {
            p.start(&commit(), [i; CODE_LEN], now).unwrap();
        }
        assert_eq!(
            p.start(&commit(), [99; CODE_LEN], now),
            Err(PairError::RateLimited)
        );
        assert!(p
            .start(&commit(), [99; CODE_LEN], now + Duration::from_secs(61))
            .is_ok());
        assert_eq!(
            p.start("zz", RND, now),
            Err(PairError::BadRequest("commit must be 64 hex digits"))
        );
    }

    #[test]
    fn failed_confirmations_are_rate_limited() {
        let (p, now) = (Pairings::default(), Instant::now());
        let (code, _) = p.start(&commit(), RND, now).unwrap();
        for _ in 0..FAILED_CONFIRMS_PER_MINUTE {
            let _ = p.confirm("AAAAAAAA", &secret_hex(), now, key);
        }
        // Even the right code and secret wait until the window has passed.
        assert_eq!(
            p.confirm(&code, &secret_hex(), now, key),
            Err(PairError::RateLimited)
        );
        assert!(p
            .confirm(&code, &secret_hex(), now + Duration::from_secs(61), key)
            .is_ok());
    }

    #[test]
    fn a_failing_key_write_leaves_the_code_waiting() {
        let (p, now) = (Pairings::default(), Instant::now());
        let (code, _) = p.start(&commit(), RND, now).unwrap();
        let r = p.confirm(&code, &secret_hex(), now, || Err("disk".into()));
        assert_eq!(r, Err(PairError::Failed("disk".into())));
        assert!(p.confirm(&code, &secret_hex(), now, key).is_ok());
    }
}
