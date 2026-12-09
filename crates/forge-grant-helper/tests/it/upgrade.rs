use forge_grant_helper::upgrade::*;

#[test]
fn plan_covers_every_case() {
    assert_eq!(plan(None, "0.1.2"), Plan::Install);
    assert_eq!(
        plan(Some("0.1.2"), "0.1.2"),
        Plan::Same { version: "0.1.2".into() }
    );
    assert_eq!(
        plan(Some("0.1.1"), "0.1.2"),
        Plan::Upgrade { old: "0.1.1".into(), new: "0.1.2".into() }
    );
    assert_eq!(
        plan(Some("0.2.0"), "0.1.2"),
        Plan::Downgrade { old: "0.2.0".into(), new: "0.1.2".into() }
    );
    // Numeric, not textual, comparison.
    assert!(matches!(plan(Some("0.1.9"), "0.1.10"), Plan::Upgrade { .. }));
    assert!(matches!(plan(Some("0.1.2"), "0.1.2-rc1"), Plan::Downgrade { .. }));
    assert!(matches!(plan(Some("0.1.2-rc1"), "0.1.2"), Plan::Upgrade { .. }));
    assert!(matches!(plan(Some(""), "0.1.2"), Plan::Replace { .. }));
}

#[test]
fn offers_say_what_they_do() {
    let o = offer(&Plan::Install);
    assert!(o.confirm && o.text.contains("Install the Claude Forge grant helper"));
    let o = offer(&Plan::Upgrade { old: "0.1.1".into(), new: "0.1.2".into() });
    assert!(o.confirm && !o.warn && o.text.contains("Upgrade the installed grant helper 0.1.1 to 0.1.2?"));
    let o = offer(&Plan::Same { version: "0.1.2".into() });
    assert!(!o.confirm && o.text.contains("already 0.1.2"));
    let o = offer(&Plan::Downgrade { old: "0.2.0".into(), new: "0.1.2".into() });
    assert!(o.confirm && o.warn && o.text.contains("Downgrade"));
}

#[test]
fn version_text_and_pid_parsing() {
    assert_eq!(parse_version_text("forge-grant-helper 0.1.2\r\n").as_deref(), Some("0.1.2"));
    assert_eq!(parse_version_text("something else 1.0.0"), None);
    assert_eq!(parse_version_text("forge-grant-helper banana"), None);
    assert_eq!(parse_pid(" 1234\n"), Some(1234));
    assert_eq!(parse_pid("0"), None);
    assert_eq!(parse_pid("abc"), None);
}

#[test]
fn updates_text_shows_version_and_releases() {
    let t = updates_text("0.1.2", "https://github.com/o/r/");
    assert!(t.contains("0.1.2") && t.contains("https://github.com/o/r/releases"));
}

#[test]
fn replace_binary_keeps_a_working_copy() {
    let dir = std::env::temp_dir().join(format!("fgh-upgrade-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (src, dst) = (dir.join("new.exe"), dir.join("forge-grant-helper.exe"));
    std::fs::write(&src, b"new").unwrap();
    std::fs::write(&dst, b"old").unwrap();
    replace_binary(&src, &dst).unwrap();
    assert_eq!(std::fs::read(&dst).unwrap(), b"new");
    assert!(!dir.join("forge-grant-helper.exe.bak").exists());
    // A missing source restores the old binary.
    assert!(replace_binary(&dir.join("missing.exe"), &dst).is_err());
    assert_eq!(std::fs::read(&dst).unwrap(), b"new");
    let _ = std::fs::remove_dir_all(&dir);
}
