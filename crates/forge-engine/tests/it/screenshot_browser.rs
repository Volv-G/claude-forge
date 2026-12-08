//! The capture flow against a real Edge/Chrome (docs/screenshots.md). Ignored by default and gated:
//! run it with `FORGE_TEST_BROWSER=1 cargo test -p forge-engine --test it screenshot_browser -- --ignored`.
//! Needs no network: every external request of the page is meant to be blocked.

use forge_engine::screenshot::browser;
use forge_engine::screenshot::policy::{build_url, Origin};
use forge_engine::screenshot::{BrowserCapturer, CaptureConfig, CaptureOptions, CaptureRequest, Capturer};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A tiny HTTP server: serves the test page and records (path, user agent) of every request.
async fn serve(other_port: u16) -> (u16, Arc<Mutex<Vec<(String, String)>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else { return };
            let seen = seen2.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16 * 1024];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/").to_string();
                let ua = head.lines().find_map(|l| l.strip_prefix("User-Agent: ").or_else(|| l.strip_prefix("user-agent: "))).unwrap_or("").to_string();
                seen.lock().unwrap().push((path.clone(), ua));
                let (ctype, body) = match path.as_str() {
                    "/" => (
                        "text/html",
                        format!(
                            r#"<!doctype html><html><body style="margin:0">
<div id="box" style="width:300px;height:100px;background:#c33;color:#fff">capture me</div>
<img src="http://example.invalid/x.png">
<iframe sandbox srcdoc="<img src='http://example.invalid/in-iframe.png'>"></iframe>
<script>
fetch('http://127.0.0.1:{other_port}/').catch(() => {{}});
new Worker('/worker.js');
setTimeout(() => {{ const d = document.createElement('div'); d.id = 'ready'; document.body.appendChild(d); }}, 300);
</script></body></html>"#
                        ),
                    ),
                    "/worker.js" => {
                        ("text/javascript", format!("fetch('http://127.0.0.1:{other_port}/w').catch(() => {{}}); fetch('/from-worker').catch(() => {{}});"))
                    }
                    _ => ("text/plain", "ok".to_string()),
                };
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    (port, seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs Edge or Chrome; run with FORGE_TEST_BROWSER=1 and --ignored"]
async fn captures_a_local_page_and_blocks_everything_else() {
    if std::env::var("FORGE_TEST_BROWSER").as_deref() != Ok("1") {
        eprintln!("FORGE_TEST_BROWSER is not 1; skipped");
        return;
    }
    if std::env::var_os("FORGE_BROWSER").is_none() && browser::discover(None, &browser::candidates(), |p| p.is_file()).is_err() {
        eprintln!("no browser found; skipped");
        return;
    }
    // The "other local service": a port that must never be reached.
    let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other_port = other.local_addr().unwrap().port();
    let (port, seen) = serve(other_port).await;
    let origin = Origin::loopback(port);
    // The profile goes under FORGE_TEST_BROWSER_DIR, else the home directory: on some volumes (seen on a
    // build-cache drive) Chromium stalls every request of a profile kept there (docs/screenshots.md).
    let root = std::env::var_os("FORGE_TEST_BROWSER_DIR")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = root.join(format!("forge-shot-browser-{}-{}", std::process::id(), rand::random::<u32>()));
    std::fs::create_dir_all(&dir).unwrap();

    // FORGE_BROWSER picks a browser; otherwise Edge or Chrome is discovered.
    let configured = std::env::var_os("FORGE_BROWSER").map(std::path::PathBuf::from);
    let capturer = BrowserCapturer::new(CaptureConfig { browser: configured, ..CaptureConfig::default() });
    let req = CaptureRequest {
        url: build_url(&origin, "/").unwrap(),
        allowed_origin: origin,
        origin_headers: vec![],
        marker_nonce: "nonce42".into(),
        options: CaptureOptions::parse(&json!({"wait_for": "#ready", "crop": {"selector": "#box", "padding": 4}, "settle_ms": 1500}), 1600).unwrap(),
        agent_copy: true,
        profile_parent: dir.clone(),
    };
    let r = capturer.capture(req).await;
    let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
    std::fs::remove_dir_all(&dir).ok();
    let r = r.expect("capture");

    assert_eq!(forge_engine::screenshot::png_size(&r.png), Some((r.width, r.height)));
    assert!(r.png.len() < 400 * 1024);
    assert!((300..=320).contains(&r.width) && (100..=120).contains(&r.height), "{}x{}", r.width, r.height);
    for url in ["http://example.invalid/x.png".to_string(), format!("http://127.0.0.1:{other_port}/"), format!("http://127.0.0.1:{other_port}/w")] {
        assert!(r.blocked.contains(&url), "{url} not in {:?}", r.blocked);
    }
    let seen = seen.lock().unwrap().clone();
    for path in ["/", "/worker.js", "/from-worker"] {
        let ua = seen.iter().find(|(p, _)| p == path).map(|(_, ua)| ua.clone()).unwrap_or_else(|| panic!("{path} not requested: {seen:?}"));
        assert!(ua.contains("ForgeCapture/nonce42"), "{path}: {ua}");
    }
    assert!(leftovers.is_empty(), "profile dirs left: {leftovers:?}");
}
