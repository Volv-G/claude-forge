//! The path policy (design 6.2), table-driven: lexical refusals and the classification of canonical paths, with the
//! helper's view (the user's resolved folders) and Forge's estimate (default layout of any profile).

use forge_grants::policy::{write_warnings, UserFolders};
use forge_grants::{classify, Mode, PathError, Reference, Risk, TargetFacts, WinPath};

fn p(s: &str) -> WinPath {
    WinPath::parse(s).unwrap_or_else(|e| panic!("{s}: {e}"))
}

fn base(user: Option<UserFolders>) -> Reference {
    Reference {
        profiles_dirs: vec![p(r"C:\Users")],
        user,
        system_dirs: vec![
            p(r"C:\Windows"),
            p(r"C:\Program Files"),
            p(r"C:\Program Files (x86)"),
            p(r"C:\ProgramData"),
        ],
        forge_dirs: vec![p(r"D:\ForgeData\data"), p(r"D:\ForgeData\app")],
        forge_profile: Some(p(r"C:\Users\forge")),
        appdata_allow: vec![],
    }
}

/// The helper's view: user `alice`, default layout, one OneDrive root.
fn helper() -> Reference {
    let mut u = UserFolders::defaults(p(r"C:\Users\alice"));
    u.onedrive_roots = vec![p(r"C:\Users\alice\OneDrive")];
    base(Some(u))
}

/// The helper's view with Documents and Desktop redirected into OneDrive.
fn helper_redirected() -> Reference {
    let mut u = UserFolders::defaults(p(r"C:\Users\alice"));
    u.onedrive_roots = vec![p(r"C:\Users\alice\OneDrive")];
    u.documents = Some(p(r"C:\Users\alice\OneDrive\Documents"));
    u.desktop = Some(p(r"C:\Users\alice\OneDrive\Desktop"));
    base(Some(u))
}

/// Forge's estimate: no user known.
fn forge() -> Reference {
    base(None)
}

fn risk(r: &Reference, path: &str, mode: Mode) -> Risk {
    classify(&p(path), mode, r, &TargetFacts::default()).risk
}

#[test]
fn lexical_refusals() {
    let cases: &[(&str, PathError)] = &[
        ("", PathError::Empty),
        (r"relative\x", PathError::NotAbsolute),
        (r"C:x", PathError::NotAbsolute),
        (r"\x", PathError::NotAbsolute),
        (r"\\server\share\x", PathError::Unc),
        (r"\\?\C:\x", PathError::Device),
        (r"\\.\C:", PathError::Device),
        (r"\??\C:\x", PathError::Device),
        (r"C:\x\GLOBALROOT\y", PathError::Device),
        (r"C:\a\..\b", PathError::DotComponent),
        (r"C:\a\.\b", PathError::DotComponent),
        (r"C:\a\\b", PathError::EmptyComponent),
        (r"C:\a.\b", PathError::TrailingDotOrSpace("a.".into())),
        (r"C:\a \b", PathError::TrailingDotOrSpace("a ".into())),
        (r"C:\a\b:stream", PathError::Stream),
        (r"C:\a\*", PathError::Wildcard('*')),
        (r"C:\a\b?", PathError::Wildcard('?')),
        (r"C:\a|b", PathError::Wildcard('|')),
        ("C:\\a\u{7}b", PathError::Control),
        ("C:\\a\u{202E}fdp.exe", PathError::Format),
        ("C:\\a\u{200B}b", PathError::Format),
        ("C:\\a\u{FEFF}b", PathError::Format),
        ("C:\\a\u{2066}b", PathError::Format),
    ];
    for (input, want) in cases {
        assert_eq!(
            WinPath::parse(input).as_ref().err(),
            Some(want),
            "{input:?}"
        );
    }
    let long = format!(r"C:\{}", "a".repeat(1100));
    assert_eq!(WinPath::parse(&long).err(), Some(PathError::TooLong));
}

