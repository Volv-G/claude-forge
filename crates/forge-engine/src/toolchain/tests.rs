use super::*;
use serde_json::json;
use std::path::PathBuf;

/// A fresh folder of this test with the given files (deleted when dropped).
struct Repo(PathBuf);
impl Repo {
    fn new(files: &[(&str, &str)]) -> Repo {
        let d = std::env::temp_dir().join(format!("forge-toolchain-{}-{}", std::process::id(), rand::random::<u64>()));
        std::fs::create_dir_all(&d).unwrap();
        for (f, text) in files {
            std::fs::write(d.join(f), text).unwrap();
        }
        Repo(d)
    }
}
impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0); // our own unique folder
    }
}

fn detected(files: &[(&str, &str)]) -> Detected {
    detect(&Repo::new(files).0)
}

fn cmd(d: &Detected, k: &str) -> Option<String> {
    d.commands.get(k).cloned()
}

#[test]
fn one_fixture_per_ecosystem() {
    let d = detected(&[("Cargo.toml", "[workspace]\n")]);
    assert_eq!(d.ecosystem, Some("cargo"));
    assert_eq!(cmd(&d, "test").as_deref(), Some("cargo test --workspace"));
    assert_eq!(cmd(&d, "build").as_deref(), Some("cargo build --workspace --tests"));
    assert_eq!(cmd(&d, "typecheck").as_deref(), Some("cargo check --workspace --tests"));

    let pkg = r#"{"scripts": {"build": "vite build", "test": "vitest", "lint": "eslint .", "typecheck": "tsc"}}"#;
    let d = detected(&[("package.json", pkg)]);
    assert_eq!((d.ecosystem, cmd(&d, "test").as_deref(), cmd(&d, "typecheck").as_deref()), (Some("npm"), Some("npm test"), Some("npm run typecheck")));
    assert_eq!(cmd(&d, "format"), None);
    // The pm comes from the lockfile; tsconfig gives a typecheck without a script.
    let d = detected(&[("package.json", r#"{"scripts": {"build": "x"}}"#), ("pnpm-lock.yaml", ""), ("tsconfig.json", "{}")]);
    assert_eq!((d.ecosystem, cmd(&d, "build").as_deref(), cmd(&d, "typecheck").as_deref()), (Some("pnpm"), Some("pnpm run build"), Some("pnpm exec tsc --noEmit")));
    let d = detected(&[("package.json", r#"{"scripts": {"test": "jest"}}"#), ("yarn.lock", "")]);
    assert_eq!(cmd(&d, "test").as_deref(), Some("yarn test"));
    // npm's placeholder test script is no test.
    let d = detected(&[("package.json", r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#)]);
    assert_eq!(cmd(&d, "test"), None);

    let d = detected(&[("pyproject.toml", "[tool.ruff]\nline-length = 100\n[tool.mypy]\n"), ("uv.lock", "")]);
    assert_eq!(d.ecosystem, Some("python"));
    assert_eq!(cmd(&d, "test").as_deref(), Some("uv run python -m pytest"));
    assert_eq!(cmd(&d, "lint").as_deref(), Some("uv run ruff check ."));
    assert_eq!(cmd(&d, "typecheck").as_deref(), Some("uv run mypy ."));
    assert_eq!(cmd(&d, "build"), None);
    let d = detected(&[("requirements-dev.txt", "pytest\n"), ("poetry.lock", "")]);
    assert_eq!(cmd(&d, "test").as_deref(), Some("poetry run python -m pytest"));
    let d = detected(&[("pyproject.toml", "[tool.black]\n")]);
    assert_eq!((cmd(&d, "format").as_deref(), cmd(&d, "lint")), (Some("black ."), None));

    let d = detected(&[("go.mod", "module x\n")]);
    assert_eq!((d.ecosystem, cmd(&d, "test").as_deref()), (Some("go"), Some("go test ./...")));
    let d = detected(&[("App.sln", "")]);
    assert_eq!((d.ecosystem, cmd(&d, "test").as_deref()), (Some("dotnet"), Some("dotnet test")));
    let d = detected(&[("gradlew", ""), ("build.gradle", "")]);
    assert_eq!((d.ecosystem, cmd(&d, "build").as_deref()), (Some("gradle"), Some("./gradlew assemble")));
    let d = detected(&[("build.gradle.kts", "")]);
    assert_eq!(cmd(&d, "test").as_deref(), Some("gradle test"));
    let d = detected(&[("pom.xml", "<project/>")]);
    assert_eq!((d.ecosystem, cmd(&d, "test").as_deref()), (Some("maven"), Some("mvn -q test")));
    let d = detected(&[]);
    assert_eq!(d, Detected::default());
}

#[test]
fn makefile_targets_and_precedence() {
    let d = detected(&[("Makefile", ".PHONY: all test\nCC := gcc\nall: main\n\tcc main.c\ntest:\n\t./run\nfmt:\n\tindent *.c\n")]);
    assert_eq!(d.ecosystem, Some("make"));
    assert_eq!((cmd(&d, "build").as_deref(), cmd(&d, "test").as_deref(), cmd(&d, "format").as_deref(), cmd(&d, "lint")), (Some("make"), Some("make test"), Some("make fmt"), None));
    let d = detected(&[("Makefile", "build test: deps\n\tx\n")]);
    assert_eq!((cmd(&d, "build").as_deref(), cmd(&d, "test").as_deref()), (Some("make build"), Some("make test")));
    // Language markers rank before a Makefile; Cargo before package.json.
    assert_eq!(detected(&[("Makefile", "test:\n"), ("go.mod", "")]).ecosystem, Some("go"));
    assert_eq!(detected(&[("Cargo.toml", ""), ("package.json", "{}")]).ecosystem, Some("cargo"));
}

#[test]
fn effective_settings_win_and_empty_means_none() {
    let repo = Repo::new(&[("Cargo.toml", "")]);
    let t = Toolchain {
        commands: [("test".to_string(), "cargo nextest run".to_string()), ("lint".to_string(), String::new())].into_iter().collect(),
        env: [("RUST_BACKTRACE".to_string(), "1".to_string())].into_iter().collect(),
        test_wrapper: None,
    };
    let e = effective(&t, &repo.0, &json!({})).unwrap();
    let get = |k: &str| e.commands.iter().find(|c| c.key == k).unwrap().clone();
    assert_eq!((get("test").command.as_deref(), get("test").source), (Some("cargo nextest run"), Source::Setting));
    assert_eq!((get("lint").command, get("lint").source), (None, Source::None));
    assert_eq!((get("build").command.as_deref(), get("build").source), (Some("cargo build --workspace --tests"), Source::Detected));
    assert_eq!(e.ecosystem, Some("cargo"));
    let env = e.run_env();
    assert!(env.contains(&("FORGE_CMD_TEST".into(), "cargo nextest run".into())));
    assert!(env.contains(&("FORGE_CMD_LINT".into(), String::new())));
    assert!(env.contains(&("FORGE_TOOLCHAIN".into(), "cargo".into())));
    assert_eq!(env.last(), Some(&("RUST_BACKTRACE".into(), "1".into())));
    assert!(e.log_line().contains("test = `cargo nextest run` (setting)"), "{}", e.log_line());
    assert!(e.log_line().contains("build = `cargo build --workspace --tests` (detected: cargo)"), "{}", e.log_line());
    assert!(e.log_line().contains("lint: none"), "{}", e.log_line());
    // Everything from settings: FORGE_TOOLCHAIN says so.
    let empty = Repo::new(&[]);
    let t = Toolchain { commands: COMMAND_KEYS.iter().map(|k| (k.to_string(), String::new())).collect(), ..Default::default() };
    assert!(effective(&t, &empty.0, &json!({})).unwrap().run_env().contains(&("FORGE_TOOLCHAIN".into(), "settings".into())));
}

#[test]
fn the_wrapper_quotes_and_wraps_build_and_test_only() {
    assert_eq!(bash_quote("it's"), r"'it'\''s'");
    assert_eq!(wrap("bash slot.sh {{ command }}", "echo 'hi' && x"), r"bash slot.sh 'echo '\''hi'\'' && x'");
    let repo = Repo::new(&[("Cargo.toml", "")]);
    let t = Toolchain { test_wrapper: Some("bash slot.sh {{ command }}".into()), ..Default::default() };
    let e = effective(&t, &repo.0, &json!({})).unwrap();
    assert_eq!(e.command("test"), Some("bash slot.sh 'cargo test --workspace'"));
    assert_eq!(e.command("build"), Some("bash slot.sh 'cargo build --workspace --tests'"));
    assert_eq!(e.command("lint"), Some("cargo clippy --workspace --all-targets"));
    assert!(e.commands.iter().find(|c| c.key == "test").unwrap().wrapped);
    assert!(e.log_line().contains("(detected: cargo, wrapped)"), "{}", e.log_line());
}

#[test]
fn env_expands_with_the_worktree_context() {
    let empty = Repo::new(&[]);
    let t = Toolchain { env: [("CARGO_TARGET_DIR".to_string(), "D:/t/{{ worktree.slug }}".to_string())].into_iter().collect(), ..Default::default() };
    let scope = json!({"worktree": {"id": "coder/x", "name": "x", "worker": "coder", "slug": "coder-x", "path": "/w"}});
    assert_eq!(effective(&t, &empty.0, &scope).unwrap().env, [("CARGO_TARGET_DIR".to_string(), "D:/t/coder-x".to_string())]);
}

#[test]
fn patches_merge_and_validate() {
    let t = apply_patch(&Toolchain::default(), &json!({"commands": {"test": " make check ", "build": "make"}, "env": {"A": "1"}, "test_wrapper": "w {{ command }}"})).unwrap();
    assert_eq!(t.commands.keys().collect::<Vec<_>>(), ["build", "test"]);
    assert_eq!(t.commands["test"], "make check");
    let t = apply_patch(&t, &json!({"commands": {"build": null, "lint": ""}, "test_wrapper": ""})).unwrap();
    assert_eq!(t.commands.keys().collect::<Vec<_>>(), ["test", "lint"]);
    assert_eq!((t.test_wrapper.clone(), t.env.len()), (None, 1));
    let t = apply_patch(&t, &json!({"env": {}})).unwrap();
    assert!(t.env.is_empty());
    let bad = |v: Value| apply_patch(&Toolchain::default(), &v).unwrap_err();
    assert!(bad(json!({"commands": {"deploy": "x"}})).contains("unknown key `deploy`"));
    assert!(bad(json!({"commands": {"test": 3}})).contains("must be a string"));
    assert!(bad(json!({"test_wrapper": "no placeholder"})).contains("{{ command }}"));
    assert!(bad(json!({"env": {"FORGE_X": "1"}})).contains("reserved"));
    assert!(bad(json!({"env": {"1A": "1"}})).contains("not a valid"));
    assert!(bad(json!({"commands": {"test": "x".repeat(MAX_COMMAND_CHARS + 1)}})).contains("too long"));
    assert!(bad(json!({"other": 1})).contains("unknown field"));
}

#[test]
fn test_full_is_a_key_that_is_never_detected_and_gets_the_wrapper() {
    assert!(COMMAND_KEYS.contains(&"test_full"));
    let repo = Repo::new(&[("Cargo.toml", "")]);
    assert!(detect(&repo.0).commands.get("test_full").is_none());
    let t = apply_patch(&Toolchain::default(), &json!({"commands": {"lint": "x", "test_full": " cargo test --workspace ", "test": "cargo test -p a"}, "test_wrapper": "w {{ command }}"})).unwrap();
    assert_eq!(
        t.commands.keys().collect::<Vec<_>>(),
        ["test", "test_full", "lint"]
    );
    assert_eq!(t.commands["test_full"], "cargo test --workspace");
    let e = effective(&t, &repo.0, &json!({})).unwrap();
    assert_eq!(e.command("test_full"), Some("w 'cargo test --workspace'"));
    assert!(e.run_env().contains(&(
        "FORGE_CMD_TEST_FULL".into(),
        "w 'cargo test --workspace'".into()
    )));
    // Unset: no command, an empty FORGE_CMD_TEST_FULL (the pipelines then use `test`).
    let e = effective(&Toolchain::default(), &repo.0, &json!({})).unwrap();
    assert_eq!(e.command("test_full"), None);
    assert!(e
        .run_env()
        .contains(&("FORGE_CMD_TEST_FULL".into(), String::new())));
    assert!(apply_patch(
        &Toolchain::default(),
        &json!({"commands": {"test_full": 3}})
    )
    .is_err());
}
