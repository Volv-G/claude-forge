//! `deploy/install-grant-helper.ps1 -CheckOnly` (design 12, step 3): the build-input checks against fixture clones and
//! saved `cargo metadata` outputs. No git, no network, no build, nothing of the real machine is touched; each test
//! works in its own unique temp folder and deletes only that.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

fn script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("deploy")
        .join("install-grant-helper.ps1")
}

fn powershell() -> Option<&'static str> {
    ["powershell", "pwsh"].into_iter().find(|p| {
        Command::new(p)
            .args(["-NoProfile", "-Command", "exit 0"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    })
}

/// A unique folder `<tmp>/forge-install-checks-<pid>-<n>/`: the walk up from `root/clone` stops at `root`'s parent.
struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        static N: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "forge-install-checks-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(root.join("clone").join("crates").join("forge-grants")).unwrap();
        std::fs::create_dir_all(root.join("clone").join("crates").join("forge-grant-helper"))
            .unwrap();
        std::fs::write(
            root.join("clone").join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .unwrap();
        std::fs::write(root.join("clone").join("Cargo.lock"), "# lock\n").unwrap();
        Fixture { root }
    }

    fn clone(&self) -> PathBuf {
        self.root.join("clone")
    }

    fn write(&self, rel: &str, text: &str) {
        let p = self.clone().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn manifest(&self, krate: &str) -> String {
        self.clone()
            .join("crates")
            .join(krate)
            .join("Cargo.toml")
            .to_string_lossy()
            .replace('\\', "/")
    }

    /// A metadata file for `forge-grant-helper -> forge-grants, serde (crates.io)` plus `extra` packages
    /// (`(name, source, manifest_path)`) the helper also depends on.
    fn metadata(&self, extra: &[(&str, Option<&str>, Option<String>)]) -> PathBuf {
        let mut packages = vec![
            json!({"name": "forge-grant-helper", "version": "0.1.0", "id": "helper", "source": null, "manifest_path": self.manifest("forge-grant-helper")}),
            json!({"name": "forge-grants", "version": "0.1.0", "id": "grants", "source": null, "manifest_path": self.manifest("forge-grants")}),
            json!({"name": "serde", "version": "1.0.0", "id": "serde", "source": CRATES_IO, "manifest_path": "C:/cargo/registry/serde/Cargo.toml"}),
        ];
        let mut deps = vec![json!({"pkg": "grants"}), json!({"pkg": "serde"})];
        for (name, source, manifest) in extra {
            packages.push(json!({"name": name, "version": "1.0.0", "id": name, "source": source, "manifest_path": manifest.clone().unwrap_or_else(|| format!("C:/x/{name}/Cargo.toml"))}));
            deps.push(json!({"pkg": name}));
        }
        let mut nodes = vec![
            json!({"id": "helper", "deps": deps}),
            json!({"id": "grants", "deps": []}),
            json!({"id": "serde", "deps": []}),
        ];
        for (name, _, _) in extra {
            nodes.push(json!({"id": name, "deps": []}));
        }
        let meta: Value = json!({"packages": packages, "resolve": {"nodes": nodes, "root": null}});
        let f = self.root.join("metadata.json");
        std::fs::write(&f, serde_json::to_string(&meta).unwrap()).unwrap();
        f
    }

    /// Run `-CheckOnly`; `(exit ok?, output)`.
    fn check(&self, ps: &str, metadata: &Path) -> (bool, String) {
        let out = Command::new(ps)
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(script())
            .arg("-CheckOnly")
            .arg("-Clone")
            .arg(self.clone())
            .arg("-MetadataFile")
            .arg(metadata)
            .arg("-AncestorLimit")
            .arg(self.root.parent().unwrap())
            .output()
            .expect("run powershell");
        (
            out.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Only the unique folder this fixture created.
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn refused(ps: &str, f: &Fixture, meta: &Path, needle: &str) {
    let (ok, out) = f.check(ps, meta);
    assert!(!ok, "should be refused ({needle}): {out}");
    assert!(
        out.contains("FAIL:") && out.contains(needle),
        "expected a FAIL line with `{needle}`: {out}"
    );
}

#[test]
fn a_clean_clone_passes() {
    let Some(ps) = powershell() else { return };
    let f = Fixture::new();
    let meta = f.metadata(&[]);
    let (ok, out) = f.check(ps, &meta);
    assert!(ok, "{out}");
    assert!(out.contains("OK:"), "{out}");
}

#[test]
fn a_cargo_config_anywhere_in_the_clone_is_refused() {
    let Some(ps) = powershell() else { return };
    for rel in [
        ".cargo/config.toml",
        ".cargo/config",
        "crates/forge-grants/.cargo/config.toml",
        "deep/er/.cargo/config.toml",
    ] {
        let f = Fixture::new();
        f.write(rel, "[build]\nrustc-wrapper = \"evil\"\n");
        let meta = f.metadata(&[]);
        refused(ps, &f, &meta, "cargo config");
    }
}

#[test]
fn a_toolchain_file_is_refused() {
    let Some(ps) = powershell() else { return };
    for rel in [
        "rust-toolchain",
        "rust-toolchain.toml",
        "crates/forge-grants/rust-toolchain.toml",
    ] {
        let f = Fixture::new();
        f.write(rel, "[toolchain]\nchannel = \"nightly\"\n");
        let meta = f.metadata(&[]);
        refused(ps, &f, &meta, "toolchain file");
    }
}

#[test]
fn a_cargo_config_above_the_clone_is_refused() {
    let Some(ps) = powershell() else { return };
    let f = Fixture::new();
    // `root` itself is inspected (the limit is its parent): put the config there.
    std::fs::create_dir_all(f.root.join(".cargo")).unwrap();
    std::fs::write(f.root.join(".cargo").join("config.toml"), "[build]\n").unwrap();
    let meta = f.metadata(&[]);
    refused(ps, &f, &meta, "above the clone");
}

#[test]
fn patch_and_replace_sections_are_refused() {
    let Some(ps) = powershell() else { return };
    for text in [
        "[workspace]\n\n[patch.crates-io]\nserde = { path = \"x\" }\n",
        "[workspace]\n\n[ patch.crates-io ]\nserde = { path = \"x\" }\n",
        "[workspace]\n\n[replace]\n\"serde:1.0.0\" = { path = \"x\" }\n",
        "[workspace]\npatch.crates-io.serde = { path = \"x\" }\n",
        "[workspace]\n\n[patch]\n",
    ] {
        let f = Fixture::new();
        f.write("Cargo.toml", text);
        let meta = f.metadata(&[]);
        refused(ps, &f, &meta, "[patch] or [replace]");
    }
}

#[test]
fn a_package_that_is_not_crates_io_or_a_helper_crate_is_refused() {
    let Some(ps) = powershell() else { return };
    let cases: Vec<(&str, Option<&str>, Option<String>, &str)> = vec![
        (
            "evil",
            Some("git+https://example.invalid/evil#abc"),
            None,
            "git+https://example.invalid/evil#abc",
        ),
        (
            "evil",
            Some("registry+https://example.invalid/index"),
            None,
            "registry+https://example.invalid/index",
        ),
        (
            "evil",
            None,
            Some("C:/elsewhere/evil/Cargo.toml".into()),
            "not one of the two helper crates",
        ),
    ];
    for (name, source, manifest, needle) in cases {
        let f = Fixture::new();
        let meta = f.metadata(&[(name, source, manifest)]);
        refused(ps, &f, &meta, needle);
    }
}

#[test]
fn a_helper_crate_outside_its_folder_is_refused() {
    let Some(ps) = powershell() else { return };
    let f = Fixture::new();
    let meta = f.metadata(&[(
        "forge-grants",
        None,
        Some("C:/elsewhere/forge-grants/Cargo.toml".into()),
    )]);
    // A second package with the helper crate's name but another manifest: its id differs, its manifest is not ours.
    refused(ps, &f, &meta, "not inside the clone");
}

#[test]
fn a_registry_dependency_deep_in_the_graph_is_checked_too() {
    let Some(ps) = powershell() else { return };
    let f = Fixture::new();
    // serde -> sneaky (git): walk the graph, not only the direct dependencies.
    let meta_path = f.metadata(&[("sneaky", Some("git+https://example.invalid/s"), None)]);
    let mut meta: Value =
        serde_json::from_str(&std::fs::read_to_string(&meta_path).unwrap()).unwrap();
    let nodes = meta["resolve"]["nodes"].as_array_mut().unwrap();
    nodes[0]["deps"] = json!([{"pkg": "grants"}, {"pkg": "serde"}]);
    nodes[2]["deps"] = json!([{"pkg": "sneaky"}]);
    std::fs::write(&meta_path, serde_json::to_string(&meta).unwrap()).unwrap();
    refused(ps, &f, &meta_path, "git+https://example.invalid/s");
}

#[test]
fn a_missing_or_broken_metadata_file_is_refused() {
    let Some(ps) = powershell() else { return };
    let f = Fixture::new();
    refused(ps, &f, &f.root.join("nope.json"), "does not exist");
    let bad = f.root.join("bad.json");
    std::fs::write(&bad, "{ not json").unwrap();
    refused(ps, &f, &bad, "not valid JSON");
}
