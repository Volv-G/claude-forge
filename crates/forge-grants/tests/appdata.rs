//! The AppData rules (docs/design/appdata-exceptions.md): the shared case table, every list entry, the allow-list.

use forge_grants::appdata::{self, AppData, NO_WRITE, SECRET};
use forge_grants::policy::UserFolders;
use forge_grants::{classify, Mode, Reference, Risk, TargetFacts, WinPath};

fn p(s: &str) -> WinPath {
    WinPath::parse(s).unwrap_or_else(|e| panic!("{s}: {e}"))
}

pub fn reference(user: Option<UserFolders>, allow: Vec<WinPath>) -> Reference {
    Reference {
        profiles_dirs: vec![p(r"C:\Users")],
        user,
        system_dirs: vec![
            p(r"C:\Windows"),
            p(r"C:\Program Files"),
            p(r"C:\ProgramData"),
        ],
        forge_dirs: vec![p(r"D:\ForgeData")],
        forge_profile: Some(p(r"C:\Users\forge")),
        appdata_allow: allow,
    }
}

fn helper(allow: Vec<WinPath>) -> Reference {
    reference(Some(UserFolders::defaults(p(r"C:\Users\alice"))), allow)
}

fn forge() -> Reference {
    reference(None, vec![])
}

fn kind(r: &Reference, path: &str, mode: Mode) -> &'static str {
    let Ok(path) = WinPath::parse(path) else {
        return "forbidden";
    };
    let c = classify(&path, mode, r, &TargetFacts::default());
    if c.risk == Risk::Forbidden {
        "forbidden"
    } else {
        match c.appdata {
            Some(m) if m.allow_listed => "exception_listed",
            Some(_) => "exception",
            None => "outside",
        }
    }
}

fn mode(s: &str) -> Mode {
    if s == "write" {
        Mode::Write
    } else {
        Mode::Read
    }
}

/// The table every side runs: `forge` is the lexical estimate, `helper` the authoritative result.
#[test]
fn the_shared_case_table() {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/appdata_cases.json"),
    )
    .unwrap();
    let rows: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
    assert!(rows.len() > 30);
    for row in rows {
        let path = row["path"].as_str().unwrap();
        let m = mode(row["mode"].as_str().unwrap());
        let allow: Vec<WinPath> = row["allow"]
            .as_array()
            .map(|a| a.iter().map(|s| p(s.as_str().unwrap())).collect())
            .unwrap_or_default();
        assert_eq!(
            kind(&forge(), path, m),
            row["forge"].as_str().unwrap(),
            "forge: {path} {m:?}"
        );
        assert_eq!(
            kind(&helper(allow), path, m),
            row["helper"].as_str().unwrap(),
            "helper: {path} {m:?}"
        );
    }
}

#[test]
fn exceptions_raise_the_risk_and_say_so() {
    let r = helper(vec![]);
    let path = p(r"C:\Users\alice\AppData\Local\ExampleToolchain");
    let read = classify(&path, Mode::Read, &r, &TargetFacts::default());
    assert_eq!(read.risk, Risk::Elevated);
    assert!(read
        .reason()
        .contains("AppData exception (not on your allow-list)"));
    let write = classify(&path, Mode::Write, &r, &TargetFacts::default());
    assert_eq!(write.risk, Risk::Dangerous);
    let listed = helper(vec![path.clone()]);
    let c = classify(&path, Mode::Read, &listed, &TargetFacts::default());
    assert!(c.reason().contains("on your allow-list"));
    let big = TargetFacts {
        entries: Some(60_000),
        ..TargetFacts::default()
    };
    assert_eq!(
        classify(&path, Mode::Read, &listed, &big).risk,
        Risk::Dangerous
    );
}

#[test]
fn short_names_are_refused_by_forge_and_resolved_by_the_helper() {
    assert_eq!(
        kind(
            &forge(),
            r"C:\Users\alice\APPDAT~1\Local\Google\Chrome",
            Mode::Read
        ),
        "forbidden"
    );
    assert_eq!(
        kind(&forge(), r"C:\Users\alice\APPDAT~1\Local", Mode::Read),
        "forbidden"
    );
    // After the helper resolved the short name there is only the long path.
    assert_eq!(
        kind(
            &helper(vec![]),
            r"C:\Users\alice\AppData\Local\ExampleToolchain",
            Mode::Read
        ),
        "exception"
    );
}

