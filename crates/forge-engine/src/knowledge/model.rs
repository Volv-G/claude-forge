//! The embedding model: its state and the embedding of notes.

use super::*;

#[derive(Debug, Clone)]
pub(super) struct ModelInfo {
    pub(super) state: ModelState,
    pub(super) name: Option<String>,
    pub(super) dim: Option<usize>,
    pub(super) error: Option<String>,
}

impl Knowledge {
    pub fn model_dir(&self) -> PathBuf {
        std::env::var_os("FORGE_KNOWLEDGE_MODEL_DIR").map(PathBuf::from).unwrap_or_else(|| self.data_dir.join("models"))
    }

    /// Use `e` for embeddings (the model is ready).
    pub fn set_embedder(&self, e: Arc<dyn Embedder>) {
        *lock(&self.model) = ModelInfo { state: ModelState::Ready, name: Some(e.model()), dim: Some(e.dim()), error: None };
        *self.embedder.write().unwrap() = Some(e);
    }

    pub fn embedder(&self) -> Option<Arc<dyn Embedder>> {
        self.embedder.read().unwrap().clone()
    }

    pub fn model_state(&self) -> ModelState {
        lock(&self.model).state
    }

    /// Load the local model on a background thread (downloading it on first use),
    /// then embed notes without vectors. Retries every 10 minutes while unavailable.
    pub fn start_model(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let k = self.clone();
        let spawned = std::thread::Builder::new().name("knowledge-model".into()).spawn(move || loop {
            if k.embedder().is_none() {
                lock(&k.model).state = ModelState::Downloading;
                let dir = k.model_dir();
                tracing::info!("knowledge: loading the embedding model from {}", dir.display());
                match embed::FastEmbedder::load(&dir) {
                    Ok(e) => {
                        k.set_embedder(Arc::new(e));
                        tracing::info!("knowledge: embedding model ready");
                    }
                    Err(e) => {
                        tracing::warn!("knowledge: embedding model unavailable, using full-text search only: {e:#}");
                        let mut m = lock(&k.model);
                        m.state = ModelState::Unavailable;
                        m.error = Some(format!("{e:#}"));
                        drop(m);
                        std::thread::sleep(MODEL_RETRY);
                        continue;
                    }
                }
            }
            if let Err(e) = k.backfill() {
                tracing::warn!("knowledge: embedding existing notes: {e:#}");
            }
            break;
        });
        if let Err(e) = spawned {
            tracing::warn!("knowledge: could not start the model thread: {e}");
        }
        // Note files are the source of truth: pick up edits made outside Forge (at startup,
        // then every minute) and embed what changed.
        let k = self.clone();
        let synced = std::thread::Builder::new().name("knowledge-sync".into()).spawn(move || loop {
            k.sync_all();
            if let Err(e) = k.backfill() {
                tracing::warn!("knowledge: embedding changed notes: {e:#}");
            }
            std::thread::sleep(SYNC_INTERVAL);
        });
        if let Err(e) = synced {
            tracing::warn!("knowledge: could not start the index sync thread: {e}");
        }
    }

    /// Embed a few notes whose text changed on disk (many: the background job does it).
    pub(super) fn embed_changed(&self, db: &ScopeStore, ids: &[String]) {
        if ids.len() > 8 || self.embedder().is_none() {
            return;
        }
        for id in ids {
            if let Ok(Some(n)) = db.get(id) {
                self.embed_note(db, &n);
            }
        }
    }

    pub(super) fn embed_one(&self, text: &str) -> Option<(String, Vec<f32>)> {
        let e = self.embedder()?;
        match e.embed(&[text.to_string()]) {
            Ok(mut v) => v.pop().map(|v| (e.model(), v)),
            Err(err) => {
                tracing::warn!("knowledge: embedding failed: {err:#}");
                None
            }
        }
    }

    pub(super) fn note_text(title: &str, body: &str) -> String {
        format!("{title}\n{body}")
    }

    pub(super) fn embed_note(&self, db: &ScopeStore, n: &Note) {
        if let Some((model, v)) = self.embed_one(&Self::note_text(&n.title, &n.body)) {
            if let Err(e) = db.set_vector(&n.id, &model, &v) {
                tracing::warn!("knowledge: storing a vector: {e:#}");
            }
        }
    }

    /// Embed notes that have no vector of the current model (new notes written while
    /// the model was unavailable, notes made by another model).
    pub fn backfill(&self) -> Result<usize> {
        let Some(e) = self.embedder() else { return Ok(0) };
        let model = e.model();
        let mut done = 0;
        for (_, db) in self.all_dbs() {
            loop {
                let batch = db.needing_vectors(&model, 32)?;
                if batch.is_empty() {
                    break;
                }
                let texts: Vec<String> = batch.iter().map(|(_, t)| t.clone()).collect();
                let vecs = e.embed(&texts)?;
                for ((id, _), v) in batch.iter().zip(vecs) {
                    db.set_vector(id, &model, &v)?;
                    done += 1;
                }
            }
        }
        Ok(done)
    }
}
