//! A DevTools-protocol connection over [`super::ws`]: numbered commands with their responses, events
//! with the flattened session they came from.

use super::ws::{self, FrameReader, FrameWriter, Incoming};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// An event: method, params and the session it belongs to (`None`: the browser session).
#[derive(Debug, Clone)]
pub struct Event {
    pub session: Option<String>,
    pub method: String,
    pub params: Value,
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

/// The sending side of a connection; cheap to clone. Dropping every clone closes the connection.
#[derive(Clone)]
pub struct Cdp {
    out: mpsc::UnboundedSender<(u8, Vec<u8>)>,
    pending: Pending,
    next_id: Arc<AtomicU64>,
}

/// The longest wait for one command's response.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(15);

impl Cdp {
    /// Connect to `ws://<host><path>` and start the reader and writer tasks. Events arrive on the
    /// returned channel, which ends when the connection does.
    pub async fn connect(host: &str, path: &str) -> std::io::Result<(Cdp, mpsc::UnboundedReceiver<Event>)> {
        let mut stream = tokio::net::TcpStream::connect(host).await?;
        stream.set_nodelay(true).ok();
        ws::client_handshake(&mut stream, host, path).await?;
        let (r, w) = stream.into_split();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(u8, Vec<u8>)>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        tokio::spawn(async move {
            let mut writer = FrameWriter::new(w, true);
            while let Some((op, payload)) = out_rx.recv().await {
                if writer.send(op, &payload).await.is_err() {
                    break;
                }
            }
        });
        let reader_pending = pending.clone();
        let pong = out_tx.clone();
        tokio::spawn(async move {
            let mut reader = FrameReader::new(r);
            loop {
                match reader.next().await {
                    Ok(Incoming::Text(text)) => dispatch(&text, &reader_pending, &ev_tx),
                    Ok(Incoming::Ping(p)) => {
                        let _ = pong.send((ws::OP_PONG, p));
                    }
                    Ok(Incoming::Binary(_)) | Ok(Incoming::Pong) => {}
                    Ok(Incoming::Close) | Err(_) => break,
                }
            }
            // Callers still waiting get an error (their senders are dropped).
            reader_pending.lock().unwrap().clear();
        });
        Ok((Cdp { out: out_tx, pending, next_id: Arc::new(AtomicU64::new(1)) }, ev_rx))
    }

    fn message(&self, session: Option<&str>, method: &str, params: Value) -> (u64, String) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        (id, msg.to_string())
    }

    /// Send a command and wait for its result (or its error message).
    pub async fn call(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value, String> {
        let (id, text) = self.message(session, method, params);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        if self.out.send((ws::OP_TEXT, text.into_bytes())).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err("the browser connection is closed".into());
        }
        match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("the browser connection closed".into()),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(format!("no answer to {method} within {} s", CALL_TIMEOUT.as_secs()))
            }
        }
    }

    /// Send a command without waiting for its result (it is dropped when it comes).
    pub fn send(&self, session: Option<&str>, method: &str, params: Value) {
        let (_, text) = self.message(session, method, params);
        let _ = self.out.send((ws::OP_TEXT, text.into_bytes()));
    }

    /// Send a close frame.
    pub fn close(&self) {
        let _ = self.out.send((ws::OP_CLOSE, Vec::new()));
    }
}

fn dispatch(text: &str, pending: &Pending, events: &mpsc::UnboundedSender<Event>) {
    let Ok(msg) = serde_json::from_str::<Value>(text) else { return };
    if let Some(id) = msg.get("id").and_then(Value::as_u64) {
        if let Some(tx) = pending.lock().unwrap().remove(&id) {
            let r = match msg.get("error") {
                Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("DevTools error").to_string()),
                None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = tx.send(r);
        }
        return;
    }
    if let Some(method) = msg.get("method").and_then(Value::as_str) {
        let _ = events.send(Event {
            session: msg.get("sessionId").and_then(Value::as_str).map(String::from),
            method: method.to_string(),
            params: msg.get("params").cloned().unwrap_or(Value::Null),
        });
    }
}
