import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import type { LocalSpeechStatus, SpeechProblem, SpeechSettings, SpeechSettingsPatch } from "../api/types";
import { startLocalRecogniser } from "../state/localRecogniser";
import { formatSize } from "../util/attachments";
import { Modal } from "./ui/Modal";

const PROBLEMS: Record<SpeechProblem, string> = {
  disabled: "Local dictation is turned off.",
  no_binary: "The engine program (whisper-cli) was not found. Put it in the speech folder of the data directory (docs/speech.md).",
  binary_fails: "The engine program was found but does not start.",
  no_model: "The model is not downloaded yet.",
  bad_model: "The model file is damaged: delete it and download it again.",
};

type TestState = { phase: "idle" } | { phase: "recording" } | { phase: "transcribing" } | { phase: "done"; text: string } | { phase: "failed"; message: string };

/** Admin: the local dictation engine (docs/design/page-speech-local.md): status, enabling, model download, threads, GPU, and a 3 s test. */
export function SpeechSettingsDialog({ onClose }: { onClose: () => void }) {
  const [settings, setSettings] = useState<SpeechSettings | null>(null);
  const [status, setStatus] = useState<LocalSpeechStatus | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [test, setTest] = useState<TestState>({ phase: "idle" });
  const [binary, setBinary] = useState("");
  const recorder = useRef<{ abort(): void } | null>(null);

  const load = useCallback(async () => {
    try {
      const [s, st] = await Promise.all([api.speechSettings(), api.speechStatus()]);
      setSettings(s);
      setStatus(st.local);
      setBinary((b) => (b === "" ? s.binary ?? "" : b));
    } catch (e) {
      setErr((e as Error).message);
    }
  }, []);
  useEffect(() => {
    void load();
    return () => recorder.current?.abort();
  }, [load]);
  // While a model downloads, follow its progress.
  const downloading = !!status?.download && !status.download.error;
  useEffect(() => {
    if (!downloading) return;
    const t = window.setInterval(() => void load(), 1000);
    return () => window.clearInterval(t);
  }, [downloading, load]);

  const run = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    setErr(null);
    try {
      await fn();
      await load();
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const update = (patch: SpeechSettingsPatch) => run(() => api.updateSpeechSettings(patch));

  const startTest = () => {
    setTest({ phase: "recording" });
    let text = "";
    const rec = startLocalRecogniser({
      lang: navigator.language || "en-US",
      interim: false,
      onResult: (t) => {
        text = t;
      },
      onTranscribing: () => setTest({ phase: "transcribing" }),
      onEnd: (error, message) => {
        recorder.current = null;
        setTest(error ? { phase: "failed", message: message || `Failed (${error}).` } : text ? { phase: "done", text } : { phase: "failed", message: "Nothing was heard." });
      },
    });
    recorder.current = rec;
    window.setTimeout(() => rec.stop(), 3000);
  };

  const model = status?.models.find((m) => m.name === settings?.model);
  const progress = status?.download && !status.download.error && status.download.total ? Math.round((status.download.bytes / status.download.total) * 100) : null;

  return (
    <Modal title="Dictation settings" onClose={onClose}>
      {!settings || !status ? (
        err ? <div className="callout error">{err}</div> : <div className="muted">Loading…</div>
      ) : (
        <div className="form">
          <p className="muted small">
            Local dictation turns speech into text on this machine with whisper.cpp. Audio is processed in memory and never stored or logged; pages only get the text.
          </p>
          <div className={`callout ${status.ready ? "ok" : ""}`}>
            {status.ready ? "Ready." : status.problem ? PROBLEMS[status.problem] : "Not ready."}
            {settings.setup_problem && status.problem === "disabled" && <div className="small">Setup: {PROBLEMS[settings.setup_problem]}</div>}
          </div>
          <label className="field">
            <span className="field-label">
              <input type="checkbox" checked={settings.enabled} disabled={busy} onChange={(e) => void update({ enabled: e.target.checked })} /> enable local dictation
            </span>
          </label>

          <label className="field">
            <span className="field-label">model</span>
            <select value={settings.model} disabled={busy} onChange={(e) => void update({ model: e.target.value })}>
              {status.models.map((m) => (
                <option key={m.name} value={m.name}>
                  {m.name} ({formatSize(m.size)}){m.recommended ? " · recommended" : ""}
                  {m.english_only ? " · English only" : ""}
                  {m.verified ? " · installed" : m.installed ? " · installed, not checked" : ""}
                </option>
              ))}
            </select>
          </label>
          <div className="pv-row">
            {model?.installed ? (
              <button className="btn small" disabled={busy} onClick={() => void run(() => api.deleteSpeechModel(settings.model))}>
                Delete model
              </button>
            ) : (
              <button className="btn small primary" disabled={busy || downloading} onClick={() => void run(() => api.downloadSpeechModel(settings.model))}>
                {downloading ? "Downloading…" : "Download model"}
              </button>
            )}
            {progress !== null && <span className="muted small">{progress}% of {formatSize(status.download!.total)}</span>}
          </div>
          {status.download?.error && <div className="callout error">Download failed: {status.download.error}</div>}

          <label className="field">
            <span className="field-label">engine program (empty: the speech folder, then PATH)</span>
            <input value={binary} placeholder="whisper-cli" onChange={(e) => setBinary(e.target.value)} onBlur={() => binary !== (settings.binary ?? "") && void update({ binary })} />
          </label>
          <label className="field">
            <span className="field-label">threads (1-{settings.max_threads})</span>
            <input type="number" min={1} max={settings.max_threads} value={settings.threads} disabled={busy} onChange={(e) => void update({ threads: Number(e.target.value) })} />
          </label>
          <label className="field">
            <span className="field-label">
              <input type="checkbox" checked={settings.gpu} disabled={busy} onChange={(e) => void update({ gpu: e.target.checked })} /> use the GPU
            </span>
            <span className="muted small">Needs a CUDA or Vulkan build of whisper.cpp. It can be unstable under load; the CPU is recommended.</span>
          </label>

          <div className="pv-row">
            <button className="btn small" disabled={!status.ready || test.phase === "recording" || test.phase === "transcribing"} onClick={startTest}>
              Test (3 s from your microphone)
            </button>
            {test.phase === "recording" && <span className="muted small">● Recording…</span>}
            {test.phase === "transcribing" && <span className="muted small">Transcribing… (microphone off)</span>}
          </div>
          {test.phase === "done" && <div className="callout ok">{test.text}</div>}
          {test.phase === "failed" && <div className="callout error">{test.message}</div>}
          {err && <div className="callout error">{err}</div>}
        </div>
      )}
    </Modal>
  );
}
