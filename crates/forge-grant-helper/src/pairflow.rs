//! Pairing with a code (device-code style; `forge_grants::pairing` has the protocol): the helper asks Forge for a
//! short code, shows it, opens Forge's confirm page in the browser and waits for the sealed key. Platform independent;
//! the HTTP calls, the dialog and the browser are behind [`PairEnv`]. Also: when the helper must pair at start.

use forge_grants::channel::KEY_LEN;
use forge_grants::pairing::{self, SECRET_LEN};
use std::time::Duration;

/// Seconds between polls of the pending request.
pub const POLL_EVERY: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub code: String,
    pub expires_in: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Waiting,
    Key { ciphertext: String, mac: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairFlowError {
    /// Forge could not be asked (not running, refused, rate limited): the paste-a-key fallback is offered.
    Start(String),
    /// The user closed the dialog.
    Cancelled,
    /// The code ran out before it was confirmed.
    Expired,
    /// The answer did not verify under the secret: nothing is stored.
    BadAnswer,
}

impl std::fmt::Display for PairFlowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PairFlowError::Start(m) => write!(f, "Forge could not give a pairing code: {m}"),
            PairFlowError::Cancelled => f.write_str("pairing was cancelled"),
            PairFlowError::Expired => {
                f.write_str("the pairing code expired before it was confirmed")
            }
            PairFlowError::BadAnswer => {
                f.write_str("Forge's answer could not be verified, so no key was stored")
            }
        }
    }
}

pub trait PairEnv {
    fn random_secret(&self) -> [u8; SECRET_LEN];
    fn nonce(&self) -> String;
    fn start(&self, commit: &str) -> Result<Started, PairFlowError>;
    /// An `Err` is a poll that did not get through (retried until the code expires).
    fn poll(&self, code: &str, nonce: &str, proof: &str) -> Result<Answer, String>;
    /// Show the code in a dialog and open `url` in the browser.
    fn show(&self, display_code: &str, url: &str);
    /// Wait; `false` when the user closed the dialog.
    fn wait(&self, d: Duration) -> bool;
    /// Close the dialog (the flow is over).
    fn close(&self);
}

/// The page the browser opens: the code to confirm and the secret that only this browser and this helper hold.
pub fn confirm_url(forge_url: &str, code: &str, secret: &[u8; SECRET_LEN]) -> String {
    format!(
        "{}/#/grants/pair?code={code}&secret={}",
        forge_url.trim_end_matches('/'),
        forge_grants::request::hex(secret)
    )
}

/// The whole flow; the key, or why not.
pub fn pair_with_code(env: &dyn PairEnv, forge_url: &str) -> Result<[u8; KEY_LEN], PairFlowError> {
    let secret = env.random_secret();
    let started = env.start(&pairing::commit(&secret))?;
    let code = started.code;
    env.show(
        &pairing::display_code(&code),
        &confirm_url(forge_url, &code, &secret),
    );
    let polls = (started.expires_in / POLL_EVERY.as_secs().max(1)).max(1);
    let result = (|| {
        for _ in 0..=polls {
            let nonce = env.nonce();
            let proof = pairing::poll_proof(&secret, &code, &nonce);
            if let Ok(Answer::Key { ciphertext, mac }) = env.poll(&code, &nonce, &proof) {
                return pairing::open(&secret, &code, &ciphertext, &mac)
                    .ok_or(PairFlowError::BadAnswer);
            }
            if !env.wait(POLL_EVERY) {
                return Err(PairFlowError::Cancelled);
            }
        }
        Err(PairFlowError::Expired)
    })();
    env.close();
    result
}

/// What the helper does at start with the state of its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartAction {
    /// A usable key: poll Forge.
    Run,
    /// No key, or one that can't be decrypted (the user's Windows key changed, the config is from another account):
    /// pair at once, with this line in the dialog.
    PairNow(String),
}

/// `key`: the result of decrypting the stored pairing key.
pub fn start_action<E: std::fmt::Display>(key: &Result<[u8; KEY_LEN], E>) -> StartAction {
    match key {
        Ok(_) => StartAction::Run,
        Err(e) => StartAction::PairNow(format!("The helper needs to be paired again: {e}")),
    }
}

/// The title and text of the pairing dialog.
pub fn dialog_text(display_code: &str, reason: Option<&str>) -> (String, String) {
    let mut t = String::new();
    if let Some(r) = reason {
        t.push_str(r);
        t.push_str("\n\n");
    }
    t.push_str(&format!(
        "Your pairing code: {display_code}\n\nForge is opening in your browser. Sign in if asked, check that the code matches, and confirm it there. This window closes when the pairing is done.\n\nCancel to enter a key by hand instead."
    ));
    ("Claude Forge grant helper: pair with Forge".into(), t)
}