#[test]
fn lexical_normalisation() {
    assert_eq!(
        p("c:/Users/alice/Docs/").to_string(),
        r"C:\Users\alice\Docs"
    );
    assert_eq!(p(r"C:\").to_string(), r"C:\");
    assert!(p(r"C:\USERS\Alice\x").starts_with(&p(r"c:\users\alice")));
    assert!(p(r"C:\PROGRA~1\x").has_short_name());
    assert!(!p(r"C:\Program Files\x~y").has_short_name());
}

#[test]
fn forbidden_for_read_and_write() {
    for r in [helper(), forge()] {
        for path in [
            r"C:\",
            r"D:\",
            r"C:\Users",
            r"C:\Users\alice",
            r"C:\Users\forge",
            r"C:\Users\forge\x",
            r"C:\Windows",
            r"C:\Windows\System32",
            r"C:\Program Files\Git",
            r"C:\Program Files (x86)",
            r"C:\ProgramData\ClaudeForge\app",
            r"D:\ForgeData",
            r"D:\ForgeData\data",
            r"D:\ForgeData\data\grants",
            r"D:\$Recycle.Bin\x",
            r"C:\System Volume Information",
            r"C:\Users\alice\AppData",
            r"C:\Users\alice\AppData\Local\Google\Chrome",
            r"C:\Users\alice\.ssh",
            r"C:\Users\alice\.ssh\id_ed25519",
            r"C:\Users\alice\.gnupg",
            r"C:\Users\alice\.aws",
            r"C:\Users\alice\.azure",
            r"C:\Users\alice\.kube",
            r"C:\Users\alice\.docker",
            r"C:\Users\alice\.config\gh",
            r"C:\Users\alice\.config",
            r"C:\Users\alice\.git-credentials",
            r"C:\Users\alice\.claude.json",
            r"C:\Users\alice\.claude",
            r"C:\Users\alice\.claude\.credentials.json",
            r"C:\Users\alice\.claude\settings.json",
        ] {
            for mode in [Mode::Read, Mode::Write] {
                assert_eq!(
                    risk(&r, path, mode),
                    Risk::Forbidden,
                    "{path} {mode:?} (user known: {})",
                    r.user.is_some()
                );
            }
        }
    }
}

#[test]
fn other_profiles_are_forbidden_in_the_helper() {
    let r = helper();
    assert_eq!(
        risk(&r, r"C:\Users\bob\Documents\x", Mode::Read),
        Risk::Forbidden
    );
    assert_eq!(risk(&r, r"C:\Users\bob", Mode::Read), Risk::Forbidden);
    // Forge can't tell whose profile it is: estimates as if it were the user's.
    assert_eq!(
        risk(&forge(), r"C:\Users\bob\Documents\x", Mode::Read),
        Risk::Normal
    );
}

#[test]
fn known_folders_and_their_contents() {
    for r in [helper(), forge()] {
        for k in [
            "Documents",
            "Desktop",
            "Downloads",
            "Pictures",
            "Videos",
            "Music",
        ] {
            let whole = format!(r"C:\Users\alice\{k}");
            assert_eq!(risk(&r, &whole, Mode::Read), Risk::Dangerous, "{whole}");
            let inner = format!(r"C:\Users\alice\{k}\project");
            assert_eq!(risk(&r, &inner, Mode::Read), Risk::Normal, "{inner}");
            assert_eq!(
                risk(&r, &inner, Mode::Write),
                Risk::Elevated,
                "{inner} write"
            );
        }
        for k in ["Downloads", "Pictures", "Videos", "Music"] {
            assert_eq!(
                risk(&r, &format!(r"C:\Users\alice\{k}"), Mode::Write),
                Risk::Dangerous,
                "{k} write"
            );
        }
        assert_eq!(
            risk(&r, r"C:\Users\alice\Documents\taxes\2025", Mode::Read),
            Risk::Normal
        );
        assert_eq!(
            risk(&r, r"C:\Users\alice\GitHub\repo", Mode::Read),
            Risk::Normal
        );
    }
}

#[test]
fn write_is_never_normal() {
    for path in [
        r"C:\Users\alice\Documents\taxes",
        r"D:\Media\x",
        r"C:\Users\alice\GitHub\repo",
    ] {
        assert!(
            risk(&helper(), path, Mode::Write) >= Risk::Elevated,
            "{path}"
        );
    }
}

#[test]
fn write_forbidden_where_the_user_runs_code() {
    let rows = [
        r"C:\Users\alice\Documents\WindowsPowerShell",
        r"C:\Users\alice\Documents\WindowsPowerShell\Microsoft.PowerShell_profile.ps1",
        r"C:\Users\alice\Documents\PowerShell",
        r"C:\Users\alice\Documents",
        r"C:\Users\alice\.gitconfig",
        r"C:\Users\alice\.bashrc",
        r"C:\Users\alice\.bash_profile",
        r"C:\Users\alice\.profile",
        r"C:\Users\alice\.npmrc",
        r"C:\Users\alice\.cargo",
        r"C:\Users\alice\.cargo\config.toml",
        r"C:\Users\alice\.cargo\bin",
        r"C:\Users\alice\.rustup",
        r"C:\Users\alice\.config\git",
        r"C:\Users\alice\.vscode",
        r"C:\Users\alice\.vscode-insiders\extensions",
        r"C:\Users\alice\.local\bin",
        r"C:\Users\alice\.local",
        r"C:\Users\alice\Desktop",
        r"C:\Users\alice\.claude\projects",
        r"C:\Users\alice\.claude\projects\C--work-demo",
    ];
    for r in [helper(), forge()] {
        for path in rows {
            assert_eq!(
                risk(&r, path, Mode::Write),
                Risk::Forbidden,
                "{path} write (user known: {})",
                r.user.is_some()
            );
        }
    }
    // Reading most of them is fine.
    let r = helper();
    assert_eq!(
        risk(&r, r"C:\Users\alice\.cargo\config.toml", Mode::Read),
        Risk::Normal
    );
    assert_eq!(
        risk(&r, r"C:\Users\alice\Desktop", Mode::Read),
        Risk::Dangerous
    );
    // A Desktop sub-folder: write allowed but Elevated, with the script warning.
    let c = classify(
        &p(r"C:\Users\alice\Desktop\notes"),
        Mode::Write,
        &r,
        &TargetFacts::default(),
    );
    assert_eq!(c.risk, Risk::Elevated);
    assert!(
        c.reasons.iter().any(|x| x.contains("double-click")),
        "{c:?}"
    );
    // The helper knows a file from a folder: any file directly in the profile root is write-Forbidden.
    let file = TargetFacts {
        is_dir: Some(false),
        ..Default::default()
    };
    assert_eq!(
        classify(&p(r"C:\Users\alice\notes.txt"), Mode::Write, &r, &file).risk,
        Risk::Forbidden
    );
    let dir = TargetFacts {
        is_dir: Some(true),
        ..Default::default()
    };
    assert_eq!(
        classify(&p(r"C:\Users\alice\scratch"), Mode::Write, &r, &dir).risk,
        Risk::Elevated
    );
}

#[test]
fn redirected_documents_in_onedrive() {
    let r = helper_redirected();
    assert_eq!(
        risk(
            &r,
            r"C:\Users\alice\OneDrive\Documents\PowerShell",
            Mode::Write
        ),
        Risk::Forbidden
    );
    assert_eq!(
        risk(
            &r,
            r"C:\Users\alice\OneDrive\Documents\WindowsPowerShell\x",
            Mode::Write
        ),
        Risk::Forbidden
    );
    assert_eq!(
        risk(&r, r"C:\Users\alice\OneDrive\Documents", Mode::Write),
        Risk::Forbidden
    );
    assert_eq!(
        risk(&r, r"C:\Users\alice\OneDrive", Mode::Write),
        Risk::Forbidden,
        "OneDrive root contains Documents"
    );
    assert_eq!(
        risk(&r, r"C:\Users\alice\OneDrive\Desktop", Mode::Write),
        Risk::Forbidden
    );
    assert_eq!(
        risk(&r, r"C:\Users\alice\OneDrive", Mode::Read),
        Risk::Dangerous
    );
    assert_eq!(
        risk(&r, r"C:\Users\alice\OneDrive\Documents", Mode::Read),
        Risk::Dangerous
    );
    assert_eq!(
        risk(&r, r"C:\Users\alice\OneDrive\Documents\taxes", Mode::Read),
        Risk::Elevated,
        "inside OneDrive"
    );
    // The old location is an ordinary folder now.
    assert_eq!(
        risk(&r, r"C:\Users\alice\Documents\PowerShell", Mode::Write),
        Risk::Elevated
    );
}

#[test]
fn onedrive_without_redirection() {
    let r = helper();
    assert_eq!(
        risk(&r, r"C:\Users\alice\OneDrive", Mode::Read),
        Risk::Dangerous
    );
    assert_eq!(
        risk(&r, r"C:\Users\alice\OneDrive\Photos", Mode::Read),
        Risk::Elevated
    );
    // Forge guesses OneDrive roots by name.
    assert_eq!(
        risk(&forge(), r"C:\Users\alice\OneDrive - Contoso", Mode::Read),
        Risk::Dangerous
    );
    assert_eq!(
        risk(&forge(), r"C:\Users\alice\OneDrive - Contoso\x", Mode::Read),
        Risk::Elevated
    );
}

#[test]
fn claude_projects() {
    for r in [helper(), forge()] {
        assert_eq!(
            risk(&r, r"C:\Users\alice\.claude\projects", Mode::Read),
            Risk::Dangerous
        );
        assert_eq!(
            risk(
                &r,
                r"C:\Users\alice\.claude\projects\C--work-demo",
                Mode::Read
            ),
            Risk::Elevated
        );
        assert_eq!(
            risk(
                &r,
                r"C:\Users\alice\.claude\projects\C--work-demo\abc.jsonl",
                Mode::Read
            ),
            Risk::Elevated
        );
        assert_eq!(
            risk(&r, r"C:\Users\alice\.claude\projects\x", Mode::Write),
            Risk::Forbidden
        );
        assert_eq!(
            risk(&r, r"C:\Users\alice\.claude\hooks", Mode::Read),
            Risk::Forbidden
        );
    }
}

#[test]
fn outside_the_profile() {
    let r = helper();
    assert_eq!(risk(&r, r"D:\Media\Shows", Mode::Read), Risk::Normal);
    assert_eq!(risk(&r, r"D:\Media\Shows", Mode::Write), Risk::Elevated);
    // Above a forbidden folder: forbidden the same way.
    assert_eq!(risk(&r, r"D:\ForgeData", Mode::Read), Risk::Forbidden);
}

#[test]
fn facts_raise_the_risk() {
    let r = helper();
    let path = p(r"C:\Users\alice\Documents\taxes");
    let elsewhere = TargetFacts {
        resolved_elsewhere: true,
        ..Default::default()
    };
    assert_eq!(
        classify(&path, Mode::Read, &r, &elsewhere).risk,
        Risk::Elevated
    );
    let big = TargetFacts {
        entries: Some(60_000),
        ..Default::default()
    };
    assert_eq!(classify(&path, Mode::Read, &r, &big).risk, Risk::Dangerous);
    let code = TargetFacts {
        has_git: true,
        has_scripts: true,
        ..Default::default()
    };
    let c = classify(&path, Mode::Write, &r, &code);
    assert_eq!(c.risk, Risk::Elevated);
    assert!(
        c.reasons.contains(&"contains a git repository".to_string())
            && c.reasons
                .contains(&"contains scripts or programs".to_string()),
        "{c:?}"
    );
    // A short name is only resolved by the helper: Forge marks it.
    assert_eq!(
        risk(&forge(), r"C:\Users\alice\DOCUME~1\x", Mode::Read),
        Risk::Elevated
    );
}

#[test]
fn junction_target_is_what_counts() {
    // The helper classifies the canonical path it resolved: `...\repo\link` -> `C:\Windows`.
    let resolved = p(r"C:\Windows");
    let facts = TargetFacts {
        resolved_elsewhere: true,
        ..Default::default()
    };
    assert_eq!(
        classify(&resolved, Mode::Read, &helper(), &facts).risk,
        Risk::Forbidden
    );
}

#[test]
fn forbidden_reasons_are_plain_words() {
    let c = classify(
        &p(r"C:\Users\alice"),
        Mode::Read,
        &helper(),
        &TargetFacts::default(),
    );
    assert!(c.reason().contains("profile root"), "{c:?}");
    let c = classify(
        &p(r"C:\Users\alice"),
        Mode::Read,
        &forge(),
        &TargetFacts::default(),
    );
    assert!(
        c.reason()
            .contains("profile root; ask for one folder inside it"),
        "{c:?}"
    );
}

#[test]
fn write_warning_detection() {
    assert_eq!(write_warnings(["a.txt", r"sub\b.md"]), (false, false));
    assert_eq!(write_warnings([r"repo\.git\HEAD"]), (true, false));
    assert_eq!(write_warnings(["tools/run.PS1"]), (false, true));
    assert_eq!(write_warnings([r"x\package.json"]), (false, true));
    assert_eq!(write_warnings([r"crate\build.rs"]), (false, true));
    assert_eq!(write_warnings([r"Makefile"]), (false, true));
    assert_eq!(write_warnings([r"app\app.csproj"]), (false, true));
    assert_eq!(write_warnings([r"p\.vscode\tasks.json"]), (false, true));
    assert_eq!(write_warnings([r"p\tasks.json"]), (false, false));
    assert_eq!(write_warnings([r"Start.lnk", r"r\.git"]), (true, true));
}
