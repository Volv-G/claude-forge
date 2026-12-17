//! The speech service and the engine child process (docs/design/page-speech-local.md). No model,
//! no `whisper-cli`, no microphone and no network: the engine is a tiny script in the test's own
//! folder, or a `FakeTranscriber`.

use forge_engine::process::Limits;
use forge_engine::speech::runner::{run, RunError, RunSpec};
use forge_engine::speech::settings::SettingsPatch;
use forge_engine::speech::{wav, FakeTranscriber, SpeechError, SpeechService};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

struct Root(PathBuf);

impl Root {
    fn new() -> Root {
        let d = std::env::temp_dir().join(format!("forge-speech-it-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        Root(d)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A fake engine program: `windows` is the body of a `.cmd` file, `unix` of a `sh` script.
fn script(dir: &Path, windows: &str, unix: &str) -> PathBuf {
    if cfg!(windows) {
        let p = dir.join("engine.cmd");
        std::fs::write(
            &p,
            format!("@echo off\r\n{}\r\n", windows.replace('\n', "\r\n")),
        )
        .unwrap();
        p
    } else {
        let p = dir.join("engine.sh");
        std::fs::write(&p, format!("#!/bin/sh\n{unix}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    }
}

fn spec(program: PathBuf, stdin: &[u8], timeout: Duration) -> RunSpec {
    RunSpec {
        program,
        args: vec!["-f".into(), "-".into()],
        stdin: stdin.to_vec(),
        timeout,
        limits: Limits::default(),
    }
}

#[tokio::test]
async fn the_engine_reads_stdin_and_its_stdout_is_the_text() {
    let root = Root::new();
    let engine = script(&root.0, "more", "cat");
    let out = run(spec(engine, b"hello from stdin", Duration::from_secs(20)))
        .await
        .unwrap();
    assert_eq!(out.trim(), "hello from stdin");
}

#[tokio::test]
async fn a_failing_engine_gives_an_error_without_its_stderr() {
    let root = Root::new();
    let engine = script(
        &root.0,
        "echo secret-stderr-text 1>&2\nexit /b 3",
        "echo secret-stderr-text >&2\nexit 3",
    );
    let err = run(spec(engine, b"x", Duration::from_secs(20)))
        .await
        .unwrap_err();
    match &err {
        RunError::Failed { code, .. } => assert_eq!(*code, Some(3)),
        other => panic!("{other:?}"),
    }
    assert!(!err.to_string().contains("secret"), "{err}");
}

#[tokio::test]
async fn a_missing_program_is_a_spawn_error() {
    let root = Root::new();
    let err = run(spec(
        root.0.join("does-not-exist"),
        b"x",
        Duration::from_secs(5),
    ))
    .await
    .unwrap_err();
    assert_eq!(err, RunError::Spawn);
}

#[tokio::test]
async fn a_hanging_engine_is_killed_at_the_timeout() {
    let root = Root::new();
    let engine = script(&root.0, "ping -n 30 127.0.0.1 >nul", "sleep 30");
    let t = Instant::now();
    let err = run(spec(engine, b"x", Duration::from_millis(700)))
        .await
        .unwrap_err();
    assert_eq!(err, RunError::Timeout);
    assert!(
        t.elapsed() < Duration::from_secs(15),
        "returned after {:?}",
        t.elapsed()
    );
}

#[tokio::test]
async fn a_cancelled_request_kills_the_engine() {
    let root = Root::new();
    let engine = script(
        &root.0,
        "ping -n 3 127.0.0.1 >nul\necho done> \"%~dp0marker.txt\"",
        "sleep 2\necho done > \"$(dirname \"$0\")/marker.txt\"",
    );
    let cancelled = tokio::time::timeout(
        Duration::from_millis(300),
        run(spec(engine, b"x", Duration::from_secs(60))),
    )
    .await;
    assert!(
        cancelled.is_err(),
        "the engine should still be running when we give up"
    );
    // The engine would have written its marker after ~2 s; a killed one never does.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(
        !root.0.join("marker.txt").exists(),
        "the engine kept running after the request was cancelled"
    );
}

// ---- the service ----

fn clip() -> Vec<u8> {
    wav::encode(&vec![200i16; 16_000], 16_000, 1, 16)
}

fn service(root: &Root, fake: Arc<FakeTranscriber>, enabled: bool) -> Arc<SpeechService> {
    let svc = SpeechService::new(root.0.join("speech"), fake, Arc::new(Offline));
    if enabled {
        svc.update_settings(&SettingsPatch {
            enabled: Some(true),
            ..Default::default()
        })
        .unwrap();
    }
    svc
}

struct Offline;

impl forge_engine::speech::download::Fetch for Offline {
    fn open(&self, _url: &str) -> Result<Box<dyn std::io::Read + Send>, String> {
        Err("no network in tests".into())
    }
}

fn listing(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, out: &mut Vec<String>) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                out.push(format!(
                    "{} {}",
                    p.display(),
                    std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0)
                ));
                if p.is_dir() {
                    walk(&p, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    out.sort();
    out
}

async fn until(what: &str, cond: impl Fn() -> bool) {
    let t = Instant::now();
    while !cond() {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_clip_becomes_text() {
    let root = Root::new();
    let svc = service(&root, FakeTranscriber::new("hello world"), true);
    let t = svc.transcribe("ann", clip(), Some("en-US")).await.unwrap();
    assert_eq!(t.text, "hello world");
    assert_eq!(t.duration_ms, 1000);
}

#[tokio::test]
async fn nothing_is_written_while_transcribing() {
    let root = Root::new();
    let svc = service(&root, FakeTranscriber::new("hello"), true);
    let before = listing(&root.0);
    for _ in 0..3 {
        svc.transcribe("ann", clip(), None).await.unwrap();
    }
    assert_eq!(listing(&root.0), before, "the data dir changed");
}

#[tokio::test]
async fn a_disabled_service_and_bad_clips_are_refused() {
    let root = Root::new();
    let off = service(&root, FakeTranscriber::new("x"), false);
    assert_eq!(
        off.transcribe("ann", clip(), None).await.unwrap_err(),
        SpeechError::NotSetUp("disabled")
    );
    let root2 = Root::new();
    let on = service(&root2, FakeTranscriber::new("x"), true);
    assert!(matches!(
        on.transcribe("ann", b"junk".to_vec(), None).await,
        Err(SpeechError::BadWav(_))
    ));
    assert!(matches!(
        on.transcribe("ann", wav::encode(&vec![0; 1000], 16_000, 1, 16), None)
            .await,
        Err(SpeechError::TooLarge(_))
    ));
    assert!(matches!(
        on.transcribe("ann", clip(), Some("xx")).await,
        Err(SpeechError::Language(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_at_a_time_a_queue_of_two_and_the_fourth_is_busy() {
    let root = Root::new();
    let gate = Arc::new(Semaphore::new(0));
    let fake = FakeTranscriber::gated("ok", gate.clone());
    let svc = service(&root, fake.clone(), true);

    let mut tasks = Vec::new();
    let s = svc.clone();
    tasks.push(tokio::spawn(async move {
        s.transcribe("a", clip(), None).await
    }));
    until("the first clip to run", || fake.started() == 1).await;
    for user in ["b", "c"] {
        let s = svc.clone();
        tasks.push(tokio::spawn(async move {
            s.transcribe(user, clip(), None).await
        }));
    }
    until("two clips to wait", || svc.queued() == 2).await;
    assert_eq!(fake.started(), 1, "only one runs at a time");
    assert_eq!(
        svc.transcribe("d", clip(), None).await.unwrap_err(),
        SpeechError::Busy
    );

    gate.add_permits(3);
    for t in tasks {
        assert_eq!(t.await.unwrap().unwrap().text, "ok");
    }
    assert_eq!(fake.started(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_clip_in_flight_per_user() {
    let root = Root::new();
    let gate = Arc::new(Semaphore::new(0));
    let fake = FakeTranscriber::gated("ok", gate.clone());
    let svc = service(&root, fake.clone(), true);
    let s = svc.clone();
    let first = tokio::spawn(async move { s.transcribe("ann", clip(), None).await });
    until("the first clip to run", || fake.started() == 1).await;
    assert_eq!(
        svc.transcribe("ann", clip(), None).await.unwrap_err(),
        SpeechError::UserBusy
    );
    gate.add_permits(1);
    first.await.unwrap().unwrap();
    // Free again afterwards.
    gate.add_permits(1);
    svc.transcribe("ann", clip(), None).await.unwrap();
}

#[tokio::test]
async fn transcriptions_are_rate_limited_per_user() {
    let root = Root::new();
    let svc = service(&root, FakeTranscriber::new("x"), true);
    for _ in 0..forge_engine::speech::PER_MINUTE {
        svc.transcribe("ann", clip(), None).await.unwrap();
    }
    assert_eq!(
        svc.transcribe("ann", clip(), None).await.unwrap_err(),
        SpeechError::RateLimited
    );
    svc.transcribe("bob", clip(), None).await.unwrap();
}

#[tokio::test]
async fn an_engine_error_is_passed_on_and_frees_the_user() {
    let root = Root::new();
    let fake = FakeTranscriber::new("x");
    fake.fail_with(SpeechError::Engine(
        "the speech engine failed: engine crashed (exit 3)".into(),
    ));
    let svc = service(&root, fake, true);
    assert!(matches!(
        svc.transcribe("ann", clip(), None).await,
        Err(SpeechError::Engine(_))
    ));
    assert!(
        matches!(
            svc.transcribe("ann", clip(), None).await,
            Err(SpeechError::Engine(_))
        ),
        "not stuck as busy"
    );
}

#[tokio::test]
async fn the_status_has_no_paths_and_reports_the_setup() {
    let root = Root::new();
    let svc = service(&root, FakeTranscriber::new("x"), true);
    let status = svc.status().await;
    assert!(status.enabled && status.ready && status.problem.is_none());
    let json = serde_json::to_string(&status).unwrap();
    assert!(!json.contains(root.0.to_string_lossy().as_ref()), "{json}");
    assert!(status
        .models
        .iter()
        .any(|m| m.name == "small-q5_1" && m.recommended));
    let off = service(&Root::new(), FakeTranscriber::new("x"), false)
        .status()
        .await;
    assert_eq!((off.ready, off.problem), (false, Some("disabled")));
}

#[tokio::test]
async fn models_download_through_the_fetcher_and_an_unknown_one_is_refused() {
    let root = Root::new();
    let svc = service(&root, FakeTranscriber::new("x"), true);
    assert!(matches!(
        svc.start_download("tiny"),
        Err(SpeechError::NotFound(_))
    ));
    assert!(
        matches!(
            svc.delete_model("small-q5_1"),
            Err(SpeechError::NotFound(_))
        ),
        "not installed"
    );
    // The fetcher is offline: the download fails and the failure is shown, with no file left.
    svc.start_download("base-q5_1").unwrap();
    let t = Instant::now();
    while !svc
        .status()
        .await
        .download
        .is_some_and(|d| d.error.is_some())
    {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "the failed download was not reported"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!svc.models_dir().join("ggml-base-q5_1.bin").exists());
    assert!(!svc.models_dir().join("ggml-base-q5_1.bin.part").exists());
}

// ---- the real engine (ignored: needs the installed whisper-cli and model; never downloads) ----

/// Speak `text` with Windows SAPI into a 16 kHz mono 16-bit WAV in `dir`.
#[cfg(windows)]
fn speak(dir: &Path, name: &str, text: &str) -> Vec<u8> {
    let out = dir.join(name);
    let script = dir.join("speak.ps1");
    std::fs::write(
        &script,
        "param($out,$text)\r\nAdd-Type -AssemblyName System.Speech\r\n$s = New-Object System.Speech.Synthesis.SpeechSynthesizer\r\n$f = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono)\r\n$s.SetOutputToWaveFile($out, $f)\r\n$s.Speak($text)\r\n$s.Dispose()\r\n",
    )
    .unwrap();
    let st = std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .arg(&out)
        .arg(text)
        .status()
        .unwrap();
    assert!(st.success(), "SAPI failed");
    std::fs::read(&out).unwrap()
}

/// Forge's real transcriber (argv builder, temp file, runner, cleanup) on a spoken clip. Run with
/// `cargo test -p forge-engine --test it real_engine -- --ignored --nocapture`. `FORGE_SPEECH_DIR` overrides
/// `C:\ProgramData\ClaudeForge\data\speech` (read only: the temp clip goes to this test's own folder).
#[cfg(windows)]
#[tokio::test]
#[ignore = "needs the installed whisper-cli and model"]
async fn real_engine_returns_punctuated_text() {
    use forge_engine::speech::{catalog, download, Transcriber, WhisperCli};
    let speech = PathBuf::from(
        std::env::var("FORGE_SPEECH_DIR")
            .unwrap_or_else(|_| r"C:\ProgramData\ClaudeForge\data\speech".into()),
    );
    let model = catalog::find("large-v3-turbo-q5_0").unwrap();
    let binary = speech.join("bin").join("whisper-cli.exe");
    let model_path = download::model_path(&speech.join("models"), model);
    assert!(
        binary.is_file() && model_path.is_file(),
        "engine not installed"
    );
    let root = Root::new();
    let wav_bytes = speak(
        &root.0,
        "clip.wav",
        "Hello there. How are you doing today? I am fine, thanks, and you?",
    );
    let info = wav::validate(&wav_bytes).unwrap();
    let temp_dir = root.0.join("tmp");
    let started = Instant::now();
    let text = WhisperCli
        .transcribe(forge_engine::speech::TranscribeJob {
            wav: wav_bytes,
            temp_dir: temp_dir.clone(),
            lang: "en".into(),
            model,
            model_path,
            binary,
            threads: 4,
            gpu: false,
            duration_ms: info.duration_ms,
        })
        .await
        .unwrap();
    println!("{} ms: {text}", started.elapsed().as_millis());
    let lower = text.to_lowercase();
    assert!(
        lower.contains("how are you") && lower.contains("fine"),
        "got: {text:?}"
    );
    assert!(text.contains('?'), "no punctuation: {text:?}");
    assert_eq!(
        std::fs::read_dir(&temp_dir).unwrap().count(),
        0,
        "temp clip not deleted"
    );
}
