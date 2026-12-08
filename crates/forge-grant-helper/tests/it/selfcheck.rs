//! The self-check (design 7.6) with fabricated ACLs.

use crate::common::{GRANTEE, USER};
use forge_grant_helper::selfcheck::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const PROFILE: &str = "C:\\Users\\alice";

struct Src {
    acls: HashMap<String, AclInfo>,
    run: Option<String>,
}

impl SelfCheckSource for Src {
    fn acl(&self, path: &Path) -> Result<AclInfo, String> {
        self.acls
            .get(&path.to_string_lossy().to_lowercase())
            .cloned()
            .ok_or_else(|| "no such object".to_string())
    }

    fn run_entry(&self) -> Option<String> {
        self.run.clone()
    }
}

fn entry(sid: &str, mask: u32) -> AclEntry {
    AclEntry {
        sid: sid.into(),
        allow: true,
        mask,
    }
}

fn owner_only() -> AclInfo {
    AclInfo {
        owner: USER.into(),
        aces: vec![
            entry(USER, 0x1f01ff),
            entry(SYSTEM_SID, 0x1f01ff),
            entry(ADMINS_SID, 0x1f01ff),
        ],
    }
}

fn targets() -> Targets {
    Targets {
        binary: PathBuf::from("C:\\Users\\alice\\AppData\\Local\\Programs\\ClaudeForgeGrantHelper\\forge-grant-helper.exe"),
        config: PathBuf::from("C:\\Users\\alice\\AppData\\Local\\ClaudeForge\\GrantHelper\\config.json"),
        store: PathBuf::from("C:\\Users\\alice\\AppData\\Local\\ClaudeForge\\GrantHelper\\grants.json"),
        audit: PathBuf::from("C:\\Users\\alice\\AppData\\Local\\ClaudeForge\\GrantHelper\\audit.jsonl"),
        profile_root: PathBuf::from(PROFILE),
        require_run_entry: true,
    }
}

/// A clean source: every object and every folder up to the profile root is the user's.
fn clean() -> Src {
    let t = targets();
    let mut acls = HashMap::new();
    let mut add = |p: &Path| {
        acls.insert(p.to_string_lossy().to_lowercase(), owner_only());
    };
    for f in [&t.binary, &t.config, &t.store, &t.audit] {
        add(f);
        let mut cur = f.parent();
        while let Some(p) = cur {
            add(p);
            if p == Path::new(PROFILE) {
                break;
            }
            cur = p.parent();
        }
    }
    Src {
        acls,
        run: Some(format!("\"{}\"", t.binary.display())),
    }
}

fn failures(s: &Src) -> Vec<String> {
    run(s, USER, GRANTEE, &targets())
}

#[test]
fn a_clean_install_passes() {
    assert_eq!(failures(&clean()), Vec::<String>::new());
}

#[test]
fn a_parent_folder_the_grantee_or_a_group_can_write_fails() {
    for sid in [GRANTEE, "S-1-1-0", "S-1-5-32-545", "S-1-5-11"] {
        let mut s = clean();
        let parent = "c:\\users\\alice\\appdata\\local\\claudeforge".to_string();
        s.acls
            .get_mut(&parent)
            .unwrap()
            .aces
            .push(entry(sid, 0x1301bf)); // Modify
        let f = failures(&s);
        assert!(
            f.iter().any(|m| m.contains(sid) && m.contains("can write")),
            "{sid}: {f:?}"
        );
    }
}

#[test]
fn each_dangerous_right_alone_is_enough_to_fail() {
    for (name, mask) in [
        ("write data", FILE_WRITE_DATA),
        ("append", FILE_APPEND_DATA),
        ("delete child", FILE_DELETE_CHILD),
        ("delete", DELETE),
        ("write dac", WRITE_DAC),
        ("write owner", WRITE_OWNER),
        ("write attributes", FILE_WRITE_ATTRIBUTES),
        ("write ea", FILE_WRITE_EA),
        ("generic write", GENERIC_WRITE),
        ("generic all", GENERIC_ALL),
    ] {
        let mut s = clean();
        let bin = targets().binary.to_string_lossy().to_lowercase();
        s.acls
            .get_mut(&bin)
            .unwrap()
            .aces
            .push(entry(GRANTEE, mask));
        assert!(!failures(&s).is_empty(), "{name}");
    }
    // Read access to the binary is fine.
    let mut s = clean();
    let bin = targets().binary.to_string_lossy().to_lowercase();
    s.acls
        .get_mut(&bin)
        .unwrap()
        .aces
        .push(entry(GRANTEE, 0x1200a9));
    assert!(failures(&s).is_empty());
}

