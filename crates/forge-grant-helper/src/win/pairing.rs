//! The Windows side of the pairing-code flow: the plain HTTP calls to Forge (loopback only, no MAC: nothing secret
//! crosses them), the dialog that shows the code and the browser that opens Forge's confirm page.

use super::{dialog, wide};
use crate::config::loopback_host_port;
use crate::pairflow::{dialog_text, Answer, PairEnv, PairFlowError, Started};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const START_PATH: &str = "/api/grant-helper/pair/start";
const POLL_PATH: &str = "/api/grant-helper/pair/poll";
const MAX_BODY: u64 = 16 * 1024;

const OPEN: u8 = 0;
const ACKNOWLEDGED: u8 = 1;
const CANCELLED: u8 = 2;

pub struct WinPairEnv {
    base: String,
    agent: ureq::Agent,
    /// Why the dialog says the helper must pair (a stale key), if it does.
    reason: Option<String>,
    title: std::sync::Mutex<String>,
    state: Arc<AtomicU8>,
}

impl WinPairEnv {
    /// `forge_url` must be a loopback `http://` URL (the same rule as the helper's channel).
    pub fn new(forge_url: &str, reason: Option<String>) -> Result<WinPairEnv, String> {
        loopback_host_port(forge_url).map_err(|e| e.to_string())?;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .user_agent("forge-grant-helper")
            .build()
            .into();
        Ok(WinPairEnv {
            base: forge_url.trim_end_matches('/').to_string(),
            agent,
            reason,
            title: Default::default(),
            state: Arc::new(AtomicU8::new(OPEN)),
        })
    }

    fn post(&self, path: &str, body: &Value) -> Result<(u16, Value), String> {
        let mut resp = self
            .agent
            .post(&format!("{}{path}", self.base))
            .header("content-type", "application/json")
            .send(body.to_string().as_bytes())
            .map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let bytes = resp
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()
            .map_err(|e| e.to_string())?;
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }
}

fn open_in_browser(url: &str) {
    let (op, u) = (wide("open"), wide(url));
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            u.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

impl PairEnv for WinPairEnv {
    fn random_secret(&self) -> [u8; 32] {
        let mut b = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut b);
        b
    }

    fn nonce(&self) -> String {
        let mut b = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut b);
        forge_grants::request::hex(&b)
    }

    fn start(&self, commit: &str) -> Result<Started, PairFlowError> {
        let (status, v) = self
            .post(START_PATH, &json!({"commit": commit}))
            .map_err(PairFlowError::Start)?;
        if status != 200 {
            let m = v["error"].as_str().unwrap_or("refused");
            return Err(PairFlowError::Start(format!(
                "Forge answered {status}: {m}"
            )));
        }
        match (v["code"].as_str(), v["expires_in"].as_u64()) {
            (Some(code), Some(expires_in))
                if forge_grants::pairing::normalize_code(code).as_deref() == Some(code) =>
            {
                Ok(Started {
                    code: code.to_string(),
                    expires_in: expires_in.min(forge_grants::pairing::CODE_TTL_S),
                })
            }
            _ => Err(PairFlowError::Start("an unexpected answer".into())),
        }
    }

    fn poll(&self, code: &str, nonce: &str, proof: &str) -> Result<Answer, String> {
        let (status, v) = self.post(
            POLL_PATH,
            &json!({"code": code, "nonce": nonce, "proof": proof}),
        )?;
        match (status, v["status"].as_str()) {
            (200, Some("waiting")) => Ok(Answer::Waiting),
            (200, Some("ok")) => match (v["ciphertext"].as_str(), v["mac"].as_str()) {
                (Some(c), Some(m)) if c.len() <= 128 && m.len() <= 128 => Ok(Answer::Key {
                    ciphertext: c.into(),
                    mac: m.into(),
                }),
                _ => Err("a malformed answer".into()),
            },
            (s, _) => Err(format!("Forge answered {s}")),
        }
    }

    fn show(&self, display_code: &str, url: &str) {
        let (title, text) = dialog_text(display_code, self.reason.as_deref());
        *self.title.lock().unwrap() = title.clone();
        self.state.store(OPEN, Ordering::SeqCst);
        let state = self.state.clone();
        std::thread::spawn(move || {
            let ok = dialog::ok_cancel(&title, &text, false);
            state.store(if ok { ACKNOWLEDGED } else { CANCELLED }, Ordering::SeqCst);
        });
        open_in_browser(url);
    }

    fn wait(&self, d: Duration) -> bool {
        std::thread::sleep(d);
        self.state.load(Ordering::SeqCst) != CANCELLED
    }

    fn close(&self) {
        let t = self.title.lock().unwrap().clone();
        if !t.is_empty() {
            dialog::close_by_title(&t);
        }
    }
}
