//! The short-lived temp file a clip lives in while `whisper-cli` reads it (`-f <path>`).
//!
//! Why a file: whisper-cli v1.9.2 does not give text for `-f -` (WAV on stdin). The file is in a Forge-owned
//! folder (`<data>/speech/tmp`), has a random name, is created exclusively with a protected DACL (current account,
//! SYSTEM and Administrators; mode 0600 elsewhere) and is deleted by [`TempClip`]'s `Drop`: after success, error,
//! timeout, cancel and panic alike. [`sweep`] removes what a crash left behind. Nothing here logs audio or paths.

use crate::util::acl;
use std::io::Write;
use std::path::{Path, PathBuf};

const PREFIX: &str = "clip-";
const SUFFIX: &str = ".wav";

/// A clip on disk; the file is deleted when this is dropped.
pub struct TempClip {
    path: PathBuf,
}

impl TempClip {
    /// Write `wav` to a new private file in `dir` (created if missing).
    pub fn create(dir: &Path, wav: &[u8]) -> std::io::Result<TempClip> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("{PREFIX}{}{SUFFIX}", uuid::Uuid::new_v4().simple()));
        // From here on the file exists: the guard deletes it even if writing fails.
        let mut file = acl::create_private(&path)?;
        let clip = TempClip { path };
        file.write_all(wav)?;
        file.flush()?;
        drop(file);
        Ok(clip)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempClip {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Delete leftover clip files of an earlier run (a crash or kill). Returns how many were removed.
pub fn sweep(dir: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0;
    for e in rd.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(PREFIX)
            && name.ends_with(SUFFIX)
            && e.file_type().is_ok_and(|t| t.is_file())
            && std::fs::remove_file(e.path()).is_ok()
        {
            n += 1;
        }
    }
    n
}
