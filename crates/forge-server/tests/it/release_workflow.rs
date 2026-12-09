//! The grant-helper release workflow (.github/workflows/grant-helper-release.yml): no actionlint here, so this checks
//! that it parses and that the properties the security story relies on are there (tag trigger, clean locked build,
//! SHA256SUMS, provenance attestation, minimal permissions).

use serde_yaml::Value;
use std::path::PathBuf;

fn workflow_text() -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(".github")
        .join("workflows")
        .join("grant-helper-release.yml");
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn workflow() -> Value {
    serde_yaml::from_str(&workflow_text()).expect("the workflow is valid YAML")
}

fn get<'a>(v: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(v, |v, k| {
        v.get(*k)
            .unwrap_or_else(|| panic!("missing `{}` in {path:?}", k))
    })
}

fn steps_text(job: &Value) -> String {
    serde_yaml::to_string(get(job, &["steps"])).unwrap()
}

#[test]
fn triggers_on_grant_helper_tags_and_manual_dispatch() {
    let w = workflow();
    let on = get(&w, &["on"]);
    let tags: Vec<&str> = get(on, &["push", "tags"])
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(|t| t.as_str())
        .collect();
    assert_eq!(tags, vec!["grant-helper-v*"]);
    assert!(on.get("workflow_dispatch").is_some());
    // Only tags: a branch push must not release.
    assert!(get(on, &["push"]).get("branches").is_none());
}

#[test]
fn builds_the_helper_clean_and_locked_on_windows() {
    let w = workflow();
    let build = get(&w, &["jobs", "build"]);
    assert_eq!(get(build, &["runs-on"]).as_str(), Some("windows-latest"));
    let text = steps_text(build);
    assert!(text.contains("cargo +stable build --release --locked -p forge-grant-helper"));
    // The repo's linker config is removed, the environment scrubbed, the installer's checks reused.
    assert!(text.contains("Remove-Item -LiteralPath .cargo"));
    assert!(
        text.contains("RUSTC_WRAPPER") && text.contains("RUSTFLAGS") && text.contains("CARGO_")
    );
    assert!(text.contains("install-grant-helper.ps1 -CheckOnly"));
    assert!(text.contains("SHA256SUMS") && text.contains("forge-grant-helper-$number.exe"));
    assert!(text.contains("--version"));
}

#[test]
fn publishes_with_attestation_and_least_privilege() {
    let w = workflow();
    // The default is read-only; write rights exist only in the publish job.
    assert_eq!(get(&w, &["permissions", "contents"]).as_str(), Some("read"));
    assert!(w.get("permissions").unwrap().get("id-token").is_none());
    assert!(get(&w, &["jobs", "build"]).get("permissions").is_none());
    let publish = get(&w, &["jobs", "publish"]);
    assert_eq!(
        get(publish, &["permissions", "id-token"]).as_str(),
        Some("write")
    );
    assert_eq!(
        get(publish, &["permissions", "attestations"]).as_str(),
        Some("write")
    );
    assert_eq!(
        get(publish, &["permissions", "contents"]).as_str(),
        Some("write")
    );
    let text = steps_text(publish);
    assert!(text.contains("actions/attest-build-provenance@"));
    // Both the versioned and the stable asset name are attested subjects.
    let subject = text
        .split("subject-path:")
        .nth(1)
        .expect("subject-path")
        .split("- ")
        .next()
        .unwrap();
    assert!(
        subject.contains("dist/forge-grant-helper-*.exe"),
        "{subject}"
    );
    assert!(subject.contains("dist/forge-grant-helper.exe"), "{subject}");
    assert!(text.contains("gh release create"));
    assert!(text.contains("dist/SHA256SUMS"));
    // Attest before the release is created.
    assert!(
        text.find("attest-build-provenance").unwrap() < text.find("gh release create").unwrap()
    );
}

#[test]
fn untrusted_values_reach_scripts_through_env_not_expressions() {
    // `${{ ... }}` inside a `run:` block would let a tag name inject commands.
    let w = workflow();
    for job in ["build", "publish"] {
        for step in get(&w, &["jobs", job, "steps"]).as_sequence().unwrap() {
            if let Some(run) = step.get("run").and_then(|r| r.as_str()) {
                assert!(
                    !run.contains("${{"),
                    "expression in a run block of {job}: {run}"
                );
            }
        }
    }
}

#[test]
fn publishes_the_versioned_and_the_stable_asset_name_as_latest() {
    let w = workflow();
    let build = steps_text(get(&w, &["jobs", "build"]));
    // The same binary under both names; SHA256SUMS lists both.
    assert!(build.contains(r"dist\forge-grant-helper.exe"));
    assert!(build.contains("$hash  forge-grant-helper.exe"));
    assert!(build.contains("$hash  $asset"));
    let publish = steps_text(get(&w, &["jobs", "publish"]));
    assert!(publish.contains("dist/forge-grant-helper.exe"));
    let create = publish
        .lines()
        .find(|l| l.contains("gh release create"))
        .expect("gh release create");
    assert!(create.contains("dist/forge-grant-helper.exe"), "{create}");
    assert!(create.contains("--latest"), "{create}");
}
