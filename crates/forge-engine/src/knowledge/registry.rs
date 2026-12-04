//! The scopes of the knowledge base: opening, syncing and status.

use super::*;

impl Knowledge {
    pub fn new(data_dir: &Path, projects: Arc<ProjectStore>) -> Arc<Self> {
        Arc::new(Knowledge {
            data_dir: data_dir.to_path_buf(),
            projects,
            scopes: Mutex::new(HashMap::new()),
            proposals: Mutex::new(HashMap::new()),
            batch_claim: Mutex::new(()),
            embedder: RwLock::new(None),
            model: Mutex::new(ModelInfo { state: ModelState::NotStarted, name: None, dim: None, error: None }),
            fresh: fresh::Freshness::default(),
            started: AtomicBool::new(false),
        })
    }

    /// The directory of a scope: `notes/` (the files) and `index.db` (the search index).
    pub(super) fn scope_dir(&self, scope: Scope, project: &str) -> PathBuf {
        match scope {
            Scope::Global => self.data_dir.join("knowledge"),
            Scope::Project => self.projects.dir(project).join("knowledge"),
        }
    }

    /// The store of a scope; `None` if it doesn't exist yet. Never creates it.
    pub(super) fn db_opt(&self, scope: Scope, project: &str) -> Result<Option<Arc<ScopeStore>>> {
        self.open_scope(scope, project, false)
    }

    /// The store of a scope, created if it doesn't exist yet.
    pub(super) fn db_create(&self, scope: Scope, project: &str) -> Result<Arc<ScopeStore>> {
        self.open_scope(scope, project, true)?.ok_or_else(|| anyhow!("the knowledge store of this scope could not be created"))
    }

    /// The store of a scope; `None` if it doesn't exist yet and `create` is false.
    /// Files changed outside Forge are noticed here (at most every couple of seconds).
    pub(super) fn open_scope(&self, scope: Scope, project: &str, create: bool) -> Result<Option<Arc<ScopeStore>>> {
        if scope == Scope::Project && self.projects.get(project).is_none() {
            bail!("project `{project}` not found");
        }
        let key = match scope {
            Scope::Global => "global".to_string(),
            Scope::Project => format!("p:{project}"),
        };
        let dir = self.scope_dir(scope, project);
        let (db, fresh_open) = {
            let mut scopes = lock(&self.scopes);
            if let Some(db) = scopes.get(&key) {
                if ScopeStore::exists(&dir) || create {
                    (db.clone(), false)
                } else {
                    scopes.remove(&key); // deleted from under us
                    return Ok(None);
                }
            } else {
                if !ScopeStore::exists(&dir) && !create {
                    return Ok(None);
                }
                let db = Arc::new(ScopeStore::open(scope, &dir)?);
                scopes.insert(key, db.clone());
                (db, true)
            }
        };
        if !fresh_open {
            if let Some(rep) = db.maybe_sync() {
                self.embed_changed(&db, &rep.changed);
            }
        }
        Ok(Some(db))
    }

    /// Re-read the files of a scope (all of them, changed or not) into the index and
    /// embed what lacks a vector. Returns the number of notes indexed.
    pub fn reindex(&self, scope: Scope, project: &str) -> Result<usize> {
        let Some(db) = self.db_opt(scope, project)? else { return Ok(0) };
        let rep = db.sync(true)?;
        self.backfill()?;
        Ok(rep.indexed)
    }

    /// Look for note files changed outside Forge in every scope (startup, periodically).
    pub fn sync_all(&self) {
        let mut stores: Vec<Arc<ScopeStore>> = Vec::new();
        for scope_project in std::iter::once(None).chain(self.projects.list().into_iter().map(|p| Some(p.id))) {
            let r = match &scope_project {
                None => self.db_opt(Scope::Global, ""),
                Some(p) => self.db_opt(Scope::Project, p),
            };
            match r {
                Ok(Some(db)) => stores.push(db),
                Ok(None) => {}
                Err(e) => tracing::warn!("knowledge: opening a scope: {e:#}"),
            }
        }
        for db in stores {
            match db.sync(false) {
                Ok(rep) if rep.indexed + rep.removed > 0 => tracing::info!("knowledge: re-indexed {} note(s), dropped {}", rep.indexed, rep.removed),
                Ok(_) => {}
                Err(e) => tracing::warn!("knowledge: syncing the index: {e:#}"),
            }
        }
    }

    pub(super) fn selected(sel: ScopeSel) -> Vec<Scope> {
        match sel {
            ScopeSel::Project => vec![Scope::Project],
            ScopeSel::Global => vec![Scope::Global],
            ScopeSel::Both => vec![Scope::Project, Scope::Global],
        }
    }

    pub(super) fn all_dbs(&self) -> Vec<(String, Arc<ScopeStore>)> {
        let mut out = Vec::new();
        if let Ok(Some(g)) = self.db_opt(Scope::Global, "") {
            out.push(("global".to_string(), g));
        }
        for p in self.projects.list() {
            if let Ok(Some(d)) = self.db_opt(Scope::Project, &p.id) {
                out.push((p.id, d));
            }
        }
        out
    }

    pub fn status(&self) -> Value {
        let m = lock(&self.model).clone();
        let counts = |db: &ScopeStore| serde_json::to_value(db.counts().unwrap_or_default()).unwrap_or(Value::Null);
        let mut projects = Vec::new();
        let mut global = Value::Null;
        for (id, db) in self.all_dbs() {
            if id == "global" {
                global = counts(&db);
            } else {
                projects.push(json!({"project": id, "counts": counts(&db)}));
            }
        }
        json!({
            "model": {
                "state": m.state,
                "name": m.name,
                "dim": m.dim,
                "error": m.error,
                "dir": self.model_dir().display().to_string(),
                "search": if m.state == ModelState::Ready { "hybrid" } else { "full-text only" },
            },
            "global": global,
            "projects": projects,
        })
    }

    pub(super) fn workspace(&self, project: &str) -> Option<PathBuf> {
        self.projects.get(project).map(|p| PathBuf::from(p.workspace))
    }
}
