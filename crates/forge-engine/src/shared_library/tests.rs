use super::*;

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0); // our own unique folder
    }
}

fn store(tag: &str) -> (SharedLibrary, Dir) {
    let d = std::env::temp_dir().join(format!("forge-shared-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
    std::fs::create_dir_all(&d).unwrap();
    (SharedLibrary::new(&d), Dir(d))
}

fn text(name: &str, n: u32) -> String {
    format!("name: {name}\ndescription: v{n}\nnodes:\n  a: {{ task: {{ script: \"echo {n}\" }} }}\n")
}

fn prime(p: &str) -> LibraryActor {
    LibraryActor::Prime { project: p.into() }
}

fn admin() -> LibraryActor {
    LibraryActor::Admin { user: "ann".into() }
}

fn req(name: &str, text: &str, actor: LibraryActor) -> PublishRequest {
    PublishRequest { kind: None, name: name.into(), text: text.into(), notes: "n".into(), actor, shadow: false, owner: None }
}

fn ok(_: &ComponentSpec, _: &str) -> Vec<Diagnostic> {
    vec![]
}

#[test]
fn versions_are_monotonic_never_reused_and_identical_text_is_a_no_op() {
    let (s, _d) = store("versions");
    let p1 = s.publish(req("x", &text("x", 1), prime("a")), None, ok).unwrap();
    assert_eq!((p1.version, p1.canonical.as_str(), p1.unchanged), (1, "shared/x@1", false));
    assert_eq!(p1.owner, Owner::project("a"));
    let same = s.publish(req("x", &text("x", 1), prime("a")), None, ok).unwrap();
    assert_eq!((same.version, same.unchanged), (1, true));
    assert_eq!(s.publish(req("x", &text("x", 2), prime("a")), None, ok).unwrap().version, 2);
    // Delete the latest: latest falls back, and the next publish doesn't reuse 2.
    s.delete("x", Some(2), &prime("a"), DeleteMode::default(), &[]).unwrap();
    assert_eq!(s.meta("x").unwrap().latest, Some(1));
    assert_eq!(s.publish(req("x", &text("x", 3), prime("a")), None, ok).unwrap().version, 3);
    assert_eq!(s.text("x", 1).unwrap(), text("x", 1));
    assert!(s.text("x", 2).is_none());
    let meta = s.meta("x").unwrap();
    assert_eq!(meta.versions.iter().map(|v| v.version).collect::<Vec<_>>(), [1, 3]);
    assert_eq!(meta.versions[0].published_by, Publisher { kind: "prime".into(), name: "prime".into(), project: Some("a".into()) });
}

#[test]
fn owner_rules() {
    let (s, _d) = store("owner");
    s.publish(req("x", &text("x", 1), prime("a")), None, ok).unwrap();
    // Prime of another project can neither publish to nor delete from `x`.
    let e = s.publish(req("x", &text("x", 2), prime("b")), None, ok).unwrap_err();
    assert!(matches!(&e, LibraryError::Conflict(m) if m.contains("owned by project `a`")), "{e}");
    let e = s.delete("x", Some(1), &prime("b"), DeleteMode::default(), &[]).unwrap_err();
    assert!(e.message().contains("owned by project `a`"), "{e}");
    // The overseer can; only admins and the overseer may change the owner.
    assert_eq!(s.publish(req("x", &text("x", 2), LibraryActor::Overseer), None, ok).unwrap().owner, Owner::project("a"));
    let mut r = req("x", &text("x", 3), prime("a"));
    r.owner = Some(Owner::forge());
    assert!(s.publish(r, None, ok).unwrap_err().message().contains("only admins and the overseer can set the owner"));
    let mut r = req("x", &text("x", 3), LibraryActor::Overseer);
    r.owner = Some(Owner::forge());
    assert_eq!(s.publish(r, None, ok).unwrap().owner, Owner::forge());
    assert!(s.publish(req("x", &text("x", 4), prime("a")), None, ok).unwrap_err().message().contains("owned by forge"));
    // New names by admins belong to forge.
    assert_eq!(s.publish(req("y", &text("y", 1), admin()), None, ok).unwrap().owner, Owner::forge());
    // The owner survives deleting every version; only purge frees the name.
    s.delete("x", None, &LibraryActor::Overseer, DeleteMode::default(), &[]).unwrap();
    let m = s.meta("x").unwrap();
    assert_eq!((m.latest, m.owner.clone()), (None, Owner::forge()));
    assert!(s.publish(req("x", &text("x", 5), prime("b")), None, ok).is_err());
    assert!(s.delete("x", None, &LibraryActor::Overseer, DeleteMode { purge: true, force: false }, &[]).unwrap_err().message().contains("only admins"));
    assert!(s.delete("x", None, &admin(), DeleteMode { purge: true, force: false }, &[]).unwrap().purged);
    assert!(s.meta("x").is_none());
    assert_eq!(s.publish(req("x", &text("x", 6), prime("b")), None, ok).unwrap().owner, Owner::project("b"));
}

#[test]
fn shadow_reserved_kinds_and_validation() {
    let (s, _d) = store("shadow");
    // Hiding a built-in or library entry needs `shadow`, which Prime may not set.
    for what in ["built-in", "library entry"] {
        let e = s.publish(req("dev-loop", &text("dev-loop", 1), prime("a")), Some(what), ok).unwrap_err();
        assert!(e.message().contains(&format!("would hide the {what}")), "{e}");
        let mut r = req("dev-loop", &text("dev-loop", 1), prime("a"));
        r.shadow = true;
        assert!(s.publish(r, Some(what), ok).unwrap_err().message().contains("only admins and the overseer can publish with `shadow`"));
    }
    let mut r = req("dev-loop", &text("dev-loop", 1), LibraryActor::Overseer);
    r.shadow = true;
    assert_eq!(s.publish(r, Some("built-in"), ok).unwrap().version, 1);
    // Reserved names, also with `shadow`.
    for name in RESERVED_NAMES {
        let mut r = req(name, &text(name, 1), admin());
        r.shadow = true;
        assert!(s.publish(r, None, ok).unwrap_err().message().contains("reserved"), "{name}");
    }
    // One namespace across kinds.
    let comp = "name: c\ninputs: [{ name: q }]\ntask: { script: \"echo {{ inputs.q }}\" }\n";
    assert_eq!(s.publish(req("c", comp, prime("a")), None, ok).unwrap().version, 1);
    assert_eq!(s.meta("c").unwrap().kind, EntryKind::Component);
    assert!(s.publish(req("c", &text("c", 1), prime("a")), None, ok).unwrap_err().message().contains("holds a component"));
    let mut r = req("d", comp.replace("name: c", "name: d").as_str(), prime("a"));
    r.kind = Some(EntryKind::Pipeline);
    assert!(s.publish(r, None, ok).unwrap_err().message().contains("is a component, not a pipeline"));
    // Text problems.
    assert!(s.publish(req("x", "nodes: [", prime("a")), None, ok).unwrap_err().message().contains("doesn't parse"));
    assert!(s.publish(req("x", &text("other", 1), prime("a")), None, ok).unwrap_err().message().contains("differs"));
    assert!(s.publish(req("Bad Name", &text("x", 1), prime("a")), None, ok).unwrap_err().message().contains("invalid name"));
    let big = format!("{}# {}\n", text("x", 1), "x".repeat(MAX_SHARED_TEXT));
    assert!(s.publish(req("x", &big, prime("a")), None, ok).unwrap_err().message().contains("too large"));
    // Validation errors block (and nothing is written); warnings come back.
    let e = s.publish(req("x", &text("x", 1), prime("a")), None, |_, id| vec![Diagnostic { path: "nodes/a".into(), message: format!("broken in {id}") }]).unwrap_err();
    assert!(e.message().contains("nodes/a: broken in shared/x@1"), "{e}");
    assert!(s.meta("x").is_none());
    let p = s
        .publish(req("x", "name: x\nnodes:\n  a: { task: { script: x } }\n", prime("a")), None, |_, _| vec![Diagnostic { path: "/".into(), message: format!("{WARNING_PREFIX}hm") }])
        .unwrap();
    let w: Vec<&str> = p.warnings.iter().map(|d| d.message.as_str()).collect();
    assert!(w.iter().any(|m| m.contains("hm")) && w.iter().any(|m| m.contains("no `description`")), "{w:?}");
}

#[test]
fn pinned_versions_need_force() {
    let (s, _d) = store("pinned");
    s.publish(req("x", &text("x", 1), prime("a")), None, ok).unwrap();
    s.publish(req("x", &text("x", 2), prime("a")), None, ok).unwrap();
    let pins = vec![("b".to_string(), 1)];
    let e = s.delete("x", Some(1), &prime("a"), DeleteMode::default(), &pins).unwrap_err();
    assert!(e.message().contains("pinned by `b` (v1)"), "{e}");
    assert!(s.delete("x", Some(1), &prime("a"), DeleteMode { force: true, purge: false }, &pins).unwrap_err().message().contains("only admins"));
    // An unpinned version goes.
    assert_eq!(s.delete("x", Some(2), &prime("a"), DeleteMode::default(), &pins).unwrap().versions, [2]);
    assert_eq!(s.delete("x", Some(1), &admin(), DeleteMode { force: true, purge: false }, &pins).unwrap().versions, [1]);
    assert!(s.delete("x", Some(1), &admin(), DeleteMode::default(), &[]).unwrap_err().message().contains("no version 1"));
    assert!(matches!(s.delete("nope", None, &admin(), DeleteMode::default(), &[]), Err(LibraryError::NotFound(_))));
}
