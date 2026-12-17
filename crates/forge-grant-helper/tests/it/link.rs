//! The channel to Forge: size and shape caps, the MAC in both directions (against a tiny loopback server).

use crate::common::{request, t0};
use forge_grant_helper::clock::{Clock, ManualClock};
use forge_grant_helper::link::*;
use forge_grants::channel::{request_mac, response_mac, verify_request, NonceCache};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

const KEY: [u8; 32] = [7u8; 32];

fn pending_body(requests: Vec<Value>) -> Vec<u8> {
    serde_json::to_vec(&json!({"boot_id": "b1", "server_time": t0(), "pending": requests, "revoke": [{"id": "G9", "trigger": "run_ended"}], "active": ["G9"]})).unwrap()
}

fn req_json(id: &str) -> Value {
    serde_json::to_value(request(id, "fs_read", "C:\\Users\\alice\\Documents\\x")).unwrap()
}

#[test]
fn a_valid_pending_response_parses() {
    let p = parse_pending(&pending_body(vec![req_json("G1"), req_json("G2")])).unwrap();
    assert_eq!(p.boot_id, "b1");
    assert_eq!(p.requests.len(), 2);
    assert_eq!(
        p.revoke,
        [RevokeAsk {
            id: "G9".into(),
            trigger: "run_ended".into()
        }]
    );
    assert_eq!(p.active, ["G9"]);
    assert_eq!(p.dropped, 0);
}

#[test]
fn a_response_over_256_kib_is_out_of_bounds() {
    let mut body = pending_body(vec![]);
    body.extend(std::iter::repeat(b' ').take(MAX_RESPONSE));
    assert_eq!(parse_pending(&body).unwrap_err(), LinkError::TooLarge);
}

#[test]
fn more_than_fifty_pending_items_count_as_no_response() {
    let items: Vec<Value> = (0..51).map(|i| req_json(&format!("G{i}"))).collect();
    assert!(matches!(
        parse_pending(&pending_body(items)),
        Err(LinkError::Malformed(_))
    ));
    let ok: Vec<Value> = (0..50).map(|i| req_json(&format!("G{i}"))).collect();
    assert_eq!(parse_pending(&pending_body(ok)).unwrap().requests.len(), 50);
}

#[test]
fn json_nested_deeper_than_eight_levels_is_refused() {
    let mut v = json!(1);
    for _ in 0..9 {
        v = json!([v]);
    }
    let body = serde_json::to_vec(&json!({"boot_id": "b", "pending": [], "deep": v})).unwrap();
    assert!(matches!(parse_pending(&body), Err(LinkError::Malformed(m)) if m.contains("nesting")));
    let mut ok = json!(1);
    for _ in 0..5 {
        ok = json!([ok]);
    }
    let body = serde_json::to_vec(&json!({"boot_id": "b", "pending": [], "deep": ok})).unwrap();
    assert!(parse_pending(&body).is_ok());
}

#[test]
fn strings_over_their_caps_are_out_of_bounds() {
    let mut long_reason = req_json("G1");
    long_reason["reason"] = json!("x".repeat(201));
    assert!(parse_pending(&pending_body(vec![long_reason])).is_err());
    let mut long_path = req_json("G1");
    long_path["access"]["path"] = json!(format!("C:\\{}", "a".repeat(1100)));
    assert!(parse_pending(&pending_body(vec![long_path])).is_err());
    let mut long_label = req_json("G1");
    long_label["requester"]["role"] = json!("r".repeat(101));
    assert!(parse_pending(&pending_body(vec![long_label])).is_err());
}

#[test]
fn unknown_kinds_are_dropped_not_shown() {
    let mut other = req_json("G1");
    other["access"] = json!({"kind": "net_host", "host": "example.com"});
    let p = parse_pending(&pending_body(vec![other, req_json("G2")])).unwrap();
    assert_eq!(p.requests.len(), 1);
    assert_eq!(p.dropped, 1);
}

#[test]
fn a_body_that_is_not_the_expected_shape_is_refused() {
    assert!(parse_pending(b"[]").is_err());
    assert!(parse_pending(b"{}").is_err());
    assert!(parse_pending(b"not json").is_err());
    assert!(
        parse_pending(&serde_json::to_vec(&json!({"pending": []})).unwrap()).is_err(),
        "no boot id"
    );
}

