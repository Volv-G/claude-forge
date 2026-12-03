// Embeds the git commit as FORGE_COMMIT (`<short-sha>`, `<short-sha>+dirty`, or
// `unknown` without git). FORGE_COMMIT in the environment overrides it.
#[path = "src/commit.rs"]
#[allow(dead_code)]
mod commit;

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=FORGE_COMMIT");
    let value = std::env::var("FORGE_COMMIT").ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| commit::compute(Path::new(".")));
    println!("cargo:rustc-env=FORGE_COMMIT={value}");
    // Re-run when HEAD or the index change (works for worktrees too, where .git is a file).
    for what in ["HEAD", "index"] {
        if let Ok(o) = Command::new("git").args(["rev-parse", "--git-path", what]).output() {
            if o.status.success() {
                println!("cargo:rerun-if-changed={}", String::from_utf8_lossy(&o.stdout).trim());
            }
        }
    }
}
