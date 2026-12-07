use super::policy::{build_url, check_path, decide, report_url, Decision, Origin};
use super::ws::{self, FrameReader, FrameWriter, Incoming};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// ---- policy ----

#[test]
fn routes_are_accepted() {
    let o = Origin::loopback(7391);
    assert_eq!(build_url(&o, "#/runs/x").unwrap(), "http://127.0.0.1:7391/#/runs/x");
    assert_eq!(build_url(&o, "/api/health").unwrap(), "http://127.0.0.1:7391/api/health");
    assert_eq!(build_url(&o, "/p/abc?x=1#y").unwrap(), "http://127.0.0.1:7391/p/abc?x=1#y");
    assert_eq!(build_url(&o, "#/runs/r-1?exec=code%232").unwrap(), "http://127.0.0.1:7391/#/runs/r-1?exec=code%232");
}

#[test]
fn bad_routes_are_refused() {
    let o = Origin::loopback(7391);
    for bad in [
        "//evil.com",
        "//evil.com/x",
        "/\\evil",
        "http://evil.com/",
        "javascript:alert(1)",
        "file:///c:/",
        "/a b",
        "/a\tb",
        "/a\nb",
        "/a\u{7}b",
        "",
        "evil.com",
        "@evil.com",
    ] {
        assert!(build_url(&o, bad).is_err(), "{bad:?} should be refused");
    }
    assert!(check_path(&format!("/{}", "a".repeat(2000))).is_err());
}

#[test]
fn origin_parsing() {
    assert_eq!(Origin::of_url("http://127.0.0.1:80/x"), Some(Origin::loopback(80)));
    assert_eq!(Origin::of_url("http://127.0.0.1/x"), Some(Origin::loopback(80)));
    assert_eq!(Origin::of_url("HTTP://127.0.0.1:5/"), Some(Origin::loopback(5)));
    assert_eq!(Origin::of_url("https://Example.com/a").unwrap().to_string(), "https://example.com:443");
    assert_eq!(Origin::of_url("http://[::1]:9/").unwrap().host, "[::1]");
    assert!(Origin::of_url("http://user@127.0.0.1:5/").is_none());
    assert!(Origin::of_url("file:///c:/x").is_none());
    assert!(Origin::of_url("data:text/html,x").is_none());
    assert!(Origin::of_url("ws://127.0.0.1:5/").is_none());
    assert!(Origin::of_url("http://127.0.0.1:99999/").is_none());
    assert!(Origin::of_url("http:///x").is_none());
}

#[test]
fn decide_allows_the_exact_origin_only() {
    let o = Origin::loopback(7391);
    assert_eq!(decide("http://127.0.0.1:7391/api/runs", &o), Decision::Allow);
    assert_eq!(decide("http://127.0.0.1:7391", &o), Decision::Allow);
    assert_eq!(decide("http://127.0.0.1:7392/", &o), Decision::Block);
    assert_eq!(decide("http://localhost:7391/", &o), Decision::Block);
    assert_eq!(decide("https://127.0.0.1:7391/", &o), Decision::Block);
    assert_eq!(decide("https://example.com/track.js", &o), Decision::Block);
    assert_eq!(decide("file:///c:/windows", &o), Decision::Block);
    assert_eq!(decide("ws://127.0.0.1:7391/", &o), Decision::Block);
    assert_eq!(decide("http://127.0.0.1:7391@evil.com/", &o), Decision::Block);
    // Browsers read `\` as `/`: the host is ours, never `evil.com`.
    assert_eq!(decide("http://127.0.0.1:7391\\@evil.com/", &o), Decision::Allow);
}

#[test]
fn report_url_strips_the_query() {
    assert_eq!(report_url("https://example.com/a.js?token=1", false), "https://example.com/a.js");
    assert_eq!(report_url("http://127.0.0.1:1/#/runs/x?exec=a", true), "http://127.0.0.1:1/#/runs/x");
    assert_eq!(report_url("http://127.0.0.1:1/x#frag", false), "http://127.0.0.1:1/x");
    assert!(report_url(&format!("http://a/{}", "x".repeat(400)), false).chars().count() <= 301);
}

// ---- ws ----

