//! The pairing-code flow of the helper (device-code style) against a scripted Forge, and the start decision for a
//! stale or missing key.

use forge_grant_helper::pairflow::*;
use forge_grants::pairing;
use std::cell::{Cell, RefCell};
use std::time::Duration;

const SECRET: [u8; 32] = [11; 32];
const KEY: [u8; 32] = [4; 32];

/// A Forge that answers `waiting` for `waits` polls, then seals `KEY` under whatever secret the helper committed to.
struct Fake {
    waits: Cell<u32>,
    start: Result<Started, PairFlowError>,
    cancel_after: Option<u32>,
    waited: Cell<u32>,
    shown: RefCell<Vec<(String, String)>>,
    closed: Cell<u32>,
    corrupt: bool,
    nonces: Cell<u32>,
}

impl Fake {
    fn ok(waits: u32) -> Fake {
        Fake {
            waits: Cell::new(waits),
            start: Ok(Started {
                code: "ABCD2345".into(),
                expires_in: 600,
            }),
            cancel_after: None,
            waited: Cell::new(0),
            shown: RefCell::default(),
            closed: Cell::new(0),
            corrupt: false,
            nonces: Cell::new(0),
        }
    }
}

impl PairEnv for Fake {
    fn random_secret(&self) -> [u8; 32] {
        SECRET
    }
    fn nonce(&self) -> String {
        self.nonces.set(self.nonces.get() + 1);
        format!("n{}", self.nonces.get())
    }
    fn start(&self, commit: &str) -> Result<Started, PairFlowError> {
        assert_eq!(
            commit,
            pairing::commit(&SECRET),
            "only the hash of the secret goes to Forge"
        );
        self.start.clone()
    }
    fn poll(&self, code: &str, nonce: &str, proof: &str) -> Result<Answer, String> {
        assert!(pairing::verify_poll_proof(&SECRET, code, nonce, proof));
        if self.waits.get() > 0 {
            self.waits.set(self.waits.get() - 1);
            return Ok(Answer::Waiting);
        }
        let (ciphertext, mac) = pairing::seal(&SECRET, code, &KEY);
        let mac = if self.corrupt { "00".repeat(32) } else { mac };
        Ok(Answer::Key { ciphertext, mac })
    }
    fn show(&self, display_code: &str, url: &str) {
        self.shown
            .borrow_mut()
            .push((display_code.into(), url.into()));
    }
    fn wait(&self, _: Duration) -> bool {
        self.waited.set(self.waited.get() + 1);
        self.cancel_after.is_none_or(|n| self.waited.get() <= n)
    }
    fn close(&self) {
        self.closed.set(self.closed.get() + 1);
    }
}

#[test]
fn the_key_arrives_after_the_user_confirms() {
    let f = Fake::ok(3);
    assert_eq!(pair_with_code(&f, "http://127.0.0.1:7300/"), Ok(KEY));
    let shown = f.shown.borrow();
    assert_eq!(shown[0].0, "ABCD-2345");
    assert!(
        shown[0]
            .1
            .starts_with("http://127.0.0.1:7300/#/grants/pair?code=ABCD2345&secret="),
        "{}",
        shown[0].1
    );
    assert_eq!(f.closed.get(), 1);
    assert_eq!(f.waited.get(), 3);
}

#[test]
fn closing_the_dialog_cancels() {
    let mut f = Fake::ok(100);
    f.cancel_after = Some(2);
    assert_eq!(
        pair_with_code(&f, "http://127.0.0.1:7300"),
        Err(PairFlowError::Cancelled)
    );
    assert_eq!(f.closed.get(), 1);
}

#[test]
fn an_unconfirmed_code_expires() {
    let mut f = Fake::ok(1_000_000);
    f.start = Ok(Started {
        code: "ABCD2345".into(),
        expires_in: 10,
    });
    assert_eq!(
        pair_with_code(&f, "http://127.0.0.1:7300"),
        Err(PairFlowError::Expired)
    );
}

#[test]
fn an_answer_that_does_not_verify_stores_nothing() {
    let mut f = Fake::ok(0);
    f.corrupt = true;
    assert_eq!(
        pair_with_code(&f, "http://127.0.0.1:7300"),
        Err(PairFlowError::BadAnswer)
    );
}

#[test]
fn forge_refusing_a_code_falls_back_to_the_paste_flow() {
    let mut f = Fake::ok(0);
    f.start = Err(PairFlowError::Start("rate limited".into()));
    let e = pair_with_code(&f, "http://127.0.0.1:7300").unwrap_err();
    assert!(matches!(e, PairFlowError::Start(_)));
    assert!(f.shown.borrow().is_empty(), "no dialog without a code");
}

#[test]
fn a_stale_or_missing_key_starts_pairing_at_once() {
    assert_eq!(start_action::<String>(&Ok([1u8; 32])), StartAction::Run);
    let StartAction::PairNow(line) = start_action(&Err("NTE_BAD_KEY_STATE".to_string())) else {
        panic!("a stale key must start the pairing")
    };
    assert!(
        line.starts_with("The helper needs to be paired again"),
        "{line}"
    );
    let (title, text) = dialog_text("ABCD-2345", Some(&line));
    assert!(title.contains("pair") && text.contains("ABCD-2345") && text.contains("paired again"));
}

#[test]
fn start_uses_the_config_error_of_an_undecryptable_key() {
    use forge_grant_helper::config::{Config, MarkerProtector};
    let mut c = Config::new("http://127.0.0.1:7300", "S-1-5-21-1-2-3-1002");
    c.key = Some("00112233".into());
    assert!(matches!(
        start_action(&c.pairing_key(&MarkerProtector)),
        StartAction::PairNow(_)
    ));
    let fresh = Config::new("http://127.0.0.1:7300", "S-1-5-21-1-2-3-1002");
    assert!(
        matches!(
            start_action(&fresh.pairing_key(&MarkerProtector)),
            StartAction::PairNow(_)
        ),
        "not paired at all"
    );
    c.set_pairing_key(&[2u8; 32], &MarkerProtector).unwrap();
    assert_eq!(
        start_action(&c.pairing_key(&MarkerProtector)),
        StartAction::Run
    );
}
