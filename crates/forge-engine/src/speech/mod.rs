//! Local speech-to-text for page dictation (docs/design/page-speech-local.md, docs/speech.md).
//!
//! The browser posts a short 16 kHz mono WAV; the service checks it, takes a turn in a one-at-a-time
//! queue, and runs the engine (`whisper-cli`) as a child process: the audio is a short-lived private temp
//! file (`tempclip`, deleted as soon as the run ends, swept at startup), the text comes out on stdout, and
//! the process is gone when the clip is done. The audio is never kept or logged; this module logs only the
//! user, the clip length, the model, the time and the outcome.
//!
//! Imports only `util` and `process`.

pub mod catalog;
pub mod download;
pub mod runner;
pub mod settings;
pub mod tempclip;
pub mod wav;
pub mod whisper;

#[cfg(test)]
mod tests;

use crate::process::Limits;
use crate::util::rate::RateLimiter;
use catalog::ModelInfo;
use download::{Fetch, UreqFetch};
use futures::future::BoxFuture;
use serde::Serialize;
use settings::{SettingsPatch, SettingsStore, SpeechSettings};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};

/// Transcriptions per user and minute.
pub const PER_MINUTE: usize = 20;
/// Requests allowed to wait for the engine (one runs).
pub const MAX_WAITING: usize = 2;
/// Queue wait and run together.
pub const REQUEST_LIMIT: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechError {
    /// Not usable: one of `disabled`, `no_binary`, `binary_fails`, `no_model`, `bad_model`.
    NotSetUp(&'static str),
    /// The WAV is invalid (400).
    BadWav(String),
    /// The clip is too long, too short or too big (413).
    TooLarge(String),
    /// The language isn't supported by the model (422).
    Language(String),
    /// This user already has a clip in flight (409).
    UserBusy,
    /// The queue is full (503).
    Busy,
    /// Over the per-minute limit (429).
    RateLimited,
    /// The engine or the whole request took too long (504).
    Timeout,
    /// The engine failed (502); the text is a short known reason, never audio or output.
    Engine(String),
    /// A model operation: unknown name (404).
    NotFound(String),
    /// A download is running (409).
    Conflict(String),
    Internal(String),
}

impl std::fmt::Display for SpeechError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpeechError::NotSetUp(p) => {
                write!(f, "local dictation is not set up ({})", problem_text(p))
            }
            SpeechError::BadWav(m)
            | SpeechError::TooLarge(m)
            | SpeechError::Language(m)
            | SpeechError::Engine(m) => f.write_str(m),
            SpeechError::NotFound(m) | SpeechError::Conflict(m) | SpeechError::Internal(m) => {
                f.write_str(m)
            }
            SpeechError::UserBusy => f.write_str("a transcription of yours is already running"),
            SpeechError::Busy => f.write_str("the speech engine is busy, try again in a moment"),
            SpeechError::RateLimited => f.write_str("too many transcriptions, wait a moment"),
            SpeechError::Timeout => f.write_str("the speech engine timed out"),
        }
    }
}

/// A short text for a problem code.
pub fn problem_text(problem: &str) -> &'static str {
    match problem {
        "disabled" => "it is turned off",
        "no_binary" => "the engine program was not found",
        "binary_fails" => "the engine program does not start",
        "no_model" => "the model is missing",
        "bad_model" => "the model file is damaged",
        _ => "unknown problem",
    }
}

/// What a transcription gives back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Transcript {
    pub text: String,
    pub duration_ms: u64,
    pub model: String,
}

/// Everything the engine needs for one clip.
pub struct TranscribeJob {
    /// The WAV, written to a private temp file for the run and then dropped.
    pub wav: Vec<u8>,
    /// Where the temp file goes (`<data>/speech/tmp`).
    pub temp_dir: PathBuf,
    pub lang: String,
    pub model: &'static ModelInfo,
    pub model_path: PathBuf,
    pub binary: PathBuf,
    pub threads: usize,
    pub gpu: bool,
    pub duration_ms: u64,
}