#[test]
fn sha1_test_vectors() {
    assert_eq!(hex(&ws::sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    assert_eq!(hex(&ws::sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(hex(&ws::sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
    assert_eq!(hex(&ws::sha1(&vec![b'a'; 1_000_000])), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    // RFC 6455's example.
    assert_eq!(ws::accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
}

#[tokio::test]
async fn handshake_and_frames_round_trip() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let path = ws::server_handshake(&mut s).await.unwrap();
        let (r, w) = s.into_split();
        let mut r = FrameReader::new(r);
        let mut w = FrameWriter::new(w, false);
        // Echo text; answer a ping; then send fragmented + large + a ping, and close.
        let got = r.next().await.unwrap();
        w.send_text(&format!(
            "{path}|{}",
            match got {
                Incoming::Text(t) => t,
                other => format!("{other:?}"),
            }
        ))
        .await
        .unwrap();
        let big = "x".repeat(70_000); // 64-bit length
        w.send_text(&big).await.unwrap();
        let mid = "y".repeat(300); // 16-bit length
        w.send_text(&mid).await.unwrap();
        w.send_raw(&ws::encode_frame_fin(ws::OP_TEXT, b"frag", false, false)).await.unwrap();
        w.send_raw(&ws::encode_frame(ws::OP_PING, b"p", false)).await.unwrap(); // control inside a fragmented message
        w.send_raw(&ws::encode_frame_fin(ws::OP_CONT, b"ment", false, false)).await.unwrap();
        w.send_raw(&ws::encode_frame_fin(ws::OP_CONT, b"ed", false, true)).await.unwrap();
        // The client's pong.
        assert_eq!(r.next().await.unwrap(), Incoming::Pong);
        w.send(ws::OP_CLOSE, &[]).await.unwrap();
    });
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    ws::client_handshake(&mut stream, &addr.to_string(), "/devtools/browser/abc").await.unwrap();
    let (r, w) = stream.into_split();
    let mut r = FrameReader::new(r);
    let mut w = FrameWriter::new(w, true);
    w.send_text("hello").await.unwrap();
    assert_eq!(r.next().await.unwrap(), Incoming::Text("/devtools/browser/abc|hello".into()));
    assert_eq!(r.next().await.unwrap(), Incoming::Text("x".repeat(70_000)));
    assert_eq!(r.next().await.unwrap(), Incoming::Text("y".repeat(300)));
    assert_eq!(r.next().await.unwrap(), Incoming::Ping(b"p".to_vec()));
    w.send(ws::OP_PONG, b"p").await.unwrap();
    assert_eq!(r.next().await.unwrap(), Incoming::Text("fragmented".into()));
    assert_eq!(r.next().await.unwrap(), Incoming::Close);
    server.await.unwrap();
}

#[test]
fn client_frames_are_masked() {
    let f = ws::encode_frame(ws::OP_TEXT, b"abc", true);
    assert_eq!(f[0], 0x81);
    assert_eq!(f[1], 0x80 | 3);
    let key = &f[2..6];
    let unmasked: Vec<u8> = f[6..].iter().enumerate().map(|(i, b)| b ^ key[i % 4]).collect();
    assert_eq!(unmasked, b"abc");
    let s = ws::encode_frame(ws::OP_TEXT, b"abc", false);
    assert_eq!(s, vec![0x81, 3, b'a', b'b', b'c']);
}

#[tokio::test]
async fn oversized_frames_are_refused() {
    let frame = ws::encode_frame(ws::OP_TEXT, &vec![b'a'; 2000], false);
    let mut r = FrameReader::with_max(&frame[..], 1000);
    assert!(r.next().await.unwrap_err().to_string().contains("larger than"));
}

#[tokio::test]
async fn a_refused_upgrade_is_an_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut s, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = s.read(&mut buf).await;
        let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await;
    });
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let err = ws::client_handshake(&mut stream, &addr.to_string(), "/x").await.unwrap_err();
    assert!(err.to_string().contains("refused"), "{err}");
}

// ---- options, sizes, scales ----

use super::fake::{self, Fake, Out};
use super::{
    agent_scale_for, browser, capture_on, crop_clip, next_scale, png_size, Action, AgentImageLimits, CaptureConfig, CaptureError, CaptureOptions,
    CaptureRequest, Phase,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[test]
fn options_defaults_and_ranges() {
    let o = CaptureOptions::parse(&json!({}), 1600).unwrap();
    assert_eq!((o.width, o.height, o.scale, o.max_height, o.full_page), (1280, 800, 1.0, 1600, false));
    assert_eq!((o.wait_timeout_ms, o.settle_ms), (10_000, 500));
    assert_eq!(CaptureOptions::parse(&json!({}), 4000).unwrap().max_height, 4000);
    let o = CaptureOptions::parse(
        &json!({"width": 800, "scale": 2, "wait_for": ".x", "actions": [{"click": "button", "text": "Graph"}, {"scroll_into_view": ".t", "optional": true}],
                "hide": [".side-pane"], "crop": {"selector": ".a", "text": "Roles", "padding": 8}, "full_page": true, "max_height": 2000}),
        1600,
    )
    .unwrap();
    assert_eq!(o.actions[0], Action::Click { selector: "button".into(), text: Some("Graph".into()), optional: false });
    assert_eq!(o.actions[1], Action::ScrollIntoView { selector: ".t".into(), text: None, optional: true });
    assert_eq!(o.crop.as_ref().unwrap().padding, 8);
    assert_eq!(CaptureOptions::parse(&json!({"crop": ".b"}), 1600).unwrap().crop.unwrap().selector, ".b");
    for (bad, field) in [
        (json!({"width": 100}), "width"),
        (json!({"height": 9000}), "height"),
        (json!({"scale": 5}), "scale"),
        (json!({"wait_timeout_ms": 60000}), "wait_timeout_ms"),
        (json!({"settle_ms": -1}), "settle_ms"),
        (json!({"max_height": 9000}), "max_height"),
        (json!({"wait_for": ""}), "wait_for"),
        (json!({"wait_for": "a".repeat(501)}), "wait_for"),
        (json!({"actions": [{"click": "a", "scroll_into_view": "b"}]}), "actions[0]"),
        (json!({"actions": [{"hover": "a"}]}), "actions[0]"),
        (json!({"actions": [{"click": "a"}, {"click": "a"}, {"click": "a"}, {"click": "a"}, {"click": "a"}, {"click": "a"}]}), "actions"),
        (json!({"hide": "x"}), "hide"),
        (json!({"crop": {"selector": ".a", "padding": 500}}), "crop.padding"),
        (json!({"crop": 3}), "crop"),
        (json!({"full_page": "yes"}), "full_page"),
    ] {
        let err = CaptureOptions::parse(&bad, 1600).unwrap_err();
        assert!(err.contains(field), "{bad}: {err}");
    }
}

#[test]
fn png_size_reads_ihdr() {
    assert_eq!(png_size(&fake::png(640, 480, 100)), Some((640, 480)));
    assert_eq!(png_size(b"GIF89a....................."), None);
    assert_eq!(png_size(&fake::png(0, 10, 100)), None);
    assert_eq!(png_size(&[0x89]), None);
}

#[test]
fn scale_math() {
    // Fits: no retry.
    assert_eq!(next_scale(1.0, 100_000, 1000, 409_600, 4096), None);
    // 600 KB: sqrt(400/600) * 0.9.
    let s = next_scale(1.0, 614_400, 1000, 409_600, 4096).unwrap();
    assert!((s - (409_600f64 / 614_400.0).sqrt() * 0.9).abs() < 1e-9, "{s}");
    // Too long a side: by the long side.
    let s = next_scale(1.0, 1000, 8192, 409_600, 4096).unwrap();
    assert!((s - 0.45).abs() < 1e-9);
    // The floor.
    assert_eq!(next_scale(0.3, 10_000_000, 1000, 409_600, 4096), Some(0.25));
    assert_eq!(next_scale(0.25, 10_000_000, 1000, 409_600, 4096), None);
    // The agent's copy.
    let lim = AgentImageLimits::default();
    assert_eq!(agent_scale_for(1.0, 1280, 800, 100_000, &lim), None);
    let s = agent_scale_for(1.0, 1280, 1600, 100_000, &lim).unwrap();
    assert!(1280.0 * s * 1600.0 * s <= 1_150_000.0);
    let s = agent_scale_for(2.0, 2560, 1000, 100_000, &lim).unwrap();
    assert!(2560.0 * s / 2.0 <= 1568.0);
    let s = agent_scale_for(1.0, 1000, 800, 800_000, &lim).unwrap();
    assert!(s < 0.7);
}

#[test]
fn crop_clip_pads_clamps_and_caps() {
    let c = crop_clip(10.0, 5.0, 100.0, 50.0, 8.0, 1600.0);
    assert_eq!((c.x, c.y, c.width, c.height), (2.0, 0.0, 116.0, 63.0));
    let c = crop_clip(0.0, 100.0, 10.0, 5000.0, 0.0, 1600.0);
    assert_eq!(c.height, 1600.0);
}

#[test]
fn browser_discovery_order_and_message() {
    let list = vec![PathBuf::from("/a/edge"), PathBuf::from("/b/chrome")];
    assert_eq!(browser::discover(None, &list, |p| p == Path::new("/b/chrome")).unwrap(), PathBuf::from("/b/chrome"));
    assert_eq!(browser::discover(None, &list, |_| true).unwrap(), PathBuf::from("/a/edge"));
    let configured = PathBuf::from("/c/mine");
    assert_eq!(browser::discover(Some(&configured), &list, |_| true).unwrap(), configured);
    match browser::discover(Some(&configured), &list, |p| p != configured.as_path()) {
        Err(CaptureError::NoBrowser(m)) => assert!(m.contains("/c/mine") || m.contains("mine"), "{m}"),
        other => panic!("{other:?}"),
    }
    match browser::discover(None, &list, |_| false) {
        Err(CaptureError::NoBrowser(m)) => {
            assert!(m.contains("Microsoft Edge") && m.contains("--browser") && m.contains("FORGE_BROWSER"), "{m}")
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn version_and_user_agent() {
    assert_eq!(browser::parse_major("131.0.2903.70", true), Some(131));
    assert_eq!(browser::parse_major("131.0.2903", true), None);
    assert_eq!(browser::parse_major("Locales", true), None);
    assert_eq!(browser::parse_major("131.0.6778.85", false), Some(131));
    assert_eq!(browser::parse_major("Chromium", false), None);
    let ua = browser::user_agent(131, "abc123");
    assert!(ua.contains("Chrome/131.0.0.0") && ua.ends_with(" ForgeCapture/abc123"), "{ua}");
}

// ---- the flow against the fake DevTools endpoint ----

const TOKEN: &str = "Bearer forge_cap_test";

fn request(options: Value) -> CaptureRequest {
    let mut o = options;
    if o.get("settle_ms").is_none() {
        o["settle_ms"] = json!(0);
    }
    CaptureRequest {
        url: format!("{}/#/runs/r-1", fake::ORIGIN),
        allowed_origin: Origin::loopback(7391),
        origin_headers: vec![("Authorization".into(), TOKEN.into())],
        marker_nonce: "n1".into(),
        options: CaptureOptions::parse(&o, 1600).unwrap(),
        agent_copy: false,
        profile_parent: std::env::temp_dir(),
    }
}

fn config() -> CaptureConfig {
    CaptureConfig { capture_timeout: std::time::Duration::from_secs(10), ..CaptureConfig::default() }
}

async fn run(script: fake::Script, req: CaptureRequest, cfg: CaptureConfig) -> (Fake, Result<super::CaptureResult, CaptureError>) {
    let f = Fake::start(script).await;
    let r = capture_on(&f.host, "/devtools/browser/x", &req, &cfg).await;
    (f, r)
}

fn header(cmd: &Value, name: &str) -> Option<String> {
    cmd["params"]["headers"]
        .as_array()?
        .iter()
        .find(|h| h["name"].as_str().unwrap().eq_ignore_ascii_case(name))
        .map(|h| h["value"].as_str().unwrap().to_string())
}

fn by_request(f: &Fake, method: &str, id: &str) -> Option<Value> {
    f.find(method, None).into_iter().find(|c| c["params"]["requestId"] == id)
}

#[tokio::test]
async fn a_plain_capture_sets_up_interception_before_navigating() {
    let (f, r) = run(Box::new(|_, _| false), request(json!({})), config()).await;
    let r = r.unwrap();
    assert_eq!((r.width, r.height), (1280, 800));
    assert_eq!(r.final_url, "http://127.0.0.1:7391/#/runs/r-1");
    assert!(r.blocked.is_empty() && r.agent_png.is_none());
    let fetch = f.index("Fetch.enable", fake::PAGE_SESSION).unwrap();
    let attach = f.index("Target.setAutoAttach", fake::PAGE_SESSION).unwrap();
    let nav = f.index("Page.navigate", fake::PAGE_SESSION).unwrap();
    assert!(fetch < nav && attach < nav);
    assert_eq!(f.find("Fetch.enable", None)[0]["params"]["patterns"][0]["urlPattern"], "*");
    assert_eq!(f.find("Target.setAutoAttach", None)[0]["params"], json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}));
    assert_eq!(f.find("Browser.setDownloadBehavior", None)[0]["params"]["behavior"], "deny");
    assert_eq!(f.find("Target.setDiscoverTargets", None).len(), 1);
    assert_eq!(f.find("Network.setBypassServiceWorker", Some(fake::PAGE_SESSION))[0]["params"]["bypass"], true);
    // Options travel as JSON arguments, never inside the function text.
    for c in f.find("Runtime.callFunctionOn", None) {
        assert!(c["params"]["functionDeclaration"].as_str().unwrap().starts_with("function forge"));
    }
}

#[tokio::test]
async fn external_requests_are_blocked_and_forge_requests_carry_the_token() {
    let script: fake::Script = Box::new(|cmd, out: &mut Out| {
        if cmd["method"] == "Page.navigate" {
            out.reply(cmd, json!({"frameId": "f1"}));
            out.paused(fake::PAGE_SESSION, "r1", "http://127.0.0.1:7391/#/runs/r-1");
            out.paused(fake::PAGE_SESSION, "r2", "http://127.0.0.1:7391/assets/index.js");
            out.paused(fake::PAGE_SESSION, "r3", "https://example.com/track.js?user=1");
            out.paused(fake::PAGE_SESSION, "r4", "http://127.0.0.1:7392/other-service");
            out.load();
            return true;
        }
        false
    });
    let (f, r) = run(script, request(json!({})), config()).await;
    let r = r.unwrap();
    assert_eq!(r.blocked, vec!["https://example.com/track.js", "http://127.0.0.1:7392/other-service"]);
    for id in ["r1", "r2"] {
        let c = by_request(&f, "Fetch.continueRequest", id).unwrap_or_else(|| panic!("{id} continued"));
        assert_eq!(header(&c, "Authorization").as_deref(), Some(TOKEN));
        // The page's own Authorization header is replaced, not duplicated.
        assert_eq!(c["params"]["headers"].as_array().unwrap().iter().filter(|h| h["name"].as_str().unwrap().eq_ignore_ascii_case("authorization")).count(), 1);
        assert_eq!(header(&c, "Accept").as_deref(), Some("*/*"));
    }
    for id in ["r3", "r4"] {
        let c = by_request(&f, "Fetch.failRequest", id).unwrap_or_else(|| panic!("{id} failed"));
        assert_eq!(c["params"]["errorReason"], "BlockedByClient");
        assert!(by_request(&f, "Fetch.continueRequest", id).is_none());
    }
}

#[tokio::test]
async fn instance_captures_add_no_headers() {
    let script: fake::Script = Box::new(|cmd, out: &mut Out| {
        if cmd["method"] == "Page.navigate" {
            out.reply(cmd, json!({"frameId": "f1"}));
            out.paused(fake::PAGE_SESSION, "r1", "http://127.0.0.1:7391/login");
            out.load();
            return true;
        }
        false
    });
    let mut req = request(json!({}));
    req.origin_headers.clear();
    let (f, r) = run(script, req, config()).await;
    r.unwrap();
    let c = by_request(&f, "Fetch.continueRequest", "r1").unwrap();
    assert!(c["params"].get("headers").is_none());
}

#[tokio::test]
async fn child_targets_are_intercepted_before_they_run() {
    let mut started = 0;
    let script: fake::Script = Box::new(move |cmd, out: &mut Out| match cmd["method"].as_str().unwrap() {
        "Page.navigate" => {
            out.reply(cmd, json!({"frameId": "f1"}));
            for (sess, kind) in [("C1", "iframe"), ("C2", "worker")] {
                out.event(
                        Some(fake::PAGE_SESSION),
                        "Target.attachedToTarget",
                        json!({"sessionId": sess, "targetInfo": {"targetId": format!("t-{sess}"), "type": kind, "url": "http://127.0.0.1:7391/p/x"}, "waitingForDebugger": true}),
                    );
            }
            true
        }
        "Runtime.runIfWaitingForDebugger" => {
            let sess = cmd["sessionId"].as_str().unwrap().to_string();
            out.reply(cmd, json!({}));
            out.paused(&sess, &format!("{sess}-forge"), "http://127.0.0.1:7391/api/runs");
            out.paused(&sess, &format!("{sess}-ext"), "http://example.invalid/pixel.png");
            started += 1;
            if started == 2 {
                out.load();
            }
            true
        }
        _ => false,
    });
    let (f, r) = run(script, request(json!({})), config()).await;
    let r = r.unwrap();
    assert_eq!(r.blocked, vec!["http://example.invalid/pixel.png"]);
    for sess in ["C1", "C2"] {
        let run_at = f.index("Runtime.runIfWaitingForDebugger", sess).unwrap();
        assert!(f.index("Fetch.enable", sess).unwrap() < run_at, "{sess}: Fetch.enable before run");
        assert!(f.index("Target.setAutoAttach", sess).unwrap() < run_at, "{sess}: setAutoAttach before run");
        let c = f.find("Fetch.continueRequest", Some(sess));
        assert_eq!(c.len(), 1);
        assert_eq!(header(&c[0], "Authorization").as_deref(), Some(TOKEN));
        let b = f.find("Fetch.failRequest", Some(sess));
        assert_eq!(b.len(), 1);
        assert_eq!(b[0]["params"]["requestId"], format!("{sess}-ext"));
    }
}

fn attach_on_navigate(kind: &'static str) -> fake::Script {
    Box::new(move |cmd, out: &mut Out| {
        if cmd["method"] == "Page.navigate" {
            out.reply(cmd, json!({"frameId": "f1"}));
            out.event(
                Some(fake::PAGE_SESSION),
                "Target.attachedToTarget",
                json!({"sessionId": "C9", "targetInfo": {"targetId": "t-9", "type": kind, "url": "http://127.0.0.1:7391/sw.js"}, "waitingForDebugger": true}),
            );
            out.load();
            return true;
        }
        false
    })
}

#[tokio::test]
async fn service_workers_are_closed_and_reported() {
    let (f, r) = run(attach_on_navigate("service_worker"), request(json!({})), config()).await;
    let r = r.unwrap();
    assert_eq!(r.closed_targets, vec!["service_worker http://127.0.0.1:7391/sw.js"]);
    assert_eq!(f.find("Target.closeTarget", None)[0]["params"]["targetId"], "t-9");
    assert!(f.index("Runtime.runIfWaitingForDebugger", "C9").is_none());
}

#[tokio::test]
async fn unknown_target_types_fail_the_capture() {
    let (f, r) = run(attach_on_navigate("auction_worklet"), request(json!({})), config()).await;
    match r {
        Err(CaptureError::Policy { what, partial }) => {
            assert!(what.contains("auction_worklet"), "{what}");
            assert_eq!(partial.closed_targets.len(), 1);
        }
        other => panic!("{other:?}"),
    }
    // The close is sent just before the failure is recorded; give the fake a moment to log it.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(f.find("Target.closeTarget", None).len(), 1);
}

#[tokio::test]
async fn popups_are_closed() {
    let script: fake::Script = Box::new(|cmd, out: &mut Out| {
        if cmd["method"] == "Page.navigate" {
            out.reply(cmd, json!({"frameId": "f1"}));
            // Our own page and the initial tab are known; the popup isn't.
            out.event(None, "Target.targetCreated", json!({"targetInfo": {"targetId": "page-1", "type": "page", "url": "about:blank"}}));
            out.event(None, "Target.targetCreated", json!({"targetInfo": {"targetId": "initial", "type": "page", "url": "about:blank"}}));
            out.event(
                None,
                "Target.targetCreated",
                json!({"targetInfo": {"targetId": "popup", "type": "page", "url": "http://127.0.0.1:7391/x?q", "openerId": "page-1"}}),
            );
            // A tab of the browser itself (no opener) is left alone.
            out.event(None, "Target.targetCreated", json!({"targetInfo": {"targetId": "late-tab", "type": "page", "url": "about:blank"}}));
            out.event(None, "Target.targetCreated", json!({"targetInfo": {"targetId": "w", "type": "worker", "url": "http://127.0.0.1:7391/w.js"}}));
            out.load();
            return true;
        }
        false
    });
    let (f, r) = run(script, request(json!({})), config()).await;
    let r = r.unwrap();
    assert_eq!(r.closed_targets, vec!["page http://127.0.0.1:7391/x"]);
    let closed: Vec<Value> = f.find("Target.closeTarget", None).iter().map(|c| c["params"]["targetId"].clone()).collect();
    assert_eq!(closed, vec![json!("popup")]);
}

#[tokio::test]
async fn a_websocket_to_another_origin_fails_the_capture() {
    let script: fake::Script = Box::new(|cmd, out: &mut Out| {
        if cmd["method"] == "Page.navigate" {
            out.reply(cmd, json!({"frameId": "f1"}));
            out.event(Some(fake::PAGE_SESSION), "Network.webSocketCreated", json!({"requestId": "w1", "url": "ws://127.0.0.1:7391/same"}));
            out.event(Some(fake::PAGE_SESSION), "Network.webSocketCreated", json!({"requestId": "w2", "url": "ws://127.0.0.1:9999/other"}));
            out.load();
            return true;
        }
        false
    });
    let (_f, r) = run(script, request(json!({})), config()).await;
    match r {
        Err(CaptureError::Policy { what, .. }) => assert!(what.contains("WebSocket to http://127.0.0.1:9999"), "{what}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_redirect_to_an_external_host_is_blocked() {
    let script: fake::Script = Box::new(|cmd, out: &mut Out| {
        if cmd["method"] == "Page.navigate" {
            out.reply(cmd, json!({"frameId": "f1"}));
            out.paused(fake::PAGE_SESSION, "r1", "http://127.0.0.1:7391/login");
            // The 302 pauses again as a new request.
            out.paused(fake::PAGE_SESSION, "r1-redirect", "https://evil.example/landing");
            out.load();
            return true;
        }
        false
    });
    let (f, r) = run(script, request(json!({})), config()).await;
    assert_eq!(r.unwrap().blocked, vec!["https://evil.example/landing"]);
    assert!(by_request(&f, "Fetch.failRequest", "r1-redirect").is_some());
}

#[tokio::test]
async fn leaving_the_origin_fails_the_capture() {
    let script: fake::Script = Box::new(|cmd, out: &mut Out| {
        if fake::function_name(cmd) == "forgeOrigin" {
            out.reply(cmd, json!({"result": {"value": "null"}}));
            return true;
        }
        false
    });
    let (_f, r) = run(script, request(json!({})), config()).await;
    assert!(matches!(r, Err(CaptureError::Policy { ref what, .. }) if what.contains("left the allowed origin")), "{r:?}");
}

#[tokio::test]
async fn wait_for_times_out_with_partial_results() {
    let script: fake::Script = Box::new(|cmd, out: &mut Out| {
        if cmd["method"] == "Page.navigate" {
            out.reply(cmd, json!({"frameId": "f1"}));
            out.paused(fake::PAGE_SESSION, "r1", "https://cdn.example/app.js");
            out.load();
            return true;
        }
        if fake::function_name(cmd) == "forgeExists" {
            out.reply(cmd, json!({"result": {"value": false}}));
            return true;
        }
        false
    });
    let (_f, r) = run(script, request(json!({"wait_for": ".never", "wait_timeout_ms": 300})), config()).await;
    match r {
        Err(CaptureError::WaitFor { selector, ms, partial }) => {
            assert_eq!((selector.as_str(), ms), (".never", 300));
            assert_eq!(partial.blocked, vec!["https://cdn.example/app.js"]);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_navigation_error_is_reported() {
    let script: fake::Script = Box::new(|cmd, out: &mut Out| {
        if cmd["method"] == "Page.navigate" {
            out.reply(cmd, json!({"frameId": "f1", "errorText": "net::ERR_CONNECTION_REFUSED"}));
            return true;
        }
        false
    });
    let (_f, r) = run(script, request(json!({})), config()).await;
    assert!(matches!(r, Err(CaptureError::Navigation { ref error, .. }) if error.contains("REFUSED")), "{r:?}");
}

#[tokio::test]
async fn the_overall_timeout_reports_its_phase() {
    let script: fake::Script = Box::new(|cmd, out: &mut Out| {
        if cmd["method"] == "Page.navigate" {
            out.reply(cmd, json!({"frameId": "f1"})); // no load event, ever
            return true;
        }
        false
    });
    let cfg = CaptureConfig { capture_timeout: std::time::Duration::from_millis(500), ..CaptureConfig::default() };
    let (_f, r) = run(script, request(json!({})), cfg).await;
    match r {
        Err(e @ CaptureError::Timeout { phase: Phase::Navigate, .. }) => assert_eq!(e.to_string(), "screenshot timed out while loading the page"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn crop_hide_and_actions_use_the_fixed_functions() {
    let (f, r) = run(
        Box::new(|_, _| false),
        request(
            json!({"crop": {"selector": ".card", "text": "Roles", "padding": 8}, "hide": [".side-pane"], "actions": [{"click": "button", "text": "Graph"}]}),
        ),
        config(),
    )
    .await;
    let r = r.unwrap();
    // forgeBox: 10,20 300x120, padded by 8.
    assert_eq!((r.width, r.height), (316, 136));
    let calls = f.find("Runtime.callFunctionOn", None);
    let args = |name: &str| calls.iter().find(|c| fake::function_name(c) == name).map(|c| c["params"]["arguments"][0]["value"].clone()).unwrap();
    assert_eq!(args("forgeBox"), json!({"selector": ".card", "text": "Roles"}));
    assert_eq!(args("forgeHide"), json!({"selectors": [".side-pane"]}));
    assert_eq!(args("forgeAct"), json!({"action": "click", "selector": "button", "text": "Graph"}));
    let shot = &f.find("Page.captureScreenshot", None)[0]["params"];
    assert_eq!(shot["clip"], json!({"x": 2.0, "y": 12.0, "width": 316.0, "height": 136.0, "scale": 1.0}));
    assert_eq!(shot["captureBeyondViewport"], true);
}

#[tokio::test]
async fn an_action_without_a_match_is_an_error() {
    let script: fake::Script = Box::new(|cmd, out: &mut Out| {
        if fake::function_name(cmd) == "forgeAct" {
            out.reply(cmd, json!({"result": {"value": false}}));
            return true;
        }
        false
    });
    let (_f, r) = run(script, request(json!({"actions": [{"click": "button", "text": "Nope"}]})), config()).await;
    assert!(matches!(r, Err(CaptureError::Invalid(ref m)) if m.contains("Nope")), "{r:?}");
}

#[tokio::test]
async fn oversized_captures_are_retaken_smaller() {
    let mut n = 0;
    let script: fake::Script = Box::new(move |cmd, out: &mut Out| {
        if cmd["method"] == "Page.captureScreenshot" {
            n += 1;
            let (w, h, _) = fake::clip_pixels(cmd);
            out.reply(cmd, json!({"data": fake::png_b64(w, h, if n == 1 { 600 * 1024 } else { 100 * 1024 })}));
            return true;
        }
        false
    });
    let (f, r) = run(script, request(json!({})), config()).await;
    let r = r.unwrap();
    let shots = f.find("Page.captureScreenshot", None);
    assert_eq!(shots.len(), 2);
    let s = shots[1]["params"]["clip"]["scale"].as_f64().unwrap();
    assert!((s - (400f64 / 600.0).sqrt() * 0.9).abs() < 1e-6, "{s}");
    assert_eq!(r.png.len(), 100 * 1024);
    assert!((r.scale_used - s).abs() < 1e-9);
}

#[tokio::test]
async fn too_large_even_at_the_floor_fails() {
    let script: fake::Script = Box::new(|cmd, out: &mut Out| {
        if cmd["method"] == "Page.captureScreenshot" {
            out.reply(cmd, json!({"data": fake::png_b64(100, 100, 5 * 1024 * 1024)}));
            return true;
        }
        false
    });
    let (_f, r) = run(script, request(json!({})), config()).await;
    assert!(matches!(r, Err(CaptureError::TooLarge(ref m)) if m.contains("crop")), "{r:?}");
}

#[tokio::test]
async fn the_agent_copy_fits_what_the_model_sees() {
    let mut req = request(json!({"full_page": true}));
    req.agent_copy = true;
    let (f, r) = run(Box::new(|_, _| false), req, config()).await;
    let r = r.unwrap();
    // Full page: 1280 x min(3000, 1600).
    assert_eq!((r.width, r.height), (1280, 1600));
    let (w, h) = r.agent_size.unwrap();
    assert!(w.max(h) <= 1568 && (w as u64 * h as u64) <= 1_150_000, "{w}x{h}");
    assert!(r.agent_png.is_some());
    assert_eq!(f.find("Page.captureScreenshot", None).len(), 2);
    // A small viewport capture serves both.
    let mut req = request(json!({}));
    req.agent_copy = true;
    let (f, r) = run(Box::new(|_, _| false), req, config()).await;
    assert!(r.unwrap().agent_png.is_none());
    assert_eq!(f.find("Page.captureScreenshot", None).len(), 1);
}

// ---- store ----

use super::store::{valid_shot_file, NewShot, Quotas, ShotScope, ShotStore, ShotTarget};

fn temp_store(tag: &str) -> (PathBuf, ShotStore) {
    let dir = std::env::temp_dir().join(format!("forge-shots-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = ShotStore::new(&dir).with_quotas(Quotas { per_exec_or_turn: 2, per_run: 3, per_day_rest: 2 });
    (dir, store)
}

fn new_shot(exec: Option<&str>, turn: Option<u64>, rest: bool) -> NewShot {
    NewShot {
        by: "test".into(),
        exec_id: exec.map(String::from),
        turn,
        rest,
        target: ShotTarget::Route { route: "#/".into() },
        width: 10,
        height: 10,
        title: Some("  a title  ".into()),
        blocked: vec![],
    }
}

#[test]
fn store_saves_lists_and_serves() {
    let (dir, store) = temp_store("save");
    let scope = ShotScope::Project("p1".into());
    let a = store.save(&scope, new_shot(None, None, true), &fake::png(10, 10, 100)).unwrap();
    let b = store.save(&scope, new_shot(None, None, true), &fake::png(10, 10, 100)).unwrap();
    assert_eq!(a.title.as_deref(), Some("a title"));
    assert_eq!(a.scope, "p1");
    assert_eq!(store.list(&scope, 10).iter().map(|m| m.id.clone()).collect::<Vec<_>>(), vec![b.id.clone(), a.id.clone()]);
    assert_eq!(store.list(&scope, 1).len(), 1);
    assert_eq!(store.get(&scope, &a.id).unwrap().bytes, 100);
    assert!(store.image(&scope, &format!("{}.png", a.id)).is_some());
    assert!(store.image(&scope, "../x.png").is_none());
    assert!(store.image(&ShotScope::Project("p2".into()), &format!("{}.png", a.id)).is_none());
    assert_eq!(store.dir(&ShotScope::Run("r1".into())), dir.join("runs").join("r1").join("shots"));
    assert_eq!(store.dir(&ShotScope::Overseer), dir.join("overseer").join("shots"));
    assert_eq!(ShotScope::parse("run:r1"), ShotScope::Run("r1".into()));
    assert_eq!(ShotScope::parse("_overseer"), ShotScope::Overseer);
    assert_eq!(ShotScope::Run("r1".into()).image_url("x"), "api/runs/r1/screenshots/x.png");
    assert!(valid_shot_file("123e4567-e89b-12d3-a456-426614174000.png").is_some());
    assert!(valid_shot_file("123e4567-e89b-12d3-a456-426614174000.jpg").is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn store_quotas_per_exec_turn_run_and_day() {
    let (dir, store) = temp_store("quota");
    let run = ShotScope::Run("r1".into());
    store.save(&run, new_shot(Some("a"), None, false), b"x").unwrap();
    store.save(&run, new_shot(Some("a"), None, false), b"x").unwrap();
    assert!(store.check_quota(&run, Some("a"), None, false).unwrap_err().contains("per agent turn"));
    assert!(store.check_quota(&run, Some("b"), None, false).is_ok());
    store.save(&run, new_shot(Some("b"), None, false), b"x").unwrap();
    assert!(store.check_quota(&run, Some("c"), None, false).unwrap_err().contains("per run"));

    let chat = ShotScope::Project("p".into());
    store.save(&chat, new_shot(None, Some(7), false), b"x").unwrap();
    store.save(&chat, new_shot(None, Some(7), false), b"x").unwrap();
    assert!(store.check_quota(&chat, None, Some(7), false).unwrap_err().contains("per chat turn"));
    assert!(store.check_quota(&chat, None, Some(8), false).is_ok());
    // Chat shots don't count against the REST day quota, REST shots do.
    assert!(store.check_quota(&chat, None, None, true).is_ok());
    store.save(&chat, new_shot(None, None, true), b"x").unwrap();
    store.save(&chat, new_shot(None, None, true), b"x").unwrap();
    assert!(store.check_quota(&chat, None, None, true).unwrap_err().contains("per project and day"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn store_cleanup_removes_only_profile_dirs() {
    let (dir, store) = temp_store("cleanup");
    let tmp = store.tmp_dir(&ShotScope::Run("r1".into()));
    std::fs::create_dir_all(tmp.join("shot-abc").join("Default")).unwrap();
    std::fs::create_dir_all(tmp.join("keep-me")).unwrap();
    std::fs::write(tmp.join("shot-file"), "a file, not a profile").unwrap();
    let ptmp = store.tmp_dir(&ShotScope::Project("p".into()));
    std::fs::create_dir_all(ptmp.join("shot-1")).unwrap();
    let otmp = store.tmp_dir(&ShotScope::Overseer);
    std::fs::create_dir_all(otmp.join("shot-2")).unwrap();
    // Outside a shots/tmp folder: never touched.
    std::fs::create_dir_all(dir.join("runs").join("r1").join("shot-x")).unwrap();
    assert_eq!(store.cleanup(), 3);
    assert!(!tmp.join("shot-abc").exists() && !ptmp.join("shot-1").exists() && !otmp.join("shot-2").exists());
    assert!(tmp.join("keep-me").exists() && tmp.join("shot-file").exists());
    assert!(dir.join("runs").join("r1").join("shot-x").exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn an_optional_action_without_a_match_is_skipped() {
    let script: fake::Script = Box::new(|cmd, out: &mut Out| {
        if fake::function_name(cmd) == "forgeAct" {
            out.reply(cmd, json!({"result": {"value": false}}));
            return true;
        }
        false
    });
    let (_f, r) = run(script, request(json!({"actions": [{"click": ".q-dialog button", "optional": true}]})), config()).await;
    assert!(r.is_ok(), "{r:?}");
    assert!(CaptureOptions::parse(&json!({"actions": [{"click": "a", "optional": "yes"}]}), 1600).unwrap_err().contains("optional"));
}
