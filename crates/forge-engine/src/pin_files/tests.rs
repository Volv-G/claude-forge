use super::*;

struct Dirs {
    root: PathBuf,
    ws: PathBuf,
    att: PathBuf,
    other: PathBuf,
}

impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn dirs(tag: &str) -> Dirs {
    let root = std::env::temp_dir().join(format!("forge-pinfiles-{tag}-{}", rand::random::<u32>()));
    let (ws, att, other) = (root.join("ws"), root.join("att"), root.join("other"));
    for d in [&ws, &att, &other] {
        std::fs::create_dir_all(d).unwrap();
    }
    Dirs { root, ws, att, other }
}

fn roots(d: &Dirs) -> Vec<Root> {
    vec![Root { kind: "workspace", path: canonical(&d.ws).unwrap() }, Root { kind: "attachments", path: canonical(&d.att).unwrap() }]
}

fn check(d: &Dirs, roots: &[Root], input: &str) -> Result<Checked, PinError> {
    check_new_in(roots, &d.ws, Some(&d.att), input)
}

#[test]
fn workspace_relative_stays_relative_and_attachments_relative_becomes_absolute() {
    let d = dirs("rel");
    std::fs::create_dir_all(d.ws.join("cv")).unwrap();
    std::fs::write(d.ws.join("cv").join("a.html"), "x").unwrap();
    std::fs::write(d.att.join("b.pdf"), "x").unwrap();
    let r = roots(&d);
    assert_eq!(check(&d, &r, "cv/a.html").unwrap(), Checked { stored: "cv/a.html".into(), title: None });
    let c = check(&d, &r, "b.pdf").unwrap();
    assert!(Path::new(&c.stored).is_absolute(), "{c:?}");
    assert_eq!(c.title.as_deref(), Some("b.pdf"));
    // An absolute path inside the workspace is stored relative; a folder works too.
    let abs = d.ws.join("cv").to_string_lossy().into_owned();
    assert_eq!(check(&d, &r, &abs).unwrap().stored, "cv");
}

#[test]
fn outside_roots_traversal_and_missing_are_refused() {
    let d = dirs("out");
    std::fs::write(d.other.join("x.txt"), "x").unwrap();
    let r = roots(&d);
    let abs = d.other.join("x.txt").to_string_lossy().into_owned();
    let PinError::Invalid(m) = check(&d, &r, &abs).unwrap_err() else { panic!("expected Invalid") };
    assert!(m.contains("workspace") && m.contains("attachments") && m.contains("pin_roots"), "{m}");
    // `..` out of the workspace in an absolute path.
    let sneaky = format!("{}/../other/x.txt", d.ws.display());
    assert!(matches!(check(&d, &r, &sneaky), Err(PinError::Invalid(_))));
    // Relative `..` finds nothing in the workspace or attachments.
    assert!(check(&d, &r, "../other/x.txt").is_err());
    // A missing file inside a root is NotFound, outside is a refusal.
    assert!(matches!(check(&d, &r, "nope.txt"), Err(PinError::NotFound(_))));
    let missing_out = d.other.join("nope.txt").to_string_lossy().into_owned();
    assert!(matches!(check(&d, &r, &missing_out), Err(PinError::Invalid(_))));
}

#[test]
fn an_extra_root_allows_and_removing_it_stops_resolving() {
    let d = dirs("gone");
    std::fs::write(d.other.join("x.txt"), "hello").unwrap();
    let mut r = roots(&d);
    r.push(Root { kind: "pin_roots", path: canonical(&d.other).unwrap() });
    let abs = d.other.join("x.txt").to_string_lossy().into_owned();
    let c = check(&d, &r, &abs).unwrap();
    let FileState::Ok(f) = locate_in(&r, Path::new(&c.stored)) else { panic!("expected Ok") };
    assert_eq!((f.size, f.is_dir), (5, false));
    // The root is removed later: the same stored path is not allowed any more.
    let r = roots(&d);
    assert!(matches!(locate_in(&r, Path::new(&c.stored)), FileState::NotAllowed(_)));
}