/// An engine. [`WhisperCli`] in production, [`FakeTranscriber`] in tests.
pub trait Transcriber: Send + Sync {
    fn transcribe(&self, job: TranscribeJob) -> BoxFuture<'_, Result<String, SpeechError>>;
    /// Does the program at `binary` start? (`--help`, 5 s.)
    fn probe<'a>(&'a self, binary: &'a Path) -> BoxFuture<'a, bool>;
    /// Whether a binary and a model file must exist (false for fakes).
    fn needs_files(&self) -> bool {
        true
    }
}

/// How long the engine process may run for a clip of `duration_ms`: `min(60 s, 5 s + factor x clip)`.
pub fn engine_timeout(model: &ModelInfo, duration_ms: u64) -> Duration {
    let secs = 5 + model.timeout_factor as u64 * duration_ms.div_ceil(1000);
    Duration::from_secs(secs.min(60))
}

/// `whisper-cli`, one process per clip.
pub struct WhisperCli;

impl Transcriber for WhisperCli {
    fn transcribe(&self, job: TranscribeJob) -> BoxFuture<'_, Result<String, SpeechError>> {
        Box::pin(async move {
            let prompt = whisper::prompt_for(&job.lang, job.duration_ms);
            // The clip is a private temp file for the length of this call; the guard deletes it on every
            // path (success, error, timeout, cancel, panic).
            let clip = tempclip::TempClip::create(&job.temp_dir, &job.wav)
                .map_err(|_| SpeechError::Internal("could not prepare the clip".into()))?;
            let args = whisper::build_args(
                &job.model_path,
                clip.path(),
                job.threads,
                &job.lang,
                job.gpu,
                prompt,
            );
            // A GPU build reserves a lot of address space: the memory cap only applies to the CPU engine.
            let limits = Limits {
                active_processes: Some(1),
                memory_bytes: (!job.gpu).then_some(job.model.memory_bytes),
                below_normal: true,
            };
            let spec = runner::RunSpec {
                program: job.binary,
                args,
                stdin: Vec::new(),
                timeout: engine_timeout(job.model, job.duration_ms),
                limits,
            };
            let result = runner::run(spec).await;
            drop(clip);
            match result {
                Ok(out) => {
                    let text = whisper::clean_output(&out);
                    match prompt {
                        Some(p) if whisper::is_prompt_leak(&text, p) => Ok(String::new()),
                        _ => Ok(text),
                    }
                }
                Err(runner::RunError::Timeout) => Err(SpeechError::Timeout),
                Err(e) => Err(SpeechError::Engine(e.to_string())),
            }
        })
    }

    fn probe<'a>(&'a self, binary: &'a Path) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let spec = runner::RunSpec {
                program: binary.to_path_buf(),
                args: vec!["--help".into()],
                stdin: Vec::new(),
                timeout: Duration::from_secs(5),
                limits: Limits {
                    active_processes: Some(1),
                    memory_bytes: None,
                    below_normal: true,
                },
            };
            match runner::run(spec).await {
                Ok(_) => true,
                // `--help` may exit non-zero in some builds: it started and ended, which is the check.
                Err(runner::RunError::Failed { .. }) => true,
                Err(_) => false,
            }
        })
    }
}

/// A transcriber that returns fixed text, for tests: optionally held at a gate, counting its calls.
pub struct FakeTranscriber {
    text: Mutex<String>,
    error: Mutex<Option<SpeechError>>,
    gate: Option<Arc<Semaphore>>,
    started: AtomicUsize,
    finished: AtomicUsize,
}

impl FakeTranscriber {
    pub fn new(text: &str) -> Arc<FakeTranscriber> {
        Arc::new(FakeTranscriber {
            text: Mutex::new(text.into()),
            error: Mutex::new(None),
            gate: None,
            started: AtomicUsize::new(0),
            finished: AtomicUsize::new(0),
        })
    }

    /// Each call waits for a permit of `gate` (the test adds permits to let calls through).
    pub fn gated(text: &str, gate: Arc<Semaphore>) -> Arc<FakeTranscriber> {
        Arc::new(FakeTranscriber {
            text: Mutex::new(text.into()),
            error: Mutex::new(None),
            gate: Some(gate),
            started: AtomicUsize::new(0),
            finished: AtomicUsize::new(0),
        })
    }

