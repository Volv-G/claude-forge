//! The self-install and uninstall logic with a temporary LOCALAPPDATA and a fake registry and platform.

use forge_grant_helper::config::{Config, MarkerProtector, Paths};
use forge_grant_helper::install::{
    install, parse_install_args, run_command, uninstall_files, FakeRunEntry, InstallArgs,
    InstallPlatform, Layout, RunEntry,
};
use std::path::{Path, PathBuf};

const SERVICE_SID: &str = "S-1-5-21-1-2-3-1001";
const USER_SID: &str = "S-1-5-21-1-2-3-1002";
const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Plat {
    elevated: bool,
    user: &'static str,
    user_sid: &'static str,
}

impl Plat {
    fn user() -> Plat {
        Plat {
            elevated: false,
            user: "alice",
            user_sid: USER_SID,
        }
    }
}

impl InstallPlatform for Plat {
    fn is_elevated(&self) -> bool {
        self.elevated
    }
    fn user_name(&self) -> String {
        self.user.into()
    }
    fn user_sid(&self) -> String {
        self.user_sid.into()
    }
    fn computer_name(&self) -> String {
        "PC".into()
    }
    fn account_sid(&self, account: &str) -> Result<String, String> {
        match account.to_ascii_lowercase().as_str() {
            "pc\\forge" | "pc\\svc" => Ok(SERVICE_SID.into()),
            "pc\\alice" => Ok(USER_SID.into()),
            _ => Err("no such account".into()),
        }
    }
}

struct Env {
    root: PathBuf,
    layout: Layout,
    src: PathBuf,
}