fn folders() -> UserFolders {
    UserFolders::defaults(p(r"C:\Users\alice"))
}

fn check(path: &str, m: Mode) -> AppData {
    appdata::check(&p(path), m, &folders(), &[])
}

#[test]
fn every_secret_entry_its_contents_and_its_parents_are_refused() {
    for area in ["Local", "Roaming", "LocalLow"] {
        let root = format!(r"C:\Users\alice\AppData\{area}");
        for s in SECRET {
            let entry = format!(r"{root}\{s}");
            for m in [Mode::Read, Mode::Write] {
                assert!(matches!(check(&entry, m), AppData::Refused(_)), "{entry}");
                assert!(
                    matches!(check(&format!(r"{entry}\inside"), m), AppData::Refused(_)),
                    "{entry}\\inside"
                );
                if let Some((parent, _)) = s.rsplit_once('\\') {
                    let up = format!(r"{root}\{parent}");
                    assert!(matches!(check(&up, m), AppData::Refused(_)), "{up}");
                }
            }
        }
    }
}

#[test]
fn every_no_write_entry_is_read_only() {
    for area in ["Local", "Roaming"] {
        let root = format!(r"C:\Users\alice\AppData\{area}");
        for s in NO_WRITE {
            let entry = format!(r"{root}\{s}");
            assert!(
                matches!(
                    check(&format!(r"{entry}\x"), Mode::Write),
                    AppData::Refused(_)
                ),
                "{entry}"
            );
            assert!(
                matches!(check(&entry, Mode::Write), AppData::Refused(_)),
                "{entry}"
            );
            if let Some((parent, _)) = s.rsplit_once('\\') {
                let up = format!(r"{root}\{parent}");
                assert!(
                    matches!(check(&up, Mode::Write), AppData::Refused(_)),
                    "{up}"
                );
            }
        }
    }
}

#[test]
fn a_redirected_area_root_counts_like_the_default_one() {
    let mut f = folders();
    f.appdata_local = Some(p(r"D:\Redirected\Local"));
    let chk = |s: &str| appdata::check(&p(s), Mode::Read, &f, &[]);
    assert!(matches!(chk(r"D:\Redirected\Local"), AppData::Refused(_)));
    assert!(matches!(
        chk(r"D:\Redirected\Local\Google\Chrome"),
        AppData::Refused(_)
    ));
    assert!(matches!(
        chk(r"D:\Redirected\Local\ExampleToolchain"),
        AppData::Exception { .. }
    ));
    assert_eq!(chk(r"D:\Redirected\Other"), AppData::Outside);
}

#[test]
fn allow_list_entries_are_exact_and_validated() {
    let entries: Vec<String> = [
        r"C:\Users\alice\AppData\Local\ExampleToolchain",
        r"c:\users\alice\appdata\local\exampletoolchain",
        r"C:\Users\alice\AppData\Local",
        r"C:\Users\alice\AppData\Local\Google",
        r"C:\Users\alice\AppData\Local\Google\Chrome",
        r"C:\work\project",
        r"not a path",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (ok, bad) = appdata::allow_list(&entries, &folders());
    assert_eq!(ok.len(), 1, "the duplicate is dropped");
    assert_eq!(bad.len(), 5);
    let toolchain = p(r"C:\Users\alice\AppData\Local\ExampleToolchain");
    assert_eq!(
        appdata::check(&toolchain, Mode::Read, &folders(), &ok),
        AppData::Exception { allow_listed: true }
    );
    let sub = p(r"C:\Users\alice\AppData\Local\ExampleToolchain\jdk");
    assert_eq!(
        appdata::check(&sub, Mode::Read, &folders(), &ok),
        AppData::Exception {
            allow_listed: false
        }
    );
}
