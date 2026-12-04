use super::*;

/// Prime settings of a chat: a project's [PrimeInfo], or the overseer's (its own
/// file under <data>/overseer). The one place that differs between chat kinds
/// for session ids and the model.
pub struct PrimeStore {
    pub(super) projects: Arc<ProjectStore>,
    pub(super) overseer_path: PathBuf,
    pub(super) overseer: Mutex<PrimeInfo>,
}

impl PrimeStore {
    pub(super) fn open(projects: Arc<ProjectStore>, data_dir: &Path) -> Arc<Self> {
        let overseer_path = data_dir.join("overseer").join("state.json");
        let info = std::fs::read_to_string(&overseer_path)
            .ok()
            .and_then(|t| serde_json::from_str::<PrimeInfo>(&t).ok())
            .unwrap_or(PrimeInfo { can_edit: false, ..Default::default() });
        Arc::new(PrimeStore { projects, overseer_path, overseer: Mutex::new(info) })
    }

    pub fn get(&self, id: &str) -> Option<PrimeInfo> {
        if ChatKind::of(id) == ChatKind::Overseer {
            return Some(self.overseer.lock().unwrap().clone());
        }
        self.projects.get(id).map(|p| p.prime)
    }

    pub fn update(&self, id: &str, f: impl FnOnce(&mut PrimeInfo)) -> Result<()> {
        if ChatKind::of(id) == ChatKind::Overseer {
            let mut info = self.overseer.lock().unwrap();
            f(&mut info);
            if let Some(dir) = self.overseer_path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&self.overseer_path, serde_json::to_vec_pretty(&*info)?)?;
            return Ok(());
        }
        self.projects.update(id, |p| f(&mut p.prime)).map(|_| ())
    }

    /// [`Self::update`] where a failure to save is only logged.
    pub fn update_warn(&self, id: &str, f: impl FnOnce(&mut PrimeInfo)) {
        if let Err(e) = self.update(id, f) {
            tracing::warn!("saving the prime state of {id}: {e:#}");
        }
    }
}