fn env(tag: &str) -> Env {
    let root = std::env::temp_dir().join(format!(
        "forge-grant-helper-install-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let layout = Layout {
        local_app_data: root.join("local"),
        program_data: root.join("programdata"),
        user_profile: root.join("Users").join("alice"),
    };
    std::fs::create_dir_all(root.join("download")).unwrap();
    let src = root.join("download").join("forge-grant-helper.exe");
    std::fs::write(&src, b"binary-v1").unwrap();
    Env { root, layout, src }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn no_prompt() -> Option<String> {
    panic!("must not prompt")
}

fn do_install(
    e: &Env,
    args: &InstallArgs,
    plat: &Plat,
    reg: &FakeRunEntry,
    stdin_key: Option<&str>,
    prompt: &mut dyn FnMut() -> Option<String>,
) -> Result<forge_grant_helper::install::InstallOutcome, String> {
    install(
        args,
        &e.layout,
        &e.layout.helper_dir(),
        plat,
        reg,
        &MarkerProtector,
        &e.src,
        stdin_key,
        prompt,
    )
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

#[test]
fn arguments_are_parsed_and_unknown_ones_refused() {
    let a = parse_install_args(&s(&[
        "--forge-url",
        "http://127.0.0.1:7300",
        "--service-account=svc",
        "--forge-data-dir",
        "D:\\data",
        "--forge-app-dir",
        "D:\\app",
        "--pairing-key-stdin",
        "--commit",
        &"AB".repeat(20),
    ]))
    .unwrap();
    assert_eq!(a.forge_url.as_deref(), Some("http://127.0.0.1:7300"));
    assert_eq!(a.service_account.as_deref(), Some("svc"));
    assert_eq!(a.forge_data_dir.as_deref(), Some("D:\\data"));
    assert_eq!(a.forge_app_dir.as_deref(), Some("D:\\app"));
    assert!(a.pairing_key_stdin);
    assert_eq!(a.commit.as_deref(), Some("ab".repeat(20).as_str()));
    assert_eq!(parse_install_args(&[]).unwrap(), InstallArgs::default());

    assert!(parse_install_args(&s(&["--frobnicate"]))
        .unwrap_err()
        .contains("unknown option"));
    assert!(parse_install_args(&s(&["stray"])).is_err());
    assert!(parse_install_args(&s(&["--forge-url"]))
        .unwrap_err()
        .contains("needs a value"));
    assert!(parse_install_args(&s(&["--commit", "abc"])).is_err());
    assert!(parse_install_args(&s(&["--pairing-key-stdin=1"])).is_err());
}

#[test]
fn refuses_when_elevated_and_changes_nothing() {
    let e = env("elevated");
    let reg = FakeRunEntry::default();
    let plat = Plat {
        elevated: true,
        ..Plat::user()
    };
    let err = do_install(
        &e,
        &InstallArgs::default(),
        &plat,
        &reg,
        None,
        &mut no_prompt,
    )
    .unwrap_err();
    assert!(err.contains("normal (not administrator)"), "{err}");
    assert!(!e.layout.exe().exists() && reg.get().is_none());
    assert!(!e.layout.local_app_data.exists());
}

#[test]
fn refuses_to_run_as_the_service_account() {
    let e = env("service");
    let reg = FakeRunEntry::default();
    // By name (any case, with or without the domain).
    let by_name = Plat {
        user: "FORGE",
        user_sid: USER_SID,
        elevated: false,
    };
    let err = do_install(
        &e,
        &InstallArgs::default(),
        &by_name,
        &reg,
        None,
        &mut no_prompt,
    )
    .unwrap_err();
    assert!(err.contains("service account"), "{err}");
    // By SID, even when the names differ.
    let by_sid = Plat {
        user: "other",
        user_sid: SERVICE_SID,
        elevated: false,
    };
    assert!(do_install(
        &e,
        &InstallArgs::default(),
        &by_sid,
        &reg,
        None,
        &mut no_prompt
    )
    .is_err());
    // An unknown service account is an error too.
    let args = InstallArgs {
        service_account: Some("nobody".into()),
        ..Default::default()
    };
    let err = do_install(&e, &args, &Plat::user(), &reg, None, &mut no_prompt).unwrap_err();
    assert!(err.contains("nobody"), "{err}");
    assert!(!e.layout.exe().exists() && reg.get().is_none());
}

#[test]
fn installs_the_binary_the_config_the_key_and_the_run_entry() {
    let e = env("full");
    let reg = FakeRunEntry::default();
    let args = InstallArgs {
        forge_url: Some("http://127.0.0.1:7391".into()),
        commit: Some("a".repeat(40)),
        ..Default::default()
    };
    let out = do_install(&e, &args, &Plat::user(), &reg, Some(KEY), &mut no_prompt).unwrap();
    assert!(out.copied && out.paired && out.warnings.is_empty());
    assert_eq!(std::fs::read(e.layout.exe()).unwrap(), b"binary-v1");
    assert!(e
        .layout
        .exe()
        .ends_with("Programs/ClaudeForgeGrantHelper/forge-grant-helper.exe"));

    let paths = Paths::new(e.layout.helper_dir());
    let cfg = Config::load(&paths.config()).unwrap();
    assert_eq!(cfg.grantee_sid, SERVICE_SID);
    assert_eq!(cfg.forge_url, "http://127.0.0.1:7391");
    assert_eq!(cfg.installed_commit, Some("a".repeat(40)));
    assert_eq!(
        cfg.forge_dirs,
        vec![
            e.layout.default_data_dir().display().to_string(),
            e.layout.default_app_dir().display().to_string()
        ]
    );
    assert!(cfg.forge_profile.as_deref().unwrap().ends_with("forge"));
    let key = cfg.pairing_key(&MarkerProtector).unwrap();
    assert_eq!(forge_grants::channel::key_hex(&key), KEY);
    // The key goes through the protector (the marker protector prefixes d9; DPAPI encrypts for real).
    let stored = cfg.key.as_deref().unwrap();
    assert_ne!(stored, KEY);
    assert_eq!(stored, format!("d9{KEY}"));

    let run = reg.get().unwrap();
    assert!(run.starts_with('"') && run.ends_with("\" run"), "{run}");
    assert!(run.contains("ClaudeForgeGrantHelper"));
}

#[test]
fn prompt_is_used_only_when_not_paired_and_a_bad_key_is_a_warning() {
    let e = env("prompt");
    let reg = FakeRunEntry::default();
    let out = do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        None,
        &mut || Some("not a key".into()),
    )
    .unwrap();
    assert!(!out.paired);
    assert_eq!(out.warnings.len(), 1);
    assert!(reg.get().is_some());

    // An empty answer pairs nothing and warns of nothing.
    let out = do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        None,
        &mut || None,
    )
    .unwrap();
    assert!(!out.paired && out.warnings.is_empty());

    // A good key is taken; a second install then keeps it without asking.
    let out = do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        None,
        &mut || Some(format!("{KEY}\n")),
    )
    .unwrap();
    assert!(out.paired);
    let out = do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        None,
        &mut no_prompt,
    )
    .unwrap();
    assert!(out.paired);
    let cfg = Config::load(&Paths::new(e.layout.helper_dir()).config()).unwrap();
    assert!(cfg.pairing_key(&MarkerProtector).is_ok());
}