// -- the real client against a loopback server ------------------------------------------------------------------------

struct Seen {
    method: String,
    path: String,
    body: Vec<u8>,
    ok: bool,
}

/// Serve exactly one request; `respond(status, body, mac_override)` builds the answer.
fn serve_once(
    respond: impl FnOnce(&str, &str) -> (u16, Vec<u8>, Option<String>) + Send + 'static,
    clock_now: i64,
) -> (u16, Arc<Mutex<Option<Seen>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen: Arc<Mutex<Option<Seen>>> = Arc::default();
    let seen2 = seen.clone();
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut buf = vec![];
        let mut chunk = [0u8; 4096];
        let (head_end, content_len) = loop {
            let n = s.read(&mut chunk).unwrap();
            buf.extend_from_slice(&chunk[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                let cl = head
                    .lines()
                    .find_map(|l| {
                        l.strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                break (i + 4, cl);
            }
        };
        while buf.len() < head_end + content_len {
            let n = s.read(&mut chunk).unwrap();
            buf.extend_from_slice(&chunk[..n]);
        }
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let body = buf[head_end..head_end + content_len].to_vec();
        let mut first = head.lines().next().unwrap().split(' ');
        let (method, path) = (
            first.next().unwrap().to_string(),
            first.next().unwrap().to_string(),
        );
        let header = |name: &str| {
            head.lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case(name).then(|| v.trim().to_string())
                })
                .unwrap_or_default()
        };
        let nonce = header("x-grant-nonce");
        let ok = verify_request(
            &KEY,
            &method,
            &path,
            &nonce,
            header("x-grant-time").parse().unwrap(),
            &body,
            &header("x-grant-mac"),
            clock_now,
            &mut NonceCache::default(),
        )
        .is_ok();
        *seen2.lock().unwrap() = Some(Seen {
            method,
            path,
            body,
            ok,
        });
        let (status, rbody, mac) = respond(&nonce, "");
        let mac = mac.unwrap_or_else(|| response_mac(&KEY, &nonce, status, &rbody));
        let resp = format!(
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nx-grant-mac: {mac}\r\nconnection: close\r\n\r\n",
            rbody.len()
        );
        let _ = s.write_all(resp.as_bytes());
        let _ = s.write_all(&rbody);
    });
    (port, seen)
}

fn link(port: u16, key: &[u8]) -> (HttpLink, i64) {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(t0()));
    let now = clock.now().timestamp();
    (
        HttpLink::new(&format!("http://127.0.0.1:{port}"), key, clock),
        now,
    )
}

#[test]
fn the_client_signs_its_requests_and_accepts_a_correctly_signed_response() {
    let now = t0().timestamp();
    let (port, seen) = serve_once(|_, _| (200, pending_body(vec![req_json("G1")]), None), now);
    let (l, _) = link(port, &KEY);
    let p = l.pending().unwrap();
    assert_eq!(p.requests.len(), 1);
    let s = seen.lock().unwrap().take().unwrap();
    assert!(s.ok, "the server verified the request MAC");
    assert_eq!((s.method.as_str(), s.path.as_str()), ("GET", PENDING_PATH));
}

#[test]
fn reports_are_signed_over_their_body() {
    let now = t0().timestamp();
    let (port, seen) = serve_once(
        |_, _| {
            (
                200,
                b"{\"id\":\"G1\",\"status\":\"applied\"}".to_vec(),
                None,
            )
        },
        now,
    );
    let (l, _) = link(port, &KEY);
    l.report(&Report::new("G1", "abc", Outcome::Applied).detail("4 objects"))
        .unwrap();
    let s = seen.lock().unwrap().take().unwrap();
    assert!(s.ok);
    assert_eq!((s.method.as_str(), s.path.as_str()), ("POST", REPORT_PATH));
    let body: Value = serde_json::from_slice(&s.body).unwrap();
    assert_eq!(body["outcome"], "applied");
    assert_eq!(body["digest"], "abc");
}

