//! Guards the module layering inside forge-engine (docs/design/restructuring.md, step B19).
//!
//! Reads the non-test `src/` files, collects the `crate::<module>` references of every top-level
//! module and checks them against the table below. The table says what the lower layers may NOT
//! depend on, so a new upward edge (a store importing the engine, the engine importing chat, ...)
//! fails here. Edges that exist today but are not listed as forbidden are left alone.
//!
//! Uppercase paths (`crate::Engine`, the re-exports in `lib.rs`) can't be mapped to a module and
//! are skipped.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The layers above the stores: nothing below may import them.
const UPPER: &[&str] = &["chat", "overseer", "triggers", "worker_runs", "backlog", "pin_resolve", "pin_files"];

/// Modules that depend on nothing (or only the listed modules) of this crate.
fn only_allowed() -> Vec<(&'static str, &'static [&'static str])> {
    vec![
        // The leaf types and the error type depend on nothing upward.
        ("types", &[]),
        ("util", &[]),
        ("process", &[]),
        ("git", &["process"]),
        // `error` names the question errors it converts from.
        ("error", &["questions"]),
        ("knowledge", &["types", "util", "git", "projects", "questions"]),
        // The reviews store sits beside the questions (docs/design/human-review.md section 5.1).
        ("reviews", &["types", "util", "git", "projects", "questions"]),
        // The model advisor sits beside the stores and knows nothing of the engine (docs/design/self-improvement.md section 3).
        // It reads the usage hold and records limits; it never waits (docs/design/usage-limits.md section 5.4).
        ("advisor", &["types", "util", "runtime", "projects", "model", "usage_hold"]),
        // The usage hold sits beside the stores (docs/design/usage-limits.md section 5.4).
        ("usage_hold", &["types", "util", "runtime"]),
        ("grants", &["types", "util"]),
        // The path rules of file pins and the `pin_roots` validation (called by the engine).
        ("pin_roots", &["util"]),
        ("text", &[]),
        // Allow rules derived from denied tool calls: pure string logic.
        ("allow_rules", &[]),
        // Toolchain settings and detection (docs/design/pipeline-library.md section 3).
        ("toolchain", &[]),
        // File attachments: a leaf store (docs/design/file-attachments.md).
        ("attachments", &["types", "util"]),
        // Headless-browser captures know nothing of auth, projects or runs (docs/screenshots.md).
        ("screenshot", &["types", "util", "process"]),
        // The project setting `app` is a leaf like `toolchain`; app instances are store-like.
        ("app_setting", &[]),
        ("app_instances", &["types", "util", "process", "app_setting", "projects"]),
        // Local speech-to-text: a leaf service with one child process per clip (docs/design/page-speech-local.md).
        ("speech", &["util", "process"]),
    ]
}

/// Modules that may import anything except the listed ones.
fn forbidden() -> Vec<(&'static str, Vec<&'static str>)> {
    let mut stores_no = vec!["engine"];
    stores_no.extend(UPPER);
    let mut engine_no = Vec::new();
    engine_no.extend(UPPER);
    let mut insights_no = vec!["engine"];
    insights_no.extend(UPPER);
    vec![
        ("projects", stores_no.clone()),
        ("questions", stores_no.clone()),
        ("store", stores_no.clone()),
        ("pages", stores_no.clone()),
        ("pins", stores_no.clone()),
        ("deliveries", stores_no.clone()),
        ("shared_library", stores_no.clone()),
        ("usage_hold", stores_no.clone()),
        ("events", stores_no),
        ("engine", engine_no),
        // Beside the stores: reads run and chat files directly (docs/design/self-improvement.md section 3).
        ("insights", insights_no),
        // The upper layer imports the engine; nothing below it may import it.
        ("worker_runs", vec!["chat", "overseer", "triggers", "backlog"]),
        ("chat", vec!["overseer", "triggers", "backlog"]),
        // The backlog sits above the engine, worker runs and chat, beside (not above) overseer and triggers.
        ("backlog", vec!["overseer", "triggers"]),
    ]
}

fn is_test_file(name: &str) -> bool {
    name == "tests.rs" || name.starts_with("tests_") || name.ends_with("_tests.rs") || name == "test_support.rs" || name == "tests"
}

/// The `crate::<module>` references of a source file, leaving out the item after each
/// `#[cfg(test)]` (an inline test module or a single test-only item).
fn scan(text: &str, refs: &mut BTreeSet<String>) {
    let mut skip_until: Option<String> = None; // the closing line of the skipped item
    let mut after_attr: Option<usize> = None; // indent of a `#[cfg(test)]` whose item starts on the next line
    for line in text.lines() {
        if let Some(close) = &skip_until {
            if line.trim_end() == close {
                skip_until = None;
            }
            continue;
        }
        let t = line.trim_start();
        let indent = line.len() - t.len();
        if t.starts_with("#[cfg(test)]") {
            after_attr = Some(indent);
            continue;
        }
        if let Some(indent) = after_attr {
            if t.starts_with("#[") {
                continue; // more attributes of the same item
            }
            after_attr = None;
            if !t.trim_end().ends_with(';') && !(t.trim_end().ends_with('}') && t.contains('{')) {
                skip_until = Some(format!("{}}}", " ".repeat(indent)));
            }
            continue;
        }
        if t.starts_with("//") {
            continue;
        }
        let mut rest = line;
        while let Some(i) = rest.find("crate::") {
            rest = &rest[i + "crate::".len()..];
            let module: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            if module.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
                refs.insert(module);
            }
        }
    }
}