#[test]
fn a_bad_stdin_key_or_url_stops_before_any_change() {
    let e = env("bad");
    let reg = FakeRunEntry::default();
    let err = do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        Some("zz"),
        &mut no_prompt,
    )
    .unwrap_err();
    assert!(err.contains("pairing key"), "{err}");
    let args = InstallArgs {
        forge_url: Some("http://example.com:7300".into()),
        ..Default::default()
    };
    assert!(do_install(&e, &args, &Plat::user(), &reg, None, &mut no_prompt).is_err());
    assert!(!e.layout.exe().exists() && reg.get().is_none());
}

#[test]
fn reinstall_replaces_the_binary_and_keeps_limits_and_key() {
    let e = env("again");
    let reg = FakeRunEntry::default();
    do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        Some(KEY),
        &mut no_prompt,
    )
    .unwrap();
    let paths = Paths::new(e.layout.helper_dir());
    let mut cfg = Config::load(&paths.config()).unwrap();
    cfg.limits.max_ttl_s = 1800;
    cfg.save(&paths.config()).unwrap();

    std::fs::write(&e.src, b"binary-v2").unwrap();
    do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        None,
        &mut no_prompt,
    )
    .unwrap();
    assert_eq!(std::fs::read(e.layout.exe()).unwrap(), b"binary-v2");
    let cfg = Config::load(&paths.config()).unwrap();
    assert_eq!(cfg.limits.max_ttl_s, 1800);
    assert!(cfg.pairing_key(&MarkerProtector).is_ok());
}

#[test]
fn installing_from_the_installed_binary_does_not_copy_it_onto_itself() {
    let mut e = env("self");
    let reg = FakeRunEntry::default();
    do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        Some(KEY),
        &mut no_prompt,
    )
    .unwrap();
    e.src = e.layout.exe();
    let out = do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        None,
        &mut no_prompt,
    )
    .unwrap();
    assert!(!out.copied);
    assert_eq!(std::fs::read(e.layout.exe()).unwrap(), b"binary-v1");
}

#[test]
fn a_custom_helper_folder_is_part_of_the_run_command() {
    let e = env("dir");
    let exe = e.layout.exe();
    let default = run_command(&exe, &e.layout.helper_dir(), &e.layout);
    assert!(!default.contains("--dir"), "{default}");
    let custom = run_command(&exe, Path::new("D:\\elsewhere"), &e.layout);
    assert!(custom.ends_with(" run --dir \"D:\\elsewhere\""), "{custom}");
}

fn installed(tag: &str) -> (Env, FakeRunEntry, Paths) {
    let e = env(tag);
    let reg = FakeRunEntry::default();
    do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        Some(KEY),
        &mut no_prompt,
    )
    .unwrap();
    let paths = Paths::new(e.layout.helper_dir());
    std::fs::write(paths.store(), b"[]").unwrap();
    std::fs::write(paths.audit(), b"{}\n").unwrap();
    (e, reg, paths)
}