#[test]
fn a_deny_entry_never_counts_as_access() {
    let mut s = clean();
    let bin = targets().binary.to_string_lossy().to_lowercase();
    s.acls.get_mut(&bin).unwrap().aces.push(AclEntry {
        sid: GRANTEE.into(),
        allow: false,
        mask: 0x1f01ff,
    });
    assert!(failures(&s).is_empty());
}

#[test]
fn a_config_the_grantee_can_read_fails_but_a_binary_it_can_read_does_not() {
    let mut s = clean();
    let cfg = targets().config.to_string_lossy().to_lowercase();
    s.acls
        .get_mut(&cfg)
        .unwrap()
        .aces
        .push(entry(GRANTEE, 0x120089));
    let f = failures(&s);
    assert!(
        f.iter()
            .any(|m| m.contains("config") && m.contains("can read")),
        "{f:?}"
    );

    for broad in ["S-1-1-0", "S-1-5-11", "S-1-5-32-545"] {
        let mut s = clean();
        let st = targets().store.to_string_lossy().to_lowercase();
        s.acls
            .get_mut(&st)
            .unwrap()
            .aces
            .push(entry(broad, GENERIC_READ));
        assert!(
            failures(&s)
                .iter()
                .any(|m| m.contains("store") && m.contains(broad)),
            "{broad}"
        );
    }
}

#[test]
fn an_owner_other_than_the_user_system_or_administrators_fails() {
    let mut s = clean();
    let cfg = targets().config.to_string_lossy().to_lowercase();
    s.acls.get_mut(&cfg).unwrap().owner = GRANTEE.into();
    assert!(failures(&s).iter().any(|m| m.contains("owned by")));
    let mut s = clean();
    s.acls.get_mut(&cfg).unwrap().owner = ADMINS_SID.into();
    assert!(failures(&s).is_empty());
}

#[test]
fn the_run_entry_must_point_at_this_binary() {
    let mut s = clean();
    s.run = Some("C:\\Users\\forge\\evil.exe".into());
    assert!(failures(&s)
        .iter()
        .any(|m| m.contains("Run entry points at")));
    s.run = None;
    assert!(failures(&s)
        .iter()
        .any(|m| m.contains("Run entry is missing")));
    let mut t = targets();
    t.require_run_entry = false;
    assert!(
        run(&s, USER, GRANTEE, &t).is_empty(),
        "a manual start has no Run entry"
    );
    // Quotes and case don't matter.
    let mut s = clean();
    s.run = Some(targets().binary.to_string_lossy().to_uppercase());
    assert!(failures(&s).is_empty());
}

#[test]
fn a_missing_store_and_audit_are_fine_before_the_first_grant_but_a_missing_binary_is_not() {
    let mut s = clean();
    let t = targets();
    s.acls.remove(&t.store.to_string_lossy().to_lowercase());
    s.acls.remove(&t.audit.to_string_lossy().to_lowercase());
    assert!(failures(&s).is_empty());
    s.acls.remove(&t.binary.to_string_lossy().to_lowercase());
    assert!(failures(&s).iter().any(|m| m.contains("binary")));
}

#[test]
fn the_walk_up_covers_every_parent_to_the_profile_root_and_stops_there() {
    let mut s = clean();
    // A writable folder above the profile root is not checked (it can't be: only the profile is the user's).
    s.acls.insert(
        "c:\\users".into(),
        AclInfo {
            owner: "S-1-5-18".into(),
            aces: vec![entry(GRANTEE, 0x1f01ff)],
        },
    );
    assert!(failures(&s).is_empty());
    // The profile root itself is checked.
    s.acls
        .get_mut("c:\\users\\alice")
        .unwrap()
        .aces
        .push(entry(GRANTEE, DELETE));
    assert!(!failures(&s).is_empty());
}

#[test]
fn a_run_entry_with_arguments_still_matches_its_binary() {
    let bin = targets().binary;
    let quoted = format!("\"{}\" run", bin.display());
    assert!(run_entry_matches(&quoted, &bin));
    assert!(run_entry_matches(&bin.to_string_lossy(), &bin));
    assert!(!run_entry_matches(
        "\"C:\\Users\\forge\\evil.exe\" run",
        &bin
    ));
    assert!(!run_entry_matches(
        &format!("\"C:\\Users\\forge\\x.exe\" \"{}\"", bin.display()),
        &bin
    ));
}