fn collect(dir: &Path, top: &str, out: &mut BTreeMap<String, BTreeSet<String>>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if is_test_file(&name) {
            continue;
        }
        if path.is_dir() {
            collect(&path, top, out);
        } else if name.ends_with(".rs") {
            scan(&std::fs::read_to_string(&path).unwrap(), out.entry(top.to_string()).or_default());
        }
    }
}

fn edges() -> BTreeMap<String, BTreeSet<String>> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if path.is_dir() {
            collect(&path, &name, &mut out);
        } else if let Some(top) = name.strip_suffix(".rs") {
            if is_test_file(&name) || top == "lib" {
                continue;
            }
            // A single file is a module of its own.
            scan(&std::fs::read_to_string(&path).unwrap(), out.entry(top.to_string()).or_default());
        }
    }
    for (m, refs) in out.iter_mut() {
        refs.remove(m); // a module may name itself
    }
    out
}

#[test]
fn modules_only_depend_downward() {
    let edges = edges();
    let mut problems = Vec::new();
    for (module, allowed) in only_allowed() {
        for dep in edges.get(module).into_iter().flatten() {
            if !allowed.contains(&dep.as_str()) {
                problems.push(format!("`{module}` must not import `{dep}` (allowed: {allowed:?})"));
            }
        }
    }
    for (module, no) in forbidden() {
        for dep in edges.get(module).into_iter().flatten() {
            if no.contains(&dep.as_str()) {
                problems.push(format!("`{module}` must not import `{dep}`"));
            }
        }
    }
    assert!(problems.is_empty(), "layering violations (see docs/design/restructuring.md, B19):\n{}", problems.join("\n"));
}

#[test]
fn the_scan_sees_the_known_edges() {
    // Guards the guard: if the scan found nothing, the test above would pass vacuously.
    let edges = edges();
    assert!(edges["engine"].contains("projects"));
    assert!(edges["projects"].contains("types"));
    assert!(edges["chat"].contains("engine"));
    assert!(edges["backlog"].contains("engine") && edges["backlog"].contains("worker_runs"));
}

#[test]
fn only_the_item_after_cfg_test_is_skipped() {
    let src = [
        "use crate::a;",
        "#[cfg(test)]",
        "mod tests {",
        "    use crate::hidden;",
        "}",
        "use crate::b;",
        "#[cfg(test)]",
        "use crate::hidden2;",
        "fn x() { crate::c::f(); }",
        "#[cfg(test)]",
        "#[allow(dead_code)]",
        "fn helper() {",
        "    crate::hidden3::f();",
        "}",
        "use crate::d;",
    ]
    .join("
");
    let mut refs = BTreeSet::new();
    scan(&src, &mut refs);
    assert_eq!(refs.into_iter().collect::<Vec<_>>(), ["a", "b", "c", "d"]);
}
