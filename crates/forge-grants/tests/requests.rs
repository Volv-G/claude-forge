//! Request types, limits, digest and the channel MAC.

use chrono::{TimeZone, Utc};
use forge_grants::channel::{self, ChannelError, NonceCache};
use forge_grants::limits::describe_duration;
use forge_grants::{
    digest, Access, GrantRequest, GrantScope, Limits, Mode, Requester, RequesterKind, Risk,
};

fn exec_requester() -> Requester {
    Requester {
        kind: RequesterKind::Exec,
        project: Some("demo-app".into()),
        run_id: Some("20261207-1015-ab12".into()),
        exec_id: Some("implement#1".into()),
        node: Some("implement".into()),
        role: Some("coder".into()),
        worker: Some("coder-2".into()),
        user: None,
    }
}

fn request() -> GrantRequest {
    let t = Utc.with_ymd_and_hms(2026, 12, 7, 15, 40, 0).unwrap();
    GrantRequest {
        id: "G17".into(),
        created_at: t,
        requester: exec_requester(),
        access: Access::FsRead {
            path: r"C:\Users\alice\Documents\taxes\2025".into(),
        },
        reason: "Read the invoices".into(),
        ttl_s: 3600,
        scope: GrantScope::Timed,
        risk: Risk::Normal,
        pending_until: t + chrono::Duration::minutes(30),
        resolved_path: None,
    }
}

#[test]
fn ttl_clamping() {
    let l = Limits::default();
    assert_eq!(l.clamp_ttl(None, Risk::Normal, GrantScope::Timed), 3600);
    assert_eq!(l.clamp_ttl(Some(10), Risk::Normal, GrantScope::Timed), 60);
    assert_eq!(
        l.clamp_ttl(Some(48 * 3600), Risk::Normal, GrantScope::Timed),
        24 * 3600
    );
    assert_eq!(
        l.clamp_ttl(Some(4 * 3600), Risk::Dangerous, GrantScope::Timed),
        3600
    );
    assert_eq!(
        l.clamp_ttl(Some(4 * 3600), Risk::Elevated, GrantScope::Run),
        2 * 3600
    );
    assert_eq!(
        l.offered(Risk::Normal, GrantScope::Timed),
        vec![900, 3600, 14400, 86400]
    );
    assert_eq!(
        l.offered(Risk::Dangerous, GrantScope::Timed),
        vec![900, 3600]
    );
    assert_eq!(
        l.offered(Risk::Normal, GrantScope::Run),
        vec![900, 3600, 7200]
    );
    assert_eq!(describe_duration(900), "15 min");
    assert_eq!(describe_duration(3600), "1 hour");
    assert_eq!(describe_duration(4 * 3600), "4 hours");
    assert_eq!(describe_duration(5400), "1 h 30 min");
}

#[test]
fn run_scope_only_for_executions() {
    assert!(GrantScope::Run.allowed_for(RequesterKind::Exec));
    for k in [
        RequesterKind::Prime,
        RequesterKind::Overseer,
        RequesterKind::User,
    ] {
        assert!(!GrantScope::Run.allowed_for(k), "{k:?}");
        assert!(GrantScope::Timed.allowed_for(k));
    }
}

#[test]
fn digest_is_stable_and_binds_every_field() {
    let r = request();
    let d = r.digest();
    assert_eq!(d.len(), 64);
    // Stable across a JSON round trip and independent of non-bound fields.
    let back: GrantRequest = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
    assert_eq!(back.digest(), d);
    let mut other = r.clone();
    other.reason = "something else".into();
    other.resolved_path = Some(r"C:\elsewhere".into());
    other.risk = Risk::Elevated;
    assert_eq!(
        other.digest(),
        d,
        "reason, risk and resolved path are not bound"
    );
    // Every bound field changes it.
    let mut v = vec![];
    let mut x = r.clone();
    x.id = "G18".into();
    v.push(x);
    let mut x = r.clone();
    x.access = Access::FsWrite {
        path: x.access.path().to_string(),
    };
    v.push(x);
    let mut x = r.clone();
    x.access = Access::FsRead {
        path: r"C:\Users\alice\Documents\taxes\2024".into(),
    };
    v.push(x);
    let mut x = r.clone();
    x.ttl_s = 7200;
    v.push(x);
    let mut x = r.clone();
    x.scope = GrantScope::Run;
    v.push(x);
    let mut x = r.clone();
    x.requester.worker = Some("coder-3".into());
    v.push(x);
    for x in v {
        assert_ne!(x.digest(), d, "{x:?}");
    }
    // The free function agrees.
    assert_eq!(digest(&r.id, &r.access, r.ttl_s, r.scope, &r.requester), d);
    // Pinned value: the helper and Forge must compute the same bytes.
    assert_eq!(
        d,
        "6d74962ff882b430ab84bcf4a3c6984616a1054259b06b82a794af084b028dec"
    );
}

