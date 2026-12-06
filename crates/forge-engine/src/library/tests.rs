use super::*;
use crate::shared_library::{LibraryActor, PublishRequest, SharedLibrary};
use forge_pipeline::library::{ORIGIN_BUILTIN, ORIGIN_LIBRARY, ORIGIN_PROJECT, ORIGIN_SHARED};

/// A unique folder of this test (deleted at the end by the test itself).
fn root(tag: &str) -> PathBuf {
    let r = std::env::temp_dir().join(format!("forge-lib-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
    std::fs::create_dir_all(&r).unwrap();
    r
}

fn leaf(name: &str, marker: &str) -> String {
    format!("name: {name}\ndescription: {marker}\nnodes:\n  a: {{ task: {{ script: x }} }}\n")
}

fn publish(store: &SharedLibrary, name: &str, text: &str) -> u32 {
    let req = PublishRequest { kind: None, name: name.into(), text: text.into(), notes: String::new(), actor: LibraryActor::Overseer, shadow: true, owner: None };
    store.publish(req, None, |_, _| vec![]).unwrap().version
}

static BUILTIN: &[(&str, &str)] = &[
    ("core", "name: core\ndescription: builtin\nnodes:\n  a: { task: { script: x } }\n"),
    ("theirs", "name: theirs\ndescription: builtin\nnodes:\n  a: { task: { script: y } }\n"),
    ("dev", "name: dev\ndescription: builtin\nnodes:\n  a: { task: { script: y } }\n"),
];

struct Fixture {
    root: PathBuf,
    project: PathBuf,
    library: PathBuf,
    store: SharedLibrary,
}

impl Fixture {
    fn new(tag: &str) -> Fixture {
        let root = root(tag);
        let (project, library) = (root.join("project"), root.join("library"));
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&library).unwrap();
        let store = SharedLibrary::new(&root.join("data"));
        Fixture { root, project, library, store }
    }
    fn view(&self, pins: &[(&str, u32)]) -> FileLibrary {
        let pins = pins.iter().map(|(n, v)| (n.to_string(), *v)).collect();
        FileLibrary::new(vec![self.project.clone(), self.library.clone()], vec![], BUILTIN)
            .with_project_dirs(1)
            .with_shared(SharedView { root: self.store.root().to_path_buf(), pins })
    }
    fn neutral(&self) -> FileLibrary {
        FileLibrary::new(vec![self.library.clone()], vec![], BUILTIN).with_shared(SharedView { root: self.store.root().to_path_buf(), pins: IndexMap::new() })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn marker(lib: &FileLibrary, r: &str) -> Option<String> {
    lib.get(r).and_then(|s| s.description)
}

#[test]
fn lookup_order_project_shared_library_builtin() {
    let f = Fixture::new("order");
    for (name, scopes) in [("a", "psl"), ("b", "sl"), ("c", "l")] {
        if scopes.contains('p') {
            std::fs::write(f.project.join(format!("{name}.yaml")), leaf(name, "project")).unwrap();
        }
        if scopes.contains('s') {
            publish(&f.store, name, &leaf(name, "shared"));
        }
        if scopes.contains('l') {
            std::fs::write(f.library.join(format!("{name}.yaml")), leaf(name, "library")).unwrap();
        }
    }
    let lib = f.view(&[]);
    assert_eq!(marker(&lib, "a").as_deref(), Some("project"));
    assert_eq!(marker(&lib, "b").as_deref(), Some("shared"));
    assert_eq!(marker(&lib, "c").as_deref(), Some("library"));
    assert_eq!(marker(&lib, "core").as_deref(), Some("builtin"));
    // Scoped references reach every copy.
    assert_eq!(marker(&lib, "shared/a").as_deref(), Some("shared"));
    assert_eq!(marker(&lib, "library/a").as_deref(), Some("library"));
    assert_eq!(marker(&lib, "project/a").as_deref(), Some("project"));
    assert_eq!(marker(&lib, "builtin/core").as_deref(), Some("builtin"));
    assert_eq!(marker(&lib, "builtin/a"), None);
    // Origins and canonical ids.
    assert_eq!(lib.origin("a"), Some(ORIGIN_PROJECT));
    assert_eq!(lib.origin("b"), Some(ORIGIN_SHARED));
    assert_eq!(lib.origin("c"), Some(ORIGIN_LIBRARY));
    assert_eq!(lib.origin("core"), Some(ORIGIN_BUILTIN));
    assert_eq!(lib.origin("nope"), None);
    assert_eq!(lib.canonical("a").as_deref(), Some("project/a"));
    assert_eq!(lib.canonical("b").as_deref(), Some("shared/b@1"));
    assert_eq!(lib.canonical("c").as_deref(), Some("library/c"));
    assert_eq!(lib.canonical("core").as_deref(), Some("builtin/core"));
    // `project/` only inside a project.
    assert!(f.neutral().resolve_error("project/a").unwrap().contains("only work inside a project"));
    assert_eq!(marker(&f.neutral(), "a").as_deref(), Some("shared"));
}

#[test]
fn pins_latest_and_exact_versions() {
    let f = Fixture::new("pins");
    assert_eq!(publish(&f.store, "dev", &leaf("dev", "one")), 1);
    assert_eq!(publish(&f.store, "dev", &leaf("dev", "two")), 2);
    // Latest by default (it shadows the built-in `dev`).
    assert_eq!(marker(&f.view(&[]), "dev").as_deref(), Some("two"));
    // A pin applies to `dev` and `shared/dev`, not to `@N`.
    let pinned = f.view(&[("dev", 1)]);
    assert_eq!(marker(&pinned, "dev").as_deref(), Some("one"));
    assert_eq!(marker(&pinned, "shared/dev").as_deref(), Some("one"));
    assert_eq!(marker(&pinned, "shared/dev@2").as_deref(), Some("two"));
    assert_eq!(marker(&pinned, "dev@2").as_deref(), Some("two"));
    assert_eq!(pinned.canonical("dev").as_deref(), Some("shared/dev@1"));
    assert!(pinned.resolve_error("dev@7").unwrap().contains("has no version 7"));
    // A pinned version that is gone fails loudly instead of falling back to the built-in.
    let gone = f.view(&[("dev", 9)]);
    assert_eq!(gone.get("dev"), None);
    assert!(gone.resolve_error("dev").unwrap().contains("pinned to shared v9, which no longer exists"));
    let gone = f.view(&[("vanished", 3)]);
    assert!(gone.resolve_error("vanished").unwrap().contains("pinned to shared v3"));
    // With every version deleted, plain names fall through to the built-in.
    f.store.delete("dev", None, &LibraryActor::Overseer, Default::default(), &[]).unwrap();
    assert_eq!(marker(&f.view(&[]), "dev").as_deref(), Some("builtin"));
    assert!(f.view(&[]).resolve_error("shared/dev").is_some());
}

#[test]
fn listing_marks_effective_and_shadowed_entries() {
    let f = Fixture::new("list");
    std::fs::write(f.project.join("theirs.yaml"), leaf("theirs", "project")).unwrap();
    publish(&f.store, "theirs", &leaf("theirs", "shared"));
    publish(&f.store, "solo", &leaf("solo", "shared"));
    let lib = f.view(&[]);
    let all = lib.list_entries();
    let find = |id: &str| all.iter().find(|e| e.canonical == id).unwrap_or_else(|| panic!("{id}: {:?}", all.iter().map(|e| &e.canonical).collect::<Vec<_>>()));
    let p = find("project/theirs");
    assert!(p.effective && p.shadowed_by.is_none());
    let s = find("shared/theirs@1");
    assert!(!s.effective);
    assert_eq!(s.shadowed_by, Some(Scope::Project));
    assert_eq!((s.version, s.latest, s.pinned), (Some(1), Some(1), None));
    assert_eq!(s.owner, Some(Owner::forge()));
    assert_eq!(find("builtin/theirs").shadowed_by, Some(Scope::Project));
    assert!(find("shared/solo@1").effective);
    assert!(find("builtin/core").effective);
    // list_pipelines: one effective entry per name.
    let names: Vec<String> = lib.list_pipelines().into_iter().map(|e| e.canonical).collect();
    assert!(names.contains(&"project/theirs".to_string()) && names.contains(&"shared/solo@1".to_string()), "{names:?}");
    assert!(!names.contains(&"builtin/theirs".to_string()), "{names:?}");
    // The detail names the scope and canonical id.
    let d = lib.pipeline("shared/theirs").unwrap();
    assert_eq!((d.scope, d.canonical.as_str(), d.version), (Scope::Shared, "shared/theirs@1", Some(1)));
}

#[test]
fn validation_uses_canonical_ids_per_entry() {
    let f = Fixture::new("cycle");
    // A project copy of `dev` that embeds plain `dev` (itself): a cycle at the first level.
    std::fs::write(f.project.join("dev.yaml"), "name: dev\nnodes:\n  n: { pipeline: dev }\n").unwrap();
    let lib = f.view(&[]);
    let d = lib.pipeline("dev").unwrap().diagnostics;
    assert!(d.iter().any(|d| d.message.contains("pipeline cycle: project/dev → project/dev")), "{d:?}");
    // Wrapping the built-in is not a cycle.
    std::fs::write(f.project.join("dev.yaml"), "name: dev\nnodes:\n  n: { pipeline: builtin/dev }\n").unwrap();
    assert!(f.view(&[]).pipeline("dev").unwrap().diagnostics.is_empty());
}

#[test]
fn shared_references_never_leave_the_shared_folder() {
    let f = Fixture::new("escape");
    // A `meta.json` and `v1.yaml` next to the shared folder that a path name would reach.
    let outside = f.store.root().parent().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("meta.json"), r#"{"name": "outside", "owner": "forge", "latest": 1, "last_version": 1, "versions": [{"version": 1, "published_at": "2026-01-01T00:00:00Z", "published_by": {"kind": "user", "name": "x"}, "sha256": ""}]}"#).unwrap();
    std::fs::write(outside.join("v1.yaml"), leaf("outside", "secret")).unwrap();
    let lib = f.view(&[]);
    for r in ["shared/..@1", r"shared/..\outside@1", r"..\outside@1", "shared/../outside@1", "shared/Outside@1", "shared/.@1"] {
        assert_eq!(lib.get(r), None, "{r}");
        assert!(lib.resolve_error(r).is_some(), "{r}");
    }
    assert!(shared_library::read_meta(f.store.root(), r"..\outside").is_none());
    assert!(shared_library::read_meta(f.store.root(), "..").is_none());
}

#[test]
fn names_without_versions_stay_listed() {
    let f = Fixture::new("emptyname");
    publish(&f.store, "gone", &leaf("gone", "shared"));
    f.store.delete("gone", None, &LibraryActor::Overseer, Default::default(), &[]).unwrap();
    let all = f.view(&[]).list_entries();
    let e = all.iter().find(|e| e.name == "gone").expect("the owned name is listed");
    assert_eq!((e.scope, e.version, e.effective, e.owner.clone()), (Scope::Shared, None, false, Some(Owner::forge())));
    assert!(e.diagnostics.is_empty());
    // It is not a pipeline a plain name reaches.
    assert!(!f.view(&[]).list_pipelines().iter().any(|e| e.name == "gone"));
}
