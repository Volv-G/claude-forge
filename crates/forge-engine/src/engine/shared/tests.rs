use super::*;
use crate::shared_library::{EntryKind, Owner};

struct Fx {
    engine: Engine,
    root: PathBuf,
}
impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root); // our own unique folder
    }
}

/// An engine with projects `a` and `b` and one library directory holding `lib-only`.
fn fx(tag: &str) -> Fx {
    let root = std::env::temp_dir().join(format!("forge-shared-eng-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
    let (ws, lib) = (root.join("ws"), root.join("lib"));
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("lib-only.yaml"), "name: lib-only\nnodes:\n  a: { task: { script: x } }\n").unwrap();
    let engine = Engine::new(EngineConfig { data_dir: root.join("data"), pipeline_dirs: vec![lib], component_dirs: vec![], claude_bin: None, max_parallel_agents: 1, max_parallel_tasks: 2, strip_api_key: true, default_workspace: ws.clone() }).unwrap();
    for p in ["A", "B"] {
        engine.projects().create(p, None, &ws, None).unwrap();
    }
    Fx { engine, root }
}

fn req(name: &str, text: &str, actor: LibraryActor) -> PublishRequest {
    PublishRequest { kind: None, name: name.into(), text: text.into(), notes: String::new(), actor, shadow: false, owner: None }
}

fn prime(p: &str) -> LibraryActor {
    LibraryActor::Prime { project: p.into() }
}

fn leaf(name: &str) -> String {
    format!("name: {name}\ndescription: d\nnodes:\n  a: {{ task: {{ script: x }} }}\n")
}

#[test]
fn publish_detects_shadowing_of_builtin_and_library_entries() {
    let f = fx("shadow");
    let e = f.engine.publish_shared(req("dev-loop", &leaf("dev-loop"), prime("a"))).unwrap_err();
    assert!(e.message().contains("would hide the built-in `dev-loop`"), "{e}");
    let e = f.engine.publish_shared(req("lib-only", &leaf("lib-only"), prime("a"))).unwrap_err();
    assert!(e.message().contains("would hide the library entry"), "{e}");
    let mut r = req("dev-loop", &leaf("dev-loop"), LibraryActor::Overseer);
    r.shadow = true;
    assert_eq!(f.engine.publish_shared(r).unwrap().canonical, "shared/dev-loop@1");
    // Every project now resolves plain `dev-loop` to the shared one; `builtin/dev-loop` still works.
    assert_eq!(f.engine.project_library("a").canonical_pipeline("dev-loop").unwrap(), "shared/dev-loop@1");
    assert_eq!(f.engine.project_library("a").canonical_pipeline("builtin/dev-loop").unwrap(), "builtin/dev-loop");
    // `self-improve` is reserved even for the overseer.
    let mut r = req("self-improve", &leaf("self-improve"), LibraryActor::Overseer);
    r.shadow = true;
    assert!(f.engine.publish_shared(r).unwrap_err().message().contains("reserved"));
}

#[test]
fn publish_validates_in_the_neutral_view() {
    let f = fx("neutral");
    f.engine.projects().save_pipeline("a", "helper", &leaf("helper")).unwrap();
    let uses = |to: &str| format!("name: outer\ndescription: d\nnodes:\n  n: {{ pipeline: {to} }}\n");
    // A reference that only the publisher's project resolves.
    let e = f.engine.publish_shared(req("outer", &uses("helper"), prime("a"))).unwrap_err();
    assert!(e.message().contains("references `helper`, which exists only in project `a`: publish `helper` first"), "{e}");
    // `project/` references mean nothing in shared.
    let e = f.engine.publish_shared(req("outer", &uses("project/helper"), prime("a"))).unwrap_err();
    assert!(e.message().contains("`project/` references"), "{e}");
    // After publishing `helper`, it resolves.
    f.engine.publish_shared(req("helper", &leaf("helper"), prime("a"))).unwrap();
    let p = f.engine.publish_shared(req("outer", &uses("helper"), prime("a"))).unwrap();
    assert_eq!(p.canonical, "shared/outer@1");
    let listed = f.engine.library().list_entries();
    let outer = listed.iter().find(|e| e.canonical == "shared/outer@1").unwrap();
    assert_eq!((outer.kind, outer.owner.clone()), (EntryKind::Pipeline, Some(Owner::project("a"))));
    assert!(outer.diagnostics.is_empty(), "{:?}", outer.diagnostics);
    // The event lands in the publisher's project.
    let evs = f.engine.inner.events.recent("a", 10, &Default::default());
    assert!(evs.iter().any(|e| e.r#type == "library.published" && e.data["canonical"] == "shared/outer@1"), "{evs:?}");
}

#[test]
fn pins_are_validated_and_deletes_respect_them() {
    let f = fx("pins");
    f.engine.publish_shared(req("x", &leaf("x"), prime("a"))).unwrap();
    f.engine.publish_shared(req("x", &leaf("x").replace("description: d", "description: e"), prime("a"))).unwrap();
    let patch = |v: Value| ProjectPatch { library: Some(v), ..Default::default() };
    let e = f.engine.patch_project("b", patch(json!({"pins": {"x": 7}})), false).unwrap_err();
    assert!(e.message().contains("shared `x` has no version 7"), "{e}");
    assert!(f.engine.patch_project("b", patch(json!({"pins": {"x": 0}})), false).is_err());
    let p = f.engine.patch_project("b", patch(json!({"pins": {"x": 1}})), false).unwrap();
    assert_eq!(p.library.pins.get("x"), Some(&1));
    assert_eq!(f.engine.project_library("b").canonical_pipeline("x").unwrap(), "shared/x@1");
    assert_eq!(f.engine.project_library("a").canonical_pipeline("x").unwrap(), "shared/x@2");
    assert_eq!(f.engine.shared_pins("x"), [("b".to_string(), 1)]);
    // A project copy mentioning the version is reported on delete.
    f.engine.projects().save_pipeline("b", "user", "name: user\nnodes:\n  n: { pipeline: shared/x@2 }\n").unwrap();
    let e = f.engine.delete_shared("x", Some(1), &prime("a"), DeleteMode::default()).unwrap_err();
    assert!(e.message().contains("pinned by `b` (v1)"), "{e}");
    let d = f.engine.delete_shared("x", Some(2), &prime("a"), DeleteMode::default()).unwrap();
    assert_eq!(d.deleted.versions, [2]);
    assert_eq!(d.mentioned_by, ["project/user (b)"]);
    // Unpin with null: back to latest (now v1).
    let p = f.engine.patch_project("b", patch(json!({"pins": {"x": null}})), false).unwrap();
    assert!(p.library.pins.is_empty());
    assert_eq!(f.engine.project_library("b").canonical_pipeline("x").unwrap(), "shared/x@1");
}