#[test]
fn unknown_kinds_are_refused() {
    assert!(serde_json::from_str::<Access>(r#"{"kind":"net_host","host":"x"}"#).is_err());
    assert!(serde_json::from_str::<Access>(
        r#"{"kind":"fs_read","path":"C:\\x","grantee":"Everyone"}"#
    )
    .is_err());
    let a: Access = serde_json::from_str(r#"{"kind":"fs_write","path":"C:\\x"}"#).unwrap();
    assert_eq!(
        (a.mode(), a.kind(), a.path()),
        (Mode::Write, "fs_write", r"C:\x")
    );
}

#[test]
fn requester_in_words() {
    assert_eq!(
        exec_requester().describe(),
        "role \"coder\" (worker coder-2), project demo-app, run 20261207-1015-ab12, node implement"
    );
    let mut p = Requester::new(RequesterKind::Prime);
    p.project = Some("demo-app".into());
    assert_eq!(p.describe(), "Prime of project demo-app");
    assert_eq!(
        Requester::new(RequesterKind::Overseer).describe(),
        "the overseer"
    );
}

const KEY: [u8; 32] = [7u8; 32];
const NONCE: &str = "00112233445566778899aabbccddeeff";

#[test]
fn channel_request_mac() {
    let body = br#"{"id":"G1"}"#;
    let mac = channel::request_mac(&KEY, "POST", "/api/grant-helper/report", NONCE, 1000, body);
    let mut nonces = NonceCache::default();
    assert_eq!(
        channel::verify_request(
            &KEY,
            "POST",
            "/api/grant-helper/report",
            NONCE,
            1000,
            body,
            &mac,
            1010,
            &mut nonces
        ),
        Ok(())
    );
    // Replayed nonce.
    assert_eq!(
        channel::verify_request(
            &KEY,
            "POST",
            "/api/grant-helper/report",
            NONCE,
            1000,
            body,
            &mac,
            1011,
            &mut nonces
        ),
        Err(ChannelError::Replayed)
    );
    let mut fresh = NonceCache::default();
    // Wrong key, tampered body, method, path or time.
    assert_eq!(
        channel::verify_request(
            &[8u8; 32],
            "POST",
            "/api/grant-helper/report",
            NONCE,
            1000,
            body,
            &mac,
            1000,
            &mut fresh
        ),
        Err(ChannelError::BadMac)
    );
    assert_eq!(
        channel::verify_request(
            &KEY,
            "POST",
            "/api/grant-helper/report",
            NONCE,
            1000,
            br#"{"id":"G2"}"#,
            &mac,
            1000,
            &mut fresh
        ),
        Err(ChannelError::BadMac)
    );
    assert_eq!(
        channel::verify_request(
            &KEY,
            "GET",
            "/api/grant-helper/report",
            NONCE,
            1000,
            body,
            &mac,
            1000,
            &mut fresh
        ),
        Err(ChannelError::BadMac)
    );
    assert_eq!(
        channel::verify_request(
            &KEY,
            "POST",
            "/api/grant-helper/pending",
            NONCE,
            1000,
            body,
            &mac,
            1000,
            &mut fresh
        ),
        Err(ChannelError::BadMac)
    );
    assert_eq!(
        channel::verify_request(
            &KEY,
            "POST",
            "/api/grant-helper/report",
            NONCE,
            1001,
            body,
            &mac,
            1000,
            &mut fresh
        ),
        Err(ChannelError::BadMac)
    );
    // Stale time (outside ±60 s).
    assert_eq!(
        channel::verify_request(
            &KEY,
            "POST",
            "/api/grant-helper/report",
            NONCE,
            1000,
            body,
            &mac,
            1061,
            &mut fresh
        ),
        Err(ChannelError::Stale)
    );
    assert_eq!(
        channel::verify_request(
            &KEY,
            "POST",
            "/api/grant-helper/report",
            NONCE,
            1000,
            body,
            &mac,
            939,
            &mut fresh
        ),
        Err(ChannelError::Stale)
    );
    // Bad nonce format, garbage MAC.
    assert_eq!(
        channel::verify_request(&KEY, "POST", "/x", "short", 1000, body, &mac, 1000, &mut fresh),
        Err(ChannelError::BadNonce)
    );
    assert_eq!(
        channel::verify_request(
            &KEY,
            "POST",
            "/api/grant-helper/report",
            NONCE,
            1000,
            body,
            "zz",
            1000,
            &mut fresh
        ),
        Err(ChannelError::BadMac)
    );
    // Nonces are forgotten after two minutes.
    let mut n = NonceCache::default();
    n.check_and_insert(NONCE, 0).unwrap();
    assert_eq!(n.check_and_insert(NONCE, 100), Err(ChannelError::Replayed));
    assert_eq!(n.check_and_insert(NONCE, 200), Ok(()));
}

#[test]
fn channel_response_mac() {
    let body = br#"{"pending":[]}"#;
    let mac = channel::response_mac(&KEY, NONCE, 200, body);
    assert_eq!(
        channel::verify_response(&KEY, NONCE, 200, body, &mac),
        Ok(())
    );
    assert_eq!(
        channel::verify_response(&KEY, NONCE, 500, body, &mac),
        Err(ChannelError::BadMac)
    );
    assert_eq!(
        channel::verify_response(&KEY, "ffffffffffffffffffffffffffffffff", 200, body, &mac),
        Err(ChannelError::BadMac)
    );
    assert_eq!(
        channel::verify_response(&KEY, NONCE, 200, br#"{"pending":[1]}"#, &mac),
        Err(ChannelError::BadMac)
    );
    assert_eq!(
        channel::verify_response(&[0u8; 32], NONCE, 200, body, &mac),
        Err(ChannelError::BadMac)
    );
    // Request and response MACs are domain-separated.
    assert_ne!(channel::request_mac(&KEY, "200", "x", NONCE, 0, body), mac);
}

#[test]
fn pairing_key_hex() {
    let hex = channel::key_hex(&KEY);
    assert_eq!(hex.len(), 64);
    assert_eq!(channel::parse_key(&format!(" {hex}\n")), Ok(KEY));
    assert_eq!(channel::parse_key("abcd"), Err(ChannelError::BadKey));
    assert_eq!(
        channel::parse_key(&"g".repeat(64)),
        Err(ChannelError::BadKey)
    );
}
