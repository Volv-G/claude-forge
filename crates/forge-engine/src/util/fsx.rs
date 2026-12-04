//! File writes that never leave a half-written file behind.

use std::path::Path;

/// Write `data` to `tmp`, then rename it over `path`.
pub fn write_atomic_via(path: &Path, tmp: &Path, data: &[u8]) -> std::io::Result<()> {
    std::fs::write(tmp, data)?;
    std::fs::rename(tmp, path)
}

/// [`write_atomic_via`] with the temporary file `path` with its extension replaced by `tmp`.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    write_atomic_via(path, &path.with_extension("tmp"), data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("forge-fsx-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn replaces_the_file_and_leaves_no_temp_file() {
        let d = dir("a");
        let p = d.join("page.tsx");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "two");
        let names: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        assert_eq!(names, vec!["page.tsx".to_string()]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_caller_picks_the_temp_name() {
        let d = dir("b");
        let (p, t) = (d.join("project.json"), d.join("project.json.tmp"));
        write_atomic_via(&p, &t, b"{}").unwrap();
        assert!(p.is_file() && !t.exists());
        // A failing write (no such directory) is an error, not a panic.
        assert!(write_atomic_via(&d.join("no").join("x"), &d.join("no").join("x.tmp"), b"x").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