#[test]
fn uninstall_removes_run_entry_config_store_and_binary_but_not_the_audit() {
    let (e, reg, paths) = installed("un");
    let out = uninstall_files(&e.layout, &paths, &reg, true);
    assert!(reg.get().is_none());
    assert!(!paths.config().exists() && !paths.store().exists());
    assert!(!e.layout.exe().exists() && !e.layout.program_dir().exists());
    assert!(paths.audit().exists());
    assert!(out.notes.is_empty() && out.leftover.is_none(), "{out:?}");
    assert!(out.removed.iter().any(|r| r.contains("binary")));
    // Twice is fine.
    let again = uninstall_files(&e.layout, &paths, &reg, true);
    assert!(again.removed.is_empty() && again.notes.is_empty());
}

#[test]
fn uninstall_keeps_what_unfinished_cleanups_need() {
    let (e, reg, paths) = installed("un-left");
    let out = uninstall_files(&e.layout, &paths, &reg, false);
    assert!(reg.get().is_none());
    assert!(paths.config().exists() && paths.store().exists() && e.layout.exe().exists());
    assert_eq!(out.notes.len(), 1);
}

#[test]
fn a_key_with_the_ui_grouping_is_accepted() {
    let e = env("grouped");
    let reg = FakeRunEntry::default();
    let grouped = KEY
        .as_bytes()
        .chunks(8)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join(" ");
    let out = do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        Some(&grouped),
        &mut no_prompt,
    )
    .unwrap();
    assert!(out.paired);
}

#[test]
fn an_undecryptable_key_of_an_earlier_install_is_not_silently_kept() {
    let e = env("stale");
    let paths = Paths::new(e.layout.helper_dir());
    let mut old = Config::new("http://127.0.0.1:7300", SERVICE_SID);
    old.key = Some("00112233".into()); // not something MarkerProtector produced: DPAPI would say bad key state
    old.save(&paths.config()).unwrap();
    let reg = FakeRunEntry::default();
    let out = do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        None,
        &mut || None,
    )
    .unwrap();
    assert!(!out.paired);
    assert!(
        out.warnings
            .iter()
            .any(|w| w.contains("can't be decrypted") && w.contains("pair again")),
        "{:?}",
        out.warnings
    );
    assert_eq!(
        Config::load(&paths.config()).unwrap().key,
        None,
        "the stale key is gone, so the helper pairs at start"
    );
}

#[test]
fn a_decryptable_key_of_an_earlier_install_is_kept() {
    let e = env("kept");
    let paths = Paths::new(e.layout.helper_dir());
    let mut old = Config::new("http://127.0.0.1:7300", SERVICE_SID);
    old.set_pairing_key(&[7u8; 32], &MarkerProtector).unwrap();
    old.save(&paths.config()).unwrap();
    let reg = FakeRunEntry::default();
    let out = do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        None,
        &mut no_prompt,
    )
    .unwrap();
    assert!(out.paired && out.warnings.is_empty());
}

#[test]
fn reinstall_and_configured_keep_the_appdata_allow_list() {
    let e = env("allow");
    let reg = FakeRunEntry::default();
    do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        Some(KEY),
        &mut no_prompt,
    )
    .unwrap();
    let paths = Paths::new(e.layout.helper_dir());
    let text = r#"{"paths": ["C:\\Users\\alice\\AppData\\Local\\ExampleToolchain"]}"#;
    std::fs::write(paths.appdata_allow(), text).unwrap();
    do_install(
        &e,
        &InstallArgs::default(),
        &Plat::user(),
        &reg,
        None,
        &mut no_prompt,
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(paths.appdata_allow()).unwrap(),
        text
    );
    // `init` goes through `Config::configured`, which only replaces connection fields.
    let existing = Config::load(&paths.config()).unwrap();
    let kept = Config::configured(
        Some(existing.clone()),
        "http://127.0.0.1:7391",
        USER_SID,
        vec![],
        None,
    )
    .unwrap();
    assert_eq!(kept.limits, existing.limits);
    assert_eq!(kept.forge_dirs, existing.forge_dirs);
    assert_eq!(
        std::fs::read_to_string(paths.appdata_allow()).unwrap(),
        text
    );
}
