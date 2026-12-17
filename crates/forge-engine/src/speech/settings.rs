//! Forge-wide speech settings in `<data>/speech/settings.json`, changed by admins only.

use super::catalog;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeechSettings {
    /// The local engine is off until an admin turns it on.
    pub enabled: bool,
    /// Path of `whisper-cli`; `None`: `<data>/speech/bin/`, then PATH.
    pub binary: Option<String>,
    /// A catalogue model name.
    pub model: String,
    /// Threads of the engine process.
    pub threads: usize,
    /// Let the engine use the GPU (needs a CUDA/Vulkan build); off by default.
    pub gpu: bool,
}

impl Default for SpeechSettings {
    fn default() -> Self {
        SpeechSettings {
            enabled: false,
            binary: None,
            model: catalog::DEFAULT_MODEL.into(),
            threads: default_threads(),
            gpu: false,
        }
    }
}

/// Threads are capped at 8 and at half the logical cores (at least 1).
pub fn max_threads() -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    (cores / 2).clamp(1, 8)
}

pub fn default_threads() -> usize {
    4.min(max_threads())
}

/// A change to the settings; absent fields stay as they are. `binary: ""` goes back to the default lookup.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsPatch {
    pub enabled: Option<bool>,
    pub binary: Option<String>,
    pub model: Option<String>,
    pub threads: Option<usize>,
    pub gpu: Option<bool>,
}

impl SpeechSettings {
    /// The settings with `patch` applied, or why it isn't valid.
    pub fn patched(&self, patch: &SettingsPatch) -> Result<SpeechSettings, String> {
        let mut s = self.clone();
        if let Some(v) = patch.enabled {
            s.enabled = v;
        }
        if let Some(b) = &patch.binary {
            let b = b.trim();
            if b.len() > 500 || b.contains('\0') || b.contains('\n') {
                return Err("binary: not a valid path".into());
            }
            s.binary = if b.is_empty() {
                None
            } else {
                Some(b.to_string())
            };
        }
        if let Some(m) = &patch.model {
            if catalog::find(m).is_none() {
                return Err(format!("model: unknown model `{m}`"));
            }
            s.model = m.clone();
        }
        if let Some(t) = patch.threads {
            let max = max_threads();
            if t == 0 || t > max {
                return Err(format!("threads: must be between 1 and {max}"));
            }
            s.threads = t;
        }
        if let Some(g) = patch.gpu {
            s.gpu = g;
        }
        Ok(s)
    }

    /// Settings as read from disk: anything out of bounds goes back to its default.
    fn sanitized(mut self) -> SpeechSettings {
        let d = SpeechSettings::default();
        if catalog::find(&self.model).is_none() {
            self.model = d.model;
        }
        if self.threads == 0 || self.threads > max_threads() {
            self.threads = d.threads;
        }
        self
    }
}

/// The settings and their file.
pub struct SettingsStore {
    path: PathBuf,
    current: Mutex<SpeechSettings>,
}

impl SettingsStore {
    /// Read `<dir>/settings.json`; a missing or corrupt file means the defaults.
    pub fn open(dir: &Path) -> SettingsStore {
        let path = dir.join("settings.json");
        let current = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<SpeechSettings>(&b).ok())
            .map(SpeechSettings::sanitized)
            .unwrap_or_default();
        SettingsStore {
            path,
            current: Mutex::new(current),
        }
    }

    pub fn get(&self) -> SpeechSettings {
        self.current.lock().unwrap().clone()
    }

    /// Validate and save a patch; the new settings, or why not.
    pub fn update(&self, patch: &SettingsPatch) -> Result<SpeechSettings, String> {
        let mut cur = self.current.lock().unwrap();
        let next = cur.patched(patch)?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("could not save the settings: {e}"))?;
        }
        let json = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
        crate::util::fsx::write_atomic(&self.path, &json)
            .map_err(|e| format!("could not save the settings: {e}"))?;
        *cur = next.clone();
        Ok(next)
    }
}