    pub fn fail_with(&self, e: SpeechError) {
        *self.error.lock().unwrap() = Some(e);
    }

    /// Calls that began.
    pub fn started(&self) -> usize {
        self.started.load(Ordering::SeqCst)
    }

    pub fn finished(&self) -> usize {
        self.finished.load(Ordering::SeqCst)
    }
}

impl Transcriber for FakeTranscriber {
    fn transcribe(&self, _job: TranscribeJob) -> BoxFuture<'_, Result<String, SpeechError>> {
        Box::pin(async move {
            self.started.fetch_add(1, Ordering::SeqCst);
            if let Some(g) = &self.gate {
                g.acquire()
                    .await
                    .map_err(|_| SpeechError::Internal("gate closed".into()))?
                    .forget();
            }
            self.finished.fetch_add(1, Ordering::SeqCst);
            if let Some(e) = self.error.lock().unwrap().clone() {
                return Err(e);
            }
            Ok(self.text.lock().unwrap().clone())
        })
    }

    fn probe<'a>(&'a self, _binary: &'a Path) -> BoxFuture<'a, bool> {
        Box::pin(async { true })
    }

    fn needs_files(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelStatus {
    pub name: &'static str,
    pub size: u64,
    pub installed: bool,
    pub verified: bool,
    pub recommended: bool,
    pub english_only: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DownloadStatus {
    pub name: String,
    pub bytes: u64,
    pub total: u64,
    /// Set after a failed download, until the next one starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LimitsView {
    pub max_bytes: usize,
    pub max_ms: u64,
    pub per_minute: usize,
}

/// `GET /api/speech` (inside `local`). No paths.
#[derive(Debug, Clone, Serialize)]
pub struct LocalStatus {
    pub enabled: bool,
    pub ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<&'static str>,
    pub model: String,
    pub models: Vec<ModelStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download: Option<DownloadStatus>,
    pub limits: LimitsView,
}

/// `GET /api/speech/settings` (admin).
#[derive(Debug, Clone, Serialize)]
pub struct SettingsView {
    #[serde(flatten)]
    pub settings: SpeechSettings,
    /// The path Forge will run, if any.
    pub binary_resolved: Option<String>,
    /// The first thing wrong with the setup, ignoring `enabled`.
    pub setup_problem: Option<&'static str>,
    pub max_threads: usize,
}

#[derive(Default)]
struct DownloadState {
    active: Option<(String, Arc<AtomicU64>)>,
    failed: Option<(String, String)>,
}

#[derive(Default)]
struct Checks {
    /// `(path, len, modified) -> starts`.
    binary: Option<(PathBuf, u64, Option<SystemTime>, bool)>,
    /// `path -> (len, modified, hash matches)`.
    models: HashMap<PathBuf, (u64, Option<SystemTime>, bool)>,
}

pub struct SpeechService {
    dir: PathBuf,
    settings: SettingsStore,
    transcriber: Arc<dyn Transcriber>,
    fetch: Arc<dyn Fetch>,
    slot: Arc<Semaphore>,
    waiting: AtomicUsize,
    inflight: Mutex<HashSet<String>>,
    limiter: RateLimiter<String>,
    downloads: Mutex<DownloadState>,
    checks: Mutex<Checks>,
}

struct Inflight<'a> {
    svc: &'a SpeechService,
    user: String,
}

impl Drop for Inflight<'_> {
    fn drop(&mut self) {
        self.svc.inflight.lock().unwrap().remove(&self.user);
    }
}

struct Waiting<'a>(&'a AtomicUsize);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

impl SpeechService {
    /// The service of a data dir (`<data>/speech`): `whisper-cli` and downloads from the catalogue.
    pub fn open(data_dir: &Path) -> Arc<SpeechService> {
        SpeechService::new(
            data_dir.join("speech"),
            Arc::new(WhisperCli),
            Arc::new(UreqFetch),
        )
    }

