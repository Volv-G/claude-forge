//! A fake DevTools endpoint for the capture flow's tests: a tokio listener speaking the server half of
//! [`super::ws`] and a scripted CDP. Every command it receives is logged; a test script answers the
//! commands it cares about and [`default_reply`] the rest.

use super::ws::{self, FrameReader, FrameWriter, Incoming};
use base64::Engine as _;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// The origin the fake page reports.
pub const ORIGIN: &str = "http://127.0.0.1:7391";
pub const PAGE_SESSION: &str = "S";

/// Messages a script sends back, in order.
#[derive(Default)]
pub struct Out {
    pub msgs: Vec<Value>,
}

impl Out {
    pub fn reply(&mut self, cmd: &Value, result: Value) {
        let mut m = json!({"id": cmd["id"], "result": result});
        if let Some(s) = cmd.get("sessionId") {
            m["sessionId"] = s.clone();
        }
        self.msgs.push(m);
    }
    pub fn event(&mut self, session: Option<&str>, method: &str, params: Value) {
        let mut m = json!({"method": method, "params": params});
        if let Some(s) = session {
            m["sessionId"] = json!(s);
        }
        self.msgs.push(m);
    }
    pub fn paused(&mut self, session: &str, id: &str, url: &str) {
        self.event(
            Some(session),
            "Fetch.requestPaused",
            json!({"requestId": id, "request": {"url": url, "headers": {"Accept": "*/*", "authorization": "old"}}, "resourceType": "Script"}),
        );
    }
    pub fn load(&mut self) {
        self.event(Some(PAGE_SESSION), "Page.loadEventFired", json!({"timestamp": 1.0}));
    }
}

/// A test script: return true when it handled the command (wrote its reply into `Out`).
pub type Script = Box<dyn FnMut(&Value, &mut Out) -> bool + Send>;

pub struct Fake {
    pub host: String,
    pub log: Arc<Mutex<Vec<Value>>>,
}

impl Fake {
    pub async fn start(mut script: Script) -> Fake {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let log = Arc::new(Mutex::new(Vec::new()));
        let log2 = log.clone();
        tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            if ws::server_handshake(&mut stream).await.is_err() {
                return;
            }
            let (r, w) = stream.into_split();
            let mut reader = FrameReader::new(r);
            let mut writer = FrameWriter::new(w, false);
            while let Ok(msg) = reader.next().await {
                let Incoming::Text(text) = msg else {
                    if msg == Incoming::Close {
                        break;
                    }
                    continue;
                };
                let cmd: Value = serde_json::from_str(&text).unwrap();
                log2.lock().unwrap().push(cmd.clone());
                let mut out = Out::default();
                if !script(&cmd, &mut out) {
                    default_reply(&cmd, &mut out);
                }
                for m in out.msgs {
                    if writer.send_text(&m.to_string()).await.is_err() {
                        return;
                    }
                }
            }
        });
        Fake { host, log }
    }

    pub fn commands(&self) -> Vec<Value> {
        self.log.lock().unwrap().clone()
    }

    /// The logged commands with this method (and session, when given).
    pub fn find(&self, method: &str, session: Option<&str>) -> Vec<Value> {
        self.commands().into_iter().filter(|c| c["method"] == method && session.is_none_or(|s| c.get("sessionId").and_then(Value::as_str) == Some(s))).collect()
    }

    /// Index of the first logged command matching method and session.
    pub fn index(&self, method: &str, session: &str) -> Option<usize> {
        self.commands().iter().position(|c| c["method"] == method && c.get("sessionId").and_then(Value::as_str) == Some(session))
    }
}

/// A PNG-looking blob: signature, IHDR with the size, padded to `bytes`.
pub fn png(width: u32, height: u32, bytes: usize) -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend_from_slice(&13u32.to_be_bytes());
    v.extend_from_slice(b"IHDR");
    v.extend_from_slice(&width.to_be_bytes());
    v.extend_from_slice(&height.to_be_bytes());
    v.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    v.resize(bytes.max(v.len()), 0);
    v
}

pub fn png_b64(width: u32, height: u32, bytes: usize) -> String {
    base64::engine::general_purpose::STANDARD.encode(png(width, height, bytes))
}

/// The size of the image a `Page.captureScreenshot` command asks for (clip × scale).
pub fn clip_pixels(cmd: &Value) -> (u32, u32, f64) {
    let c = &cmd["params"]["clip"];
    let s = c["scale"].as_f64().unwrap_or(1.0);
    ((c["width"].as_f64().unwrap() * s).round() as u32, (c["height"].as_f64().unwrap() * s).round() as u32, s)
}

/// The function name of a `Runtime.callFunctionOn` command (`forgeExists`, `forgeBox`, …).
pub fn function_name(cmd: &Value) -> String {
    let f = cmd["params"]["functionDeclaration"].as_str().unwrap_or("");
    f.trim_start_matches("function ").split('(').next().unwrap_or("").trim().to_string()
}

/// The answers of a well-behaved page at [`ORIGIN`].
pub fn default_reply(cmd: &Value, out: &mut Out) {
    let method = cmd["method"].as_str().unwrap_or("");
    match method {
        "Target.createTarget" => out.reply(cmd, json!({"targetId": "page-1"})),
        "Target.getTargets" => out.reply(cmd, json!({"targetInfos": [{"targetId": "page-1", "type": "page"}, {"targetId": "initial", "type": "page"}]})),
        "Target.attachToTarget" => out.reply(cmd, json!({"sessionId": PAGE_SESSION})),
        "Page.navigate" => {
            out.reply(cmd, json!({"frameId": "f1"}));
            out.load();
        }
        "Runtime.evaluate" => out.reply(cmd, json!({"result": {"type": "object", "objectId": "global"}})),
        "Runtime.callFunctionOn" => {
            let value = match function_name(cmd).as_str() {
                "forgeOrigin" => json!(ORIGIN),
                "forgeHref" => json!(format!("{ORIGIN}/#/runs/r-1?exec=a")),
                "forgeExists" | "forgeAct" => json!(true),
                "forgeHide" => Value::Null,
                "forgeBox" => json!({"x": 10.0, "y": 20.0, "width": 300.0, "height": 120.0}),
                "forgeSize" => json!({"width": 1280, "height": 3000}),
                _ => Value::Null,
            };
            out.reply(cmd, json!({"result": {"type": "object", "value": value}}));
        }
        "Page.captureScreenshot" => {
            let (w, h, _) = clip_pixels(cmd);
            out.reply(cmd, json!({"data": png_b64(w, h, 2000)}));
        }
        _ => out.reply(cmd, json!({})),
    }
}