#[test]
fn a_missing_allowed_file_is_missing_not_refused() {
    let d = dirs("miss");
    let r = roots(&d);
    assert_eq!(locate_in(&r, &d.ws.join("gone.txt")), FileState::Missing);
    assert!(matches!(locate_in(&r, &d.other.join("gone.txt")), FileState::NotAllowed(_)));
    assert!(matches!(locate_in(&r, &d.ws.join("..").join("other").join("gone.txt")), FileState::NotAllowed(_)));
}

#[test]
fn a_link_out_of_the_root_does_not_count() {
    let d = dirs("link");
    std::fs::write(d.other.join("secret.txt"), "s").unwrap();
    let link = d.ws.join("out");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&d.other, &link).is_ok();
    #[cfg(windows)]
    let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&d.other).output().map(|o| o.status.success()).unwrap_or(false);
    if !made {
        eprintln!("cannot create a link here; skipped");
        return;
    }
    let r = roots(&d);
    assert!(check(&d, &r, "out/secret.txt").is_err());
    let via = link.join("secret.txt").to_string_lossy().into_owned();
    assert!(matches!(check(&d, &r, &via), Err(PinError::Invalid(_))));
    assert!(matches!(locate_in(&r, &link.join("secret.txt")), FileState::NotAllowed(_)));
}

#[test]
fn absolute_detection() {
    for s in [r"C:\x\y", "c:/x", r"\\srv\share\f", r"\\?\C:\x", "/etc/x"] {
        assert!(is_absolute_str(s), "{s}");
    }
    for s in ["cv/a.html", "a.pdf", r"sub\a.txt", "..\\x"] {
        assert!(!is_absolute_str(s), "{s}");
    }
}