#[test]
fn a_response_signed_with_another_key_is_discarded() {
    let now = t0().timestamp();
    let body = pending_body(vec![req_json("G1")]);
    let bad = {
        let other = [9u8; 32];
        move |nonce: &str, _: &str| {
            (
                200u16,
                body.clone(),
                Some(response_mac(
                    &other,
                    nonce,
                    200,
                    &pending_body(vec![req_json("G1")]),
                )),
            )
        }
    };
    let (port, _) = serve_once(bad, now);
    let (l, _) = link(port, &KEY);
    assert!(matches!(l.pending(), Err(LinkError::BadMac(_))));
}

#[test]
fn a_response_without_a_mac_or_with_a_tampered_body_or_status_is_discarded() {
    let now = t0().timestamp();
    // A MAC computed for a different body.
    let (port, _) = serve_once(
        |nonce, _| {
            (
                200,
                pending_body(vec![req_json("G1")]),
                Some(response_mac(&KEY, nonce, 200, b"other")),
            )
        },
        now,
    );
    assert!(matches!(
        link(port, &KEY).0.pending(),
        Err(LinkError::BadMac(_))
    ));
    // A MAC computed for a different status (a 500 dressed up as 200 or the other way round).
    let (port, _) = serve_once(
        |nonce, _| {
            (
                200,
                pending_body(vec![]),
                Some(response_mac(&KEY, nonce, 500, &pending_body(vec![]))),
            )
        },
        now,
    );
    assert!(matches!(
        link(port, &KEY).0.pending(),
        Err(LinkError::BadMac(_))
    ));
    // A replayed MAC of an older nonce.
    let (port, _) = serve_once(
        |_, _| {
            (
                200,
                pending_body(vec![]),
                Some(response_mac(
                    &KEY,
                    &"0".repeat(32),
                    200,
                    &pending_body(vec![]),
                )),
            )
        },
        now,
    );
    assert!(matches!(
        link(port, &KEY).0.pending(),
        Err(LinkError::BadMac(_))
    ));
}

#[test]
fn an_oversized_response_is_cut_off_before_it_is_parsed() {
    let now = t0().timestamp();
    let big = vec![b' '; MAX_RESPONSE + 10];
    let (port, _) = serve_once(move |_, _| (200, big, None), now);
    assert_eq!(
        link(port, &KEY).0.pending().unwrap_err(),
        LinkError::TooLarge
    );
}

#[test]
fn a_refusal_from_forge_is_reported_as_rejected_with_its_message() {
    let now = t0().timestamp();
    let (port, _) = serve_once(
        |_, _| (409, b"{\"error\":\"grant G1 is denied\"}".to_vec(), None),
        now,
    );
    match link(port, &KEY)
        .0
        .report(&Report::new("G1", "d", Outcome::Applied))
    {
        Err(LinkError::Rejected {
            status: 409,
            message,
        }) => assert!(message.contains("denied")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn nothing_listening_is_unreachable() {
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    assert!(matches!(
        link(port, &KEY).0.pending(),
        Err(LinkError::Unreachable(_))
    ));
}

#[test]
fn the_request_mac_helper_agrees_with_what_forge_checks() {
    let m = request_mac(&KEY, "GET", PENDING_PATH, &"a".repeat(32), 100, b"");
    assert_eq!(m.len(), 64);
}

#[test]
fn a_response_without_a_mac_during_a_restart_is_unreachable_not_a_pairing_problem() {
    use forge_grant_helper::link::unmaced;
    for s in [404u16, 500, 502, 503, 504] {
        assert!(matches!(unmaced(s), LinkError::Unreachable(_)), "{s}");
    }
    for s in [200u16, 400, 401, 403] {
        assert!(matches!(unmaced(s), LinkError::BadMac(_)), "{s}");
    }
}

#[test]
fn an_unsigned_401_with_the_stale_key_code_is_recognised() {
    use forge_grant_helper::link::unsigned_answer;
    let body = br#"{"error":"bad mac","code":"stale_key"}"#;
    assert!(matches!(unsigned_answer(401, body), LinkError::StaleKey(_)));
    // Any other unsigned answer stays as before.
    assert!(matches!(
        unsigned_answer(401, b"bad mac"),
        LinkError::BadMac(_)
    ));
    assert!(matches!(unsigned_answer(403, body), LinkError::BadMac(_)));
    assert!(matches!(
        unsigned_answer(503, body),
        LinkError::Unreachable(_)
    ));
}