    pub fn new(
        dir: PathBuf,
        transcriber: Arc<dyn Transcriber>,
        fetch: Arc<dyn Fetch>,
    ) -> Arc<SpeechService> {
        // Clip files a crash left behind.
        tempclip::sweep(&dir.join("tmp"));
        Arc::new(SpeechService {
            settings: SettingsStore::open(&dir),
            dir,
            transcriber,
            fetch,
            slot: Arc::new(Semaphore::new(1)),
            waiting: AtomicUsize::new(0),
            inflight: Mutex::new(HashSet::new()),
            limiter: RateLimiter::new(Duration::from_secs(60)).gc_above(256),
            downloads: Mutex::new(DownloadState::default()),
            checks: Mutex::new(Checks::default()),
        })
    }

    pub fn settings(&self) -> SpeechSettings {
        self.settings.get()
    }

    /// Requests waiting for their turn (not the one running).
    pub fn queued(&self) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }

    /// The folder of the short-lived clip files.
    pub fn temp_dir(&self) -> PathBuf {
        self.dir.join("tmp")
    }

    pub fn models_dir(&self) -> PathBuf {
        self.dir.join("models")
    }

    /// The program Forge would run.
    pub fn resolve_binary(&self) -> Option<PathBuf> {
        let s = self.settings.get();
        if let Some(b) = &s.binary {
            let p = PathBuf::from(b);
            return p.is_file().then_some(p);
        }
        let exe = if cfg!(windows) {
            "whisper-cli.exe"
        } else {
            "whisper-cli"
        };
        let local = self.dir.join("bin").join(exe);
        if local.is_file() {
            return Some(local);
        }
        crate::process::which("whisper-cli")
    }

    fn model_info(&self) -> &'static ModelInfo {
        catalog::find(&self.settings.get().model)
            .or_else(|| catalog::find(catalog::DEFAULT_MODEL))
            .expect("the default model is in the catalogue")
    }

    /// `(installed, verified)` of a model file. Hashing (a few hundred MB) happens at most once per
    /// file version and only when `hash` is set; blocking.
    fn model_state(&self, model: &ModelInfo, hash: bool) -> (bool, bool) {
        let path = download::model_path(&self.models_dir(), model);
        let Ok(meta) = std::fs::metadata(&path) else {
            return (false, false);
        };
        if meta.len() != model.size {
            return (meta.len() > 0, false);
        }
        let mtime = meta.modified().ok();
        if let Some((len, m, ok)) = self.checks.lock().unwrap().models.get(&path) {
            if *len == meta.len() && *m == mtime {
                return (true, *ok);
            }
        }
        if !hash {
            return (true, false);
        }
        let ok = download::hash_file(&path)
            .map(|h| h == model.sha256)
            .unwrap_or(false);
        self.checks
            .lock()
            .unwrap()
            .models
            .insert(path, (meta.len(), mtime, ok));
        (true, ok)
    }

    async fn model_state_async(
        self: &Arc<Self>,
        model: &'static ModelInfo,
        hash: bool,
    ) -> (bool, bool) {
        let me = self.clone();
        tokio::task::spawn_blocking(move || me.model_state(model, hash))
            .await
            .unwrap_or((false, false))
    }

    async fn binary_starts(&self, binary: &Path) -> bool {
        let meta = std::fs::metadata(binary).ok();
        let key = (
            binary.to_path_buf(),
            meta.as_ref().map(|m| m.len()).unwrap_or(0),
            modified(binary),
        );
        if let Some((p, l, m, ok)) = &self.checks.lock().unwrap().binary {
            if (p, *l, *m) == (&key.0, key.1, key.2) {
                return *ok;
            }
        }
        let ok = self.transcriber.probe(binary).await;
        self.checks.lock().unwrap().binary = Some((key.0, key.1, key.2, ok));
        ok
    }

    /// The first thing wrong with the setup, ignoring whether it is enabled.
    pub async fn setup_problem(self: &Arc<Self>) -> Option<&'static str> {
        if !self.transcriber.needs_files() {
            return None;
        }
        let Some(binary) = self.resolve_binary() else {
            return Some("no_binary");
        };
        if !self.binary_starts(&binary).await {
            return Some("binary_fails");
        }
        let (installed, verified) = self.model_state_async(self.model_info(), true).await;
        match (installed, verified) {
            (false, _) => Some("no_model"),
            (true, false) => Some("bad_model"),
            _ => None,
        }
    }

    /// `GET /api/speech`.
    pub async fn status(self: &Arc<Self>) -> LocalStatus {
        let s = self.settings.get();
        let problem = if !s.enabled {
            Some("disabled")
        } else {
            self.setup_problem().await
        };
        let mut models = Vec::new();
        for m in catalog::MODELS {
            let (installed, verified) = self.model_state_async(m, false).await;
            models.push(ModelStatus {
                name: m.name,
                size: m.size,
                installed,
                verified,
                recommended: m.recommended,
                english_only: m.english_only,
            });
        }
        let download = {
            let d = self.downloads.lock().unwrap();
            match (&d.active, &d.failed) {
                (Some((name, bytes)), _) => Some(DownloadStatus {
                    name: name.clone(),
                    bytes: bytes.load(Ordering::Relaxed),
                    total: catalog::find(name).map(|m| m.size).unwrap_or(0),
                    error: None,
                }),
                (None, Some((name, e))) => Some(DownloadStatus {
                    name: name.clone(),
                    bytes: 0,
                    total: catalog::find(name).map(|m| m.size).unwrap_or(0),
                    error: Some(e.clone()),
                }),
                _ => None,
            }
        };
        LocalStatus {
            enabled: s.enabled,
            ready: problem.is_none(),
            problem,
            model: s.model,
            models,
            download,
            limits: LimitsView {
                max_bytes: wav::MAX_BYTES,
                max_ms: wav::MAX_MS,
                per_minute: PER_MINUTE,
            },
        }
    }

    /// `GET /api/speech/settings`.
    pub async fn settings_view(self: &Arc<Self>) -> SettingsView {
        SettingsView {
            settings: self.settings.get(),
            binary_resolved: self
                .resolve_binary()
                .map(|p| p.to_string_lossy().into_owned()),
            setup_problem: self.setup_problem().await,
            max_threads: settings::max_threads(),
        }
    }

    /// `PUT /api/speech/settings`: a validation message on failure.
    pub fn update_settings(&self, patch: &SettingsPatch) -> Result<SpeechSettings, String> {
        self.settings.update(patch)
    }

    async fn acquire_slot(&self) -> Result<OwnedSemaphorePermit, SpeechError> {
        match self.slot.clone().try_acquire_owned() {
            Ok(p) => return Ok(p),
            Err(TryAcquireError::NoPermits) => {}
            Err(TryAcquireError::Closed) => {
                return Err(SpeechError::Internal("the speech queue is closed".into()))
            }
        }
        if self.waiting.fetch_add(1, Ordering::SeqCst) >= MAX_WAITING {
            self.waiting.fetch_sub(1, Ordering::SeqCst);
            return Err(SpeechError::Busy);
        }
        let _waiting = Waiting(&self.waiting);
        self.slot
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| SpeechError::Internal("the speech queue is closed".into()))
    }

    /// Transcribe one clip for `user`. `lang` is the page's BCP 47 tag, if any. The audio is dropped
    /// when this returns (or is cancelled, which also kills the engine process).
    pub async fn transcribe(
        self: &Arc<Self>,
        user: &str,
        wav_bytes: Vec<u8>,
        lang: Option<&str>,
    ) -> Result<Transcript, SpeechError> {
        let s = self.settings.get();
        if !s.enabled {
            return Err(SpeechError::NotSetUp("disabled"));
        }
        let model = self.model_info();
        let info = wav::validate(&wav_bytes).map_err(|e| match e {
            wav::WavError::Invalid(m) => SpeechError::BadWav(m),
            wav::WavError::Size(m) => SpeechError::TooLarge(m),
        })?;
        let lang = whisper::language_for(lang, model).map_err(|e| SpeechError::Language(e.0))?;
        if let Some(p) = self.setup_problem().await {
            return Err(SpeechError::NotSetUp(p));
        }
        let (binary, model_path) = if self.transcriber.needs_files() {
            (
                self.resolve_binary()
                    .ok_or(SpeechError::NotSetUp("no_binary"))?,
                download::model_path(&self.models_dir(), model),
            )
        } else {
            (PathBuf::new(), PathBuf::new())
        };

        {
            let mut set = self.inflight.lock().unwrap();
            if !set.insert(user.to_string()) {
                return Err(SpeechError::UserBusy);
            }
        }
        let _inflight = Inflight {
            svc: self,
            user: user.to_string(),
        };
        if !self
            .limiter
            .hit(user.to_string(), PER_MINUTE, Instant::now())
        {
            return Err(SpeechError::RateLimited);
        }

        let started = Instant::now();
        let job = TranscribeJob {
            wav: wav_bytes,
            temp_dir: self.temp_dir(),
            lang,
            model,
            model_path,
            binary,
            threads: s.threads,
            gpu: s.gpu,
            duration_ms: info.duration_ms,
        };
        let run = async {
            let _permit = self.acquire_slot().await?;
            self.transcriber.transcribe(job).await
        };
        let result = match tokio::time::timeout(REQUEST_LIMIT, run).await {
            Ok(r) => r,
            Err(_) => Err(SpeechError::Timeout),
        };
        // The line carries no audio and no text: only the kind of error, never its message.
        let outcome = match &result {
            Ok(_) => "ok".to_string(),
            Err(e) => format!("{e:?}")
                .split(['(', ' '])
                .next()
                .unwrap_or("error")
                .to_string(),
        };
        tracing::info!(
            user = %user,
            clip_ms = info.duration_ms,
            model = model.name,
            elapsed_ms = started.elapsed().as_millis() as u64,
            outcome = %outcome,
            "speech: transcription"
        );
        let text = result?;
        Ok(Transcript {
            text,
            duration_ms: info.duration_ms,
            model: model.name.to_string(),
        })
    }

    /// Start downloading a catalogue model in the background; one at a time.
    pub fn start_download(self: &Arc<Self>, name: &str) -> Result<(), SpeechError> {
        let model = catalog::find(name)
            .ok_or_else(|| SpeechError::NotFound(format!("unknown model `{name}`")))?;
        let progress = Arc::new(AtomicU64::new(0));
        {
            let mut d = self.downloads.lock().unwrap();
            if let Some((running, _)) = &d.active {
                return Err(SpeechError::Conflict(format!(
                    "the model `{running}` is already downloading"
                )));
            }
            d.active = Some((name.to_string(), progress.clone()));
            d.failed = None;
        }
        let me = self.clone();
        tokio::task::spawn_blocking(move || {
            let dir = me.models_dir();
            let bytes = progress.clone();
            let result = download::download(me.fetch.as_ref(), model, &dir, &move |n| {
                bytes.store(n, Ordering::Relaxed)
            });
            let mut d = me.downloads.lock().unwrap();
            d.active = None;
            match result {
                Ok(()) => {
                    // It matched its checksum: remember that for this file version.
                    let path = download::model_path(&dir, model);
                    me.checks
                        .lock()
                        .unwrap()
                        .models
                        .insert(path.clone(), (model.size, modified(&path), true));
                    tracing::info!(model = model.name, "speech: model downloaded");
                }
                Err(e) => {
                    tracing::warn!(model = model.name, "speech: model download failed: {e}");
                    d.failed = Some((model.name.to_string(), e));
                }
            }
        });
        Ok(())
    }

    /// Delete a model file (and a leftover partial download).
    pub fn delete_model(&self, name: &str) -> Result<(), SpeechError> {
        let model = catalog::find(name)
            .ok_or_else(|| SpeechError::NotFound(format!("unknown model `{name}`")))?;
        if self
            .downloads
            .lock()
            .unwrap()
            .active
            .as_ref()
            .is_some_and(|(n, _)| n == name)
        {
            return Err(SpeechError::Conflict(format!(
                "the model `{name}` is downloading"
            )));
        }
        let dir = self.models_dir();
        let path = download::model_path(&dir, model);
        let existed = path.is_file();
        if existed {
            std::fs::remove_file(&path)
                .map_err(|e| SpeechError::Internal(format!("could not delete the model: {e}")))?;
        }
        let _ = std::fs::remove_file(download::part_path(&dir, model));
        self.checks.lock().unwrap().models.remove(&path);
        if existed {
            Ok(())
        } else {
            Err(SpeechError::NotFound(format!(
                "the model `{name}` is not installed"
            )))
        }
    }
}