#[test]
fn pin_roots_entries_are_validated() {
    let d = dirs("roots");
    let file = d.other.join("f.txt");
    std::fs::write(&file, "x").unwrap();
    let forbidden = vec![(canonical(&d.att).unwrap(), "Forge's data folder")];
    let profile = canonical(&d.ws).unwrap();
    let ok = |s: &str| check_root(s, &forbidden, Some(&profile));
    assert!(ok(&d.other.to_string_lossy()).is_ok());
    assert!(ok("relative/dir").unwrap_err().contains("absolute"));
    assert!(ok(&d.other.join("nope").to_string_lossy()).unwrap_err().contains("does not exist"));
    assert!(ok(&file.to_string_lossy()).unwrap_err().contains("not a folder"));
    assert!(ok("").is_err());
    // A forbidden folder, a folder inside it, and a parent of it.
    assert!(ok(&d.att.to_string_lossy()).unwrap_err().contains("data folder"));
    std::fs::create_dir_all(d.att.join("sub")).unwrap();
    assert!(ok(&d.att.join("sub").to_string_lossy()).is_err());
    assert!(ok(&d.root.to_string_lossy()).is_err());
    // The profile root and its parents, but not folders inside it.
    assert!(ok(&d.ws.to_string_lossy()).unwrap_err().contains("profile"));
    std::fs::create_dir_all(d.ws.join("sub")).unwrap();
    assert!(ok(&d.ws.join("sub").to_string_lossy()).is_ok());
    // A drive or filesystem root.
    let drive = if cfg!(windows) { r"C:\" } else { "/" };
    assert!(ok(drive).unwrap_err().contains("root"));
}

#[test]
fn content_types_by_extension() {
    let p = |n: &str| content_policy(n, 10);
    assert_eq!((p("a.pdf").mime, p("a.pdf").inline, p("a.pdf").sandbox), ("application/pdf", true, false));
    assert_eq!(p("a.PNG").mime, "image/png");
    assert_eq!(p("a.jpg").mime, "image/jpeg");
    assert_eq!(p("a.jpeg").mime, "image/jpeg");
    assert_eq!(p("a.gif").mime, "image/gif");
    assert_eq!(p("a.webp").mime, "image/webp");
    let h = p("cv.html");
    assert_eq!((h.mime, h.inline, h.sandbox), ("text/html; charset=utf-8", true, true));
    assert!(p("a.htm").sandbox && p("a.svg").sandbox && p("a.svg").inline);
    for (n, m) in [
        ("a.docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        ("a.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        ("a.zip", "application/zip"),
        ("a.bin", "application/octet-stream"),
        ("noext", "application/octet-stream"),
    ] {
        let c = p(n);
        assert_eq!((c.mime, c.inline), (m, false), "{n}");
    }
    // A huge preview type becomes a download.
    assert!(!content_policy("a.pdf", MAX_PREVIEW_BYTES + 1).inline);
}

#[test]
fn content_disposition_carries_the_original_name() {
    assert_eq!(content_disposition(false, "a b.docx"), "attachment; filename=\"a b.docx\"; filename*=UTF-8''a%20b.docx");
    let d = content_disposition(false, "Lebenslauf äö €.pdf");
    assert!(d.starts_with("attachment; "), "{d}");
    assert!(d.contains("filename*=UTF-8''Lebenslauf%20%C3%A4%C3%B6%20%E2%82%AC.pdf"), "{d}");
    assert!(d.contains("filename=\"Lebenslauf __ _.pdf\""), "{d}");
    // Quotes and header-breaking characters never reach the header raw.
    let d = content_disposition(true, "a\"b\r\n;c.pdf");
    assert!(d.starts_with("inline; ") && !d.contains('\r') && !d.contains('\n'), "{d}");
    assert!(d.contains("filename=\"a_b___c.pdf\""), "{d}");
}

#[test]
fn the_sandbox_policy_forbids_scripts_and_network() {
    assert!(SANDBOX_CSP.starts_with("sandbox;") && !SANDBOX_CSP.contains("allow-scripts"));
    assert!(SANDBOX_CSP.contains("default-src 'none'") && SANDBOX_CSP.contains("img-src data:"));
}

#[test]
fn files_in_a_nested_repo_folder_of_the_workspace_pin_in_every_path_spelling() {
    let d = dirs("nested");
    let draft = d.ws.join("private-repo").join("docs").join("draft");
    std::fs::create_dir_all(&draft).unwrap();
    std::fs::create_dir_all(d.ws.join("private-repo").join(".git")).unwrap();
    for n in ["report-draft.html", "report-draft.pdf"] {
        std::fs::write(draft.join(n), "placeholder").unwrap();
    }
    let r = roots(&d);
    let abs = draft.join("report-draft.pdf").to_string_lossy().into_owned();
    let want = Checked { stored: "private-repo/docs/draft/report-draft.pdf".into(), title: None };
    assert_eq!(check(&d, &r, &abs).unwrap(), want);
    assert_eq!(check(&d, &r, &abs.replace('\\', "/")).unwrap(), want);
    assert_eq!(check(&d, &r, "private-repo/docs/draft/report-draft.pdf").unwrap(), want);
    assert_eq!(check(&d, &r, r"private-repo\docs\draft\report-draft.pdf").unwrap(), want);
    // The drive letter's case does not matter on Windows.
    if cfg!(windows) {
        let mut flipped = abs.clone();
        let first = flipped.remove(0);
        flipped.insert(0, if first.is_ascii_uppercase() { first.to_ascii_lowercase() } else { first.to_ascii_uppercase() });
        assert_eq!(check(&d, &r, &flipped).unwrap(), want);
    }
    assert_eq!(check(&d, &r, &draft.join("report-draft.html").to_string_lossy()).unwrap().stored, "private-repo/docs/draft/report-draft.html");
}
