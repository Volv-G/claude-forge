//! Config bounds, key protection, the store's atomic persistence.

use crate::common::*;
use chrono::Duration;
use forge_grant_helper::config::{loopback_host_port, valid_sid, Config, MarkerProtector};
use forge_grant_helper::store::{Cleanup, State, Store, StoredGrant};
use forge_grants::{GrantScope, Mode, Risk};

fn dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "forge-grant-helper-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn limits_can_be_lowered_but_never_raised_above_the_design_maxima() {
    let mut c = Config::new("http://127.0.0.1:7300", GRANTEE);
    c.limits.max_ttl_s = 7 * 24 * 3600;
    c.limits.dangerous_max_s = 5 * 3600;
    c.limits.run_max_s = 9 * 3600;
    c.limits.max_active = 500;
    c.max_dialogs_per_hour = 100;
    let c = c.normalized().unwrap();
    assert_eq!(c.limits.max_ttl_s, 24 * 3600);
    assert_eq!(c.limits.dangerous_max_s, 3600);
    assert_eq!(c.limits.run_max_s, 2 * 3600);
    assert_eq!(c.limits.max_active, 20);
    assert_eq!(c.max_dialogs_per_hour, 6);

    let mut low = Config::new("http://127.0.0.1:7300", GRANTEE);
    low.limits.max_ttl_s = 1800;
    let low = low.normalized().unwrap();
    assert_eq!(low.limits.max_ttl_s, 1800);
    assert!(
        low.limits.dangerous_max_s <= 1800
            && low.limits.run_max_s <= 1800
            && low.limits.default_ttl_s <= 1800
    );
}

#[test]
fn only_a_loopback_http_url_and_a_real_sid_are_accepted() {
    assert_eq!(
        loopback_host_port("http://127.0.0.1:7390").unwrap(),
        ("127.0.0.1".into(), 7390)
    );
    assert_eq!(
        loopback_host_port("http://localhost:7300/").unwrap().1,
        7300
    );
    assert_eq!(loopback_host_port("http://[::1]:7300").unwrap().1, 7300);
    for bad in [
        "https://127.0.0.1:7300",
        "http://192.168.1.5:7300",
        "http://example.com",
        "http://127.0.0.1:7300/api",
        "http://user@127.0.0.1:7300",
        "127.0.0.1:7300",
        "http://127.0.0.1:notaport",
    ] {
        assert!(loopback_host_port(bad).is_err(), "{bad}");
    }
    assert!(Config::new("http://example.com", GRANTEE)
        .normalized()
        .is_err());
    assert!(Config::new("http://127.0.0.1:1", "Everyone")
        .normalized()
        .is_err());
    assert!(valid_sid("S-1-5-21-1-2-3-1001") && !valid_sid("S-1-") && !valid_sid("S-1-5-x"));
}

#[test]
fn the_pairing_key_is_stored_protected_and_read_back() {
    let mut c = config();
    let key = [42u8; 32];
    assert!(c.pairing_key(&MarkerProtector).is_err(), "not paired yet");
    c.set_pairing_key(&key, &MarkerProtector).unwrap();
    let stored = c.key.clone().unwrap();
    // What is stored is the protector's output (here: a marker byte in front), never the bare key.
    assert!(
        stored.starts_with("d9") && stored != forge_grants::request::hex(&key),
        "the key is stored through the protector"
    );
    assert_eq!(c.pairing_key(&MarkerProtector).unwrap(), key);

    let d = dir("config");
    let p = d.join("config.json");
    c.save(&p).unwrap();
    assert_eq!(
        Config::load(&p)
            .unwrap()
            .pairing_key(&MarkerProtector)
            .unwrap(),
        key
    );
    let _ = std::fs::remove_dir_all(&d);
}

fn grant(id: &str) -> StoredGrant {
    StoredGrant {
        id: id.into(),
        digest: "d".into(),
        request: request(id, "fs_read", "C:\\Users\\alice\\Documents\\x"),
        path: "C:\\Users\\alice\\Documents\\x".into(),
        root_id: "r".into(),
        mode: Mode::Read,
        scope: GrantScope::Timed,
        risk: Risk::Normal,
        duration_s: 3600,
        reauthenticated: false,
        decided_at: t0(),
        applied_at: Some(t0()),
        expires_at: Some(t0() + Duration::hours(1)),
        state: State::Applied,
        revoke_trigger: None,
        cleanup: Cleanup::None,
        ended_at: None,
        appdata: false,
    }
}

#[test]
fn the_store_survives_a_reopen_and_a_damaged_file_is_an_error() {
    let d = dir("store");
    let p = d.join("grants.json");
    let mut s = Store::open(p.clone()).unwrap();
    s.put(grant("G1"));
    s.data.boot_id = Some("b".into());
    s.save().unwrap();
    let again = Store::open(p.clone()).unwrap();
    assert_eq!(again.get("G1"), s.get("G1"));
    assert_eq!(again.data.boot_id.as_deref(), Some("b"));

    std::fs::write(&p, "{ not json").unwrap();
    assert!(Store::open(p).unwrap_err().contains("damaged"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn finished_grants_are_pruned_after_a_week_active_ones_never() {
    let mut s = Store::in_memory();
    let mut done = grant("G1");
    done.state = State::Done;
    done.ended_at = Some(t0() - Duration::days(8));
    let mut recent = grant("G2");
    recent.state = State::Done;
    recent.ended_at = Some(t0() - Duration::days(1));
    let mut old_active = grant("G3");
    old_active.decided_at = t0() - Duration::days(30);
    for g in [done, recent, old_active] {
        s.put(g);
    }
    s.prune(t0());
    let ids: Vec<_> = s.data.grants.iter().map(|g| g.id.as_str()).collect();
    assert_eq!(ids, ["G2", "G3"]);
}
