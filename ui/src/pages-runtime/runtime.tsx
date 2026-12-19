// Interactive pages runtime: boots inside the sandboxed page document served at
// /p/{project}/{page}/{secret}. Loads the page's TSX, compiles it with sucrase,
// provides the `forge` module and keeps state/source live over SSE.
// Built as a classic IIFE (pages-runtime.js): module scripts would need CORS from
// the opaque origin.
import * as React from "react";
import { createRoot } from "react-dom/client";
import { compilePage, loadPage } from "./compile";
import { getPath, type Json, type StateOp } from "./patch";
import { buildEmit, sendEvent } from "./validate";
import { HostLink, NO_FORGE_REASON, NO_FORGE_SPEECH_REASON, blobName, filesOfDrop, filesOfPaste, type EndReason, type PageFile, type SpeechMode, type UploadCaps } from "./host";
import { appendDictation } from "../util/pageSpeech";
import { ICON_BADGE, fileIcon, formatSize, type FileKind } from "../util/attachments";
import { makeDiagram, parseDiagram, validateDiagram, diagramFromText, diagramToText, layoutDiagram, diagramToSvg, diagramToPng, type DiagramStore } from "./diagram/index.ts";
import { agentName, agentText, ago, anyWorking, applyActivity, emptyActivity, eventRows, isActive, noteSent, phase, type Activity } from "./activity";

// ---- store -------------------------------------------------------------------

let state: Json = {};
let allowedTargets: string[] = [];
let version = 0;
const listeners = new Set<() => void>();
const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => void listeners.delete(fn);
};
function setState(s: Json) {
  state = s;
  listeners.forEach((l) => l());
}

const base = (() => {
  const u = new URL(document.baseURI);
  u.search = "";
  u.hash = "";
  return u.href.replace(/\/+$/, "");
})();

// ---- activity (target agents and delivery of this page's events) -------------

let activity: Activity = emptyActivity;
const activityListeners = new Set<() => void>();
function setActivity(a: Activity) {
  activity = a;
  activityListeners.forEach((l) => l());
}
const subscribeActivity = (fn: () => void) => {
  activityListeners.add(fn);
  return () => void activityListeners.delete(fn);
};
function useActivity(): Activity {
  return React.useSyncExternalStore(
    subscribeActivity,
    () => activity,
    () => emptyActivity,
  );
}
function useNow(ms = 1000): number {
  const [now, setNow] = React.useState(Date.now());
  React.useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(t);
  }, [ms]);
  return now;
}

// ---- notices -----------------------------------------------------------------

type Notice = { kind: "error" | "note"; text: string } | null;
let setNotice: (n: Notice) => void = () => {};
let noticeTimer: ReturnType<typeof setTimeout> | undefined;
function notify(kind: "error" | "note", text: string, ms = 6000) {
  setNotice({ kind, text });
  clearTimeout(noticeTimer);
  if (ms) noticeTimer = setTimeout(() => setNotice(null), ms);
}

// ---- forge module ------------------------------------------------------------

/** Resolves to the event id, or `false` after showing the error. */
async function post(body: { type: string; data?: unknown; targets?: string[]; files?: string[] }): Promise<string | false> {
  const r = await sendEvent(fetch, `${base}/events`, body);
  if ("id" in r) {
    setActivity(noteSent(activity, r.id, body.type));
    return r.id;
  }
  notify("error", r.status === 429 ? `Slow down: ${r.error}` : `Could not send: ${r.error}`);
  return false;
}

/** Send an event to the page's target agents. `page.` is prefixed to the type when missing.
 *  Resolves to the event id (truthy) or `false` when it could not be sent. */
export async function emit(type: string, data?: unknown, opts?: { targets?: string[]; files?: readonly (string | { id: string })[] }): Promise<string | false> {
  let body;
  try {
    body = buildEmit(type, data, opts, allowedTargets);
  } catch (e) {
    notify("error", (e as Error).message);
    throw e;
  }
  return post(body);
}

/** The shared state value at a dotted path (`""` = the whole state); re-renders on change. */
export function useForgeState<T = any>(path?: string, fallback?: T): T {
  const v = React.useSyncExternalStore(
    subscribe,
    () => getPath(state, path),
    () => undefined,
  );
  return (v === undefined ? fallback : v) as T;
}

export function Button(props: { event: string; data?: unknown; targets?: string[]; children?: React.ReactNode; className?: string; disabled?: boolean }) {
  const [busy, setBusy] = React.useState(false);
  // undefined: nothing sent; null: sending; string: the event id
  const [id, setId] = React.useState<string | null | undefined>(undefined);
  const act = useActivity();
  const ph = id === undefined ? null : phase(act, id);
  // Show the status while it is in flight and briefly after it ended.
  const [shown, setShown] = React.useState(false);
  React.useEffect(() => {
    if (!ph) return;
    if (isActive(ph.status)) return setShown(true);
    const t = setTimeout(() => setShown(false), 4000);
    return () => clearTimeout(t);
  }, [ph?.status, ph?.text]);
  return (
    <span className="forge-btn-wrap">
      <button
        className={props.className ?? "forge-btn"}
        disabled={busy || props.disabled}
        onClick={() => {
          setBusy(true);
          setId(null);
          emit(props.event, props.data, props.targets ? { targets: props.targets } : undefined)
            .catch(() => false as const)
            .then((r) => setId(r || undefined))
            .finally(() => setBusy(false));
        }}
      >
        {props.children ?? props.event}
      </button>
      {ph && shown && <span className={`forge-status ${ph.status}`}>{ph.text}</span>}
    </span>
  );
}

/** A question box: emits `page.question` {id, text}; shows `state.answers[id]` once an agent fills it. */
export function Ask(props: { id: string; prompt?: string; placeholder?: string; multiline?: boolean; targets?: string[]; dictate?: DictateOption }) {
  const answer = useForgeState<unknown>(`answers.${props.id}`);
  const [text, setText] = React.useState("");
  const [sent, setSent] = React.useState<string | null>(null);
  const [eventId, setEventId] = React.useState<string | null | undefined>(undefined);
  const act = useActivity();
  const ph = eventId === undefined ? null : phase(act, eventId);
  const who = act.deliveries.find((d) => d.id === eventId && d.status === "working");
  const send = async () => {
    const t = text.trim();
    if (!t) return;
    setEventId(null);
    const r = await emit("page.question", { id: props.id, text: t }, props.targets ? { targets: props.targets } : undefined).catch(() => false as const);
    if (r) {
      setSent(t);
      setEventId(r);
      setText("");
    } else setEventId(undefined);
  };
  const has = answer !== undefined && answer !== null && answer !== "";
  return (
    <div className="forge-ask">
      {props.prompt && <div className="forge-ask-prompt">{props.prompt}</div>}
      <div className="forge-ask-row">
        {props.multiline ? (
          <textarea value={text} rows={3} placeholder={props.placeholder ?? "Type here…"} onChange={(e) => setText(e.target.value)} />
        ) : (
          <input value={text} placeholder={props.placeholder ?? "Type here…"} onChange={(e) => setText(e.target.value)} onKeyDown={(e) => e.key === "Enter" && void send()} />
        )}
        {props.dictate && <Dictate value={text} onChange={setText} {...dictateProps(props.dictate)} />}
        <button className="forge-btn" disabled={!text.trim()} onClick={() => void send()}>
          Send
        </button>
      </div>
      {sent && !has && (
        <div className="forge-pending">
          Asked: “{sent}” —{" "}
          {ph?.status === "working" && who
            ? `${agentName(who.target)} is thinking…`
            : ph?.status === "failed"
              ? `${ph.text}; try again`
              : ph?.status === "done"
                ? "the agent finished without an answer yet…"
                : ph && ph.status !== "sending"
                  ? `${ph.text}, waiting for an answer…`
                  : "waiting for an answer…"}
        </div>
      )}
      {has && <div className="forge-answer">{typeof answer === "string" ? answer : JSON.stringify(answer, null, 2)}</div>}
    </div>
  );
}


// ---- file and image uploads (docs/design/page-uploads.md) -------------------------------

const link = new HostLink({
  parent: window.parent !== window ? window.parent : null,
  forgeOrigin: new URL(document.baseURI).origin,
  setTimeout: (fn, ms) => window.setTimeout(fn, ms),
  clearTimeout: (t) => window.clearTimeout(t as number),
  newReq: () => (typeof crypto !== "undefined" && crypto.randomUUID ? crypto.randomUUID() : `r${Date.now().toString(36)}${Math.random().toString(36).slice(2)}`),
});
window.addEventListener("message", (ev) => link.onMessage(ev));

/** What the page may upload right now (the host's answer; disabled with a reason in the share view). */
function useUploadCaps(): UploadCaps {
  return React.useSyncExternalStore(
    link.subscribe,
    () => link.getCaps().upload,
    () => link.getCaps().upload,
  );
}

/** The browser's file picker, inside the page (no user activation has to cross the frame). */
function pickFiles(opts?: { accept?: string; multiple?: boolean }): Promise<File[]> {
  return new Promise((resolve) => {
    const input = document.createElement("input");
    input.type = "file";
    if (opts?.accept) input.accept = opts.accept;
    input.multiple = opts?.multiple === true;
    input.style.display = "none";
    document.body.appendChild(input);
    const done = (files: File[]) => {
      input.remove();
      resolve(files);
    };
    input.addEventListener("change", () => done(Array.from(input.files ?? [])));
    input.addEventListener("cancel", () => done([]));
    input.click();
  });
}

async function uploadBlobs(items: { blob: Blob; name: string }[]): Promise<{ files: PageFile[]; errors: string[] }> {
  const results = await link.attach(items);
  const files: PageFile[] = [];
  const errors: string[] = [];
  for (const r of results) {
    if (r.ok) files.push(r.file);
    else errors.push(r.error);
  }
  return { files, errors };
}

/** Ask for files with the browser's picker and upload them through Forge. Resolves to the files
 *  (id, name, size, media_type, kind, thumb?); throws when nothing could be uploaded. */
export async function attach(opts?: { accept?: string; multiple?: boolean }): Promise<PageFile[]> {
  const picked = await pickFiles(opts);
  if (picked.length === 0) return [];
  const { files, errors } = await uploadBlobs(picked.map((b, i) => ({ blob: b, name: blobName(b, i) })));
  if (files.length === 0) throw new Error(errors.join("\n") || "the upload failed");
  if (errors.length) notify("error", errors.join("\n"));
  return files;
}

/** Upload a Blob or File the page got itself (a drop, a paste, a canvas). */
export async function attachData(data: Blob | File, name?: string): Promise<PageFile> {
  const { files, errors } = await uploadBlobs([{ blob: data, name: name || blobName(data) }]);
  if (!files[0]) throw new Error(errors.join("\n") || "the upload failed");
  return files[0];
}

/** Remove a file this page uploaded since it was opened and no agent has received yet. */
export function removeAttachment(id: string): Promise<void> {
  return link.remove(id);
}

/** State for a page's own upload UI: the files so far, add/pick/remove/clear, busy, error, and
 *  whether uploading works here (`enabled`, else `reason`). `remaining`: what the page may still upload. */
export function useAttachments(opts?: { accept?: string; multiple?: boolean }) {
  const caps = useUploadCaps();
  const [files, setFiles] = React.useState<PageFile[]>([]);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const have = React.useRef(files);
  have.current = files;

  const add = React.useCallback(
    async (blobs: ArrayLike<Blob>) => {
      let list = Array.from(blobs);
      if (list.length === 0) return;
      if (!caps.enabled) return setError(caps.reason || NO_FORGE_REASON);
      const room = Math.max(0, caps.max_files_per_message - have.current.length);
      let note: string | null = null;
      if (list.length > room) {
        note = `At most ${caps.max_files_per_message} files per message.`;
        list = list.slice(0, room);
      }
      if (list.length === 0) return setError(note);
      setBusy(true);
      setError(null);
      try {
        const r = await uploadBlobs(list.map((b, i) => ({ blob: b, name: blobName(b, i) })));
        setFiles((f) => [...f, ...r.files]);
        const msgs = [...r.errors, ...(note ? [note] : [])];
        if (msgs.length) setError(msgs.join("\n"));
      } catch (e) {
        setError((e as Error).message);
      } finally {
        setBusy(false);
      }
    },
    [caps],
  );
  const pick = React.useCallback(async (o?: { accept?: string; multiple?: boolean }) => add(await pickFiles({ multiple: true, ...opts, ...o })), [add, opts?.accept, opts?.multiple]);
  const remove = React.useCallback(async (id: string) => {
    try {
      await removeAttachment(id);
      setFiles((f) => f.filter((x) => x.id !== id));
      setError(null);
    } catch (e) {
      setError((e as Error).message);
    }
  }, []);
  const clear = React.useCallback(() => {
    setFiles([]);
    setError(null);
  }, []);
  return { files, add, pick, remove, clear, busy, error, enabled: caps.enabled, reason: caps.reason, remaining: { files: caps.remaining_files, bytes: caps.remaining_bytes } };
}

// ---- dictation (docs/design/page-speech.md) ------------------------------------------------

/** `dictate` on `Ask` / `AttachBox`: `true` or the options of `<Dictate>`. */
type DictateOption = true | { lang?: string; mode?: SpeechMode };
const dictateProps = (d: DictateOption) => (d === true ? {} : d);

/** Why a session ended, as the user should read it (null: a normal end, nothing to say). */
export function endMessage(reason: EndReason, error?: string): string | null {
  switch (reason) {
    case "denied":
      return "Dictation was not enabled.";
    case "busy":
      return "Another dictation is running.";
    case "rate":
      return "Dictation limit reached: enable it again in Forge.";
    case "unsupported":
      return "Dictation isn't available in this browser.";
    case "error":
      return error || "Dictation failed.";
    default:
      return null;
  }
}

export type SpeechOptions = { lang?: string; mode?: SpeechMode; interim?: boolean; maxSeconds?: number; onFinal?: (text: string) => void };

/**
 * Dictation through the Forge UI: `start()` / `stop()`, the recognised text (`interim` while speaking, `onFinal`
 * for each final piece), `state`, and whether it works here (`enabled`, else `reason`). The page never gets audio.
 */
export function useSpeech(opts: SpeechOptions = {}) {
  const caps = React.useSyncExternalStore(
    link.subscribe,
    () => link.getCaps().speech,
    () => link.getCaps().speech,
  );
  const [state, setState] = React.useState<"idle" | "waiting" | "listening" | "transcribing">("idle");
  const [interim, setInterim] = React.useState("");
  const [error, setError] = React.useState<string | null>(null);
  const [ended, setEnded] = React.useState<EndReason | null>(null);
  const req = React.useRef<string | null>(null);
  const optsRef = React.useRef(opts);
  optsRef.current = opts;
  const alive = React.useRef(true);
  React.useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
      if (req.current) link.speechStop(req.current);
    };
  }, []);

  const start = React.useCallback((): Promise<void> => {
    if (!caps.enabled) return Promise.reject(new Error(caps.reason || NO_FORGE_SPEECH_REASON));
    if (req.current) return Promise.resolve();
    const o = optsRef.current;
    setError(null);
    setEnded(null);
    return new Promise<void>((resolve, reject) => {
      let settled = false;
      const settle = (err?: Error) => {
        if (settled) return;
        settled = true;
        err ? reject(err) : resolve();
      };
      let mine: string | null = null;
      mine = link.speechStart(
        { mode: o.mode ?? "hold", lang: o.lang, interim: o.interim !== false, maxMs: Math.round((o.maxSeconds ?? 60) * 1000) },
        {
          onState: (st) => {
            if (!alive.current) return;
            setState(st);
            if (st === "listening") settle();
          },
          onText: (_seq, final, text) => {
            if (!alive.current) return;
            if (final) {
              setInterim("");
              optsRef.current.onFinal?.(text);
            } else setInterim(text);
          },
          onEnd: (reason, err) => {
            if (req.current === mine) req.current = null;
            const msg = endMessage(reason, err);
            if (alive.current) {
              setState("idle");
              setInterim("");
              setEnded(reason);
              setError(msg);
            }
            settle(new Error(msg ?? "Dictation ended."));
          },
        },
      );
      req.current = mine;
    });
  }, [caps]);
  const stop = React.useCallback(() => {
    if (req.current) link.speechStop(req.current);
  }, []);
  return { enabled: caps.enabled, reason: caps.reason, engine: caps.engine, armed: caps.armed, listening: state === "listening", state, interim, error, ended, start, stop };
}

/**
 * A microphone button that appends recognised text to `value` through `onChange` (the box stays editable).
 * `mode="hold"` (default) is push-to-talk; `"toggle"` starts and stops with clicks. Interim text shows under the button.
 */
export function Dictate(props: { value: string; onChange: (value: string) => void; mode?: SpeechMode; lang?: string; label?: string; maxSeconds?: number }) {
  const mode = props.mode ?? "hold";
  const valueRef = React.useRef(props.value);
  valueRef.current = props.value;
  const sp = useSpeech({
    lang: props.lang,
    mode,
    maxSeconds: props.maxSeconds,
    onFinal: (text) => {
      // Several finals can arrive before the next render: build on the last one.
      valueRef.current = appendDictation(valueRef.current, text);
      props.onChange(valueRef.current);
    },
  });
  const begin = () => void sp.start().catch(() => {});
  const busy = sp.state !== "idle";
  const hint = !sp.enabled
    ? sp.reason
    : sp.error ??
      (mode === "hold" && sp.ended === "denied" && sp.armed
        ? "Dictation enabled: press and hold again."
        : sp.state === "waiting"
          ? "Waiting for Forge: enable dictation above the page."
          : sp.state === "transcribing"
            ? "Transcribing…"
            : null);
  const label = props.label ?? (mode === "hold" ? "Hold to talk" : "Dictate");
  const holdHandlers =
    mode === "hold"
      ? {
          onPointerDown: (e: React.PointerEvent<HTMLButtonElement>) => {
            if (e.button !== 0) return;
            e.currentTarget.setPointerCapture?.(e.pointerId);
            begin();
          },
          onPointerUp: sp.stop,
          onPointerCancel: sp.stop,
          onKeyDown: (e: React.KeyboardEvent) => {
            if (e.key === "Escape") sp.stop();
            if ((e.key === " " || e.key === "Enter") && !e.repeat) {
              e.preventDefault();
              begin();
            }
          },
          onKeyUp: (e: React.KeyboardEvent) => (e.key === " " || e.key === "Enter") && sp.stop(),
          onBlur: sp.stop,
        }
      : { onClick: () => (busy ? sp.stop() : begin()), onKeyDown: (e: React.KeyboardEvent) => e.key === "Escape" && sp.stop() };
  return (
    <span className="forge-dictate">
      <button
        type="button"
        className={`forge-btn ghost forge-mic${sp.listening ? " on" : ""}`}
        disabled={!sp.enabled}
        title={sp.enabled ? label : sp.reason}
        aria-pressed={sp.listening}
        style={{ touchAction: "none", userSelect: "none", WebkitUserSelect: "none" }}
        onContextMenu={(e) => e.preventDefault()}
        {...holdHandlers}
      >
        {sp.listening ? "● Listening…" : `🎤 ${label}`}
      </button>
      {sp.interim && <span className="forge-dictate-interim">{sp.interim}</span>}
      {hint && <span className="forge-attach-hint">{hint}</span>}
    </span>
  );
}

/** A textarea that takes pasted and dropped files and has an Attach button, thumbnails and Send.
 *  With `event`, Send emits it with `{...data, text}` and the file ids; without, it only reports `{text, files}` through `onChange`. */
export function AttachBox(props: {
  event?: string;
  data?: Record<string, unknown>;
  placeholder?: string;
  accept?: string;
  multiple?: boolean;
  targets?: string[];
  rows?: number;
  label?: string;
  dictate?: DictateOption;
  onSent?: (sent: { id: string; text: string; files: PageFile[] }) => void;
  onChange?: (value: { text: string; files: PageFile[] }) => void;
}) {
  const a = useAttachments({ accept: props.accept, multiple: props.multiple !== false });
  const [text, setText] = React.useState("");
  const [sending, setSending] = React.useState(false);
  const [over, setOver] = React.useState(false);
  const { onChange } = props;
  React.useEffect(() => onChange?.({ text, files: a.files }), [text, a.files]);
  const full = a.remaining.files <= 0 || (props.multiple === false && a.files.length >= 1);
  const canAttach = a.enabled && !a.busy && !full;
  const canSend = !!props.event && !sending && !a.busy && (text.trim() !== "" || a.files.length > 0);
  const send = async () => {
    if (!props.event || !canSend) return;
    setSending(true);
    const files = a.files;
    const r = await emit(props.event, { ...props.data, text }, { targets: props.targets, files }).catch(() => false as const);
    setSending(false);
    if (r) {
      props.onSent?.({ id: r, text, files });
      setText("");
      a.clear();
    }
  };
  return (
    <div
      className={`forge-attach${over ? " over" : ""}`}
      onDragOver={(e) => {
        if (!a.enabled) return;
        e.preventDefault();
        setOver(true);
      }}
      onDragLeave={() => setOver(false)}
      onDrop={(e) => {
        setOver(false);
        if (!a.enabled) return;
        e.preventDefault();
        void a.add(filesOfDrop(e.dataTransfer));
      }}
    >
      {props.label && <div className="forge-ask-prompt">{props.label}</div>}
      <textarea
        value={text}
        rows={props.rows ?? 3}
        placeholder={props.placeholder ?? (a.enabled ? "Type here, or paste or drop files…" : "Type here…")}
        onChange={(e) => setText(e.target.value)}
        onPaste={(e) => {
          const files = a.enabled ? filesOfPaste(e.clipboardData) : [];
          if (files.length === 0) return;
          e.preventDefault();
          void a.add(files);
        }}
      />
      {a.files.length > 0 && (
        <div className="forge-attach-files">
          {a.files.map((f) => (
            <div key={f.id} className={`forge-attach-item${f.thumb ? " img" : ""}`} title={`${f.name} · ${formatSize(f.size)}`}>
              {f.thumb ? <img src={f.thumb} alt={f.name} /> : <span className="forge-attach-badge">{ICON_BADGE[fileIcon(f.name, f.kind as FileKind)]}</span>}
              <span className="forge-attach-name">{f.name}</span>
              <span className="forge-attach-size">{formatSize(f.size)}</span>
              <button type="button" className="forge-attach-x" aria-label={`Remove ${f.name}`} onClick={() => void a.remove(f.id)}>
                ✕
              </button>
            </div>
          ))}
        </div>
      )}
      <div className="forge-attach-row">
        <button type="button" className="forge-btn ghost" disabled={!canAttach} onClick={() => void a.pick()} title={a.enabled ? "Attach files" : a.reason}>
          {a.busy ? "Uploading…" : "Attach"}
        </button>
        {props.dictate && <Dictate value={text} onChange={setText} {...dictateProps(props.dictate)} />}
        {props.event && (
          <button type="button" className="forge-btn" disabled={!canSend} onClick={() => void send()}>
            Send
          </button>
        )}
        {!a.enabled && a.reason && <span className="forge-attach-hint">{a.reason}</span>}
        {a.enabled && a.remaining.files <= 0 && <span className="forge-attach-hint">This page can't take more files.</span>}
      </div>
      {a.error && <div className="forge-attach-error">{a.error}</div>}
    </div>
  );
}

/** Patch this page's own shared state through the Forge UI (the same ops as `patch_page_state`, including `test`). Rejects with the error. */
export function patchForgeState(ops: StateOp[]): Promise<void> {
  return link.patchState(ops);
}

// The diagram tool (docs/design/page-diagrams.md): the store it needs from this runtime.
const diagramStore: DiagramStore = {
  useValue: (path) => useForgeState(path),
  useCaps: () =>
    React.useSyncExternalStore(
      link.subscribe,
      () => link.getCaps().state,
      () => link.getCaps().state,
    ),
  patch: (ops, flush) => link.patchState(ops, flush),
  fetchValue: async (path) => getPath((await getJson("/state")) as Json, path),
  emit: (type, data) => emit(type, data),
  report: (kind, path, message) => report(kind, new Error(message), path),
};
const { Diagram, useDiagram } = makeDiagram(diagramStore);

const forgeModule = {
  useForgeState,
  emit,
  Button,
  Ask,
  AttachBox,
  useAttachments,
  attach,
  attachData,
  removeAttachment,
  useSpeech,
  Dictate,
  patchForgeState,
  Diagram,
  useDiagram,
  parseDiagram,
  validateDiagram,
  diagramFromText,
  diagramToText,
  layoutDiagram,
  diagramToSvg,
  diagramToPng,
};

// ---- error reporting -----------------------------------------------------------

const reported = new Set<string>();
function report(kind: "compile" | "runtime" | "diagram", err: unknown, path?: string) {
  const e = err as Error;
  const message = String(e?.message ?? err).slice(0, 2000);
  // A diagram problem is shown by the diagram itself; two diagrams on one page each report (the key has the path).
  const key = kind === "diagram" ? `diagram:${version}:${path}:${message}` : `${kind}:${version}:${message}`;
  if (kind !== "diagram") notify("error", `${kind === "compile" ? "Compile error" : "Error"}: ${message}`, 0);
  if (reported.has(key) || reported.size > 20) return;
  reported.add(key);
  void post({ type: "page.error", data: { kind, message, version, ...(path ? { path } : {}), stack: String(e?.stack ?? "").slice(0, 2000) } });
}

class Boundary extends React.Component<{ children: React.ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  componentDidCatch(error: Error) {
    report("runtime", error);
  }
  render() {
    return this.state.failed ? null : this.props.children;
  }
}

window.addEventListener("error", (ev) => report("runtime", ev.error ?? ev.message));
window.addEventListener("unhandledrejection", (ev) => report("runtime", ev.reason));

// ---- app -------------------------------------------------------------------

async function getJson(path: string) {
  const res = await fetch(`${base}${path}`, { headers: { accept: "application/json" } });
  if (!res.ok) throw Object.assign(new Error(res.statusText), { status: res.status });
  return res.json();
}

function App() {
  const [Page, setPage] = React.useState<{ C: React.ComponentType; v: number } | null>(null);
  const [gone, setGone] = React.useState<string | null>(null);
  const [notice, setN] = React.useState<Notice>(null);
  setNotice = setN;

  React.useEffect(() => {
    let closed = false;
    let es: EventSource | undefined;

    const loadSource = async () => {
      try {
        const src = await getJson("/source");
        if (src.version === version) return;
        version = src.version;
        allowedTargets = (src.targets ?? []).map((t: unknown) => (typeof t === "string" ? t : `worker:${(t as any).worker}${(t as any).worktree ? "@" + (t as any).worktree : ""}`));
        if (src.title) document.title = src.title;
        try {
          const C = loadPage(compilePage(src.source), { react: React, forge: forgeModule }, React) as React.ComponentType;
          if (!closed) {
            setPage({ C, v: src.version });
            setN((n) => (n?.kind === "error" ? null : n));
          }
        } catch (e) {
          report("compile", e);
        }
      } catch (e) {
        if ((e as { status?: number }).status === 404) setGone("This link is no longer valid.");
        else notify("error", `Could not load the page: ${(e as Error).message}`);
      }
    };
    const loadState = async () => {
      try {
        setState(await getJson("/state"));
      } catch (e) {
        if ((e as { status?: number }).status === 404) setGone("This page was removed or its link was changed.");
        /* otherwise the stream reports revocation */
      }
    };

    const connect = () => {
      es = new EventSource(`${base}/stream`);
      // EventSource hides the status of a failed (re)connect: probe /state to tell a revoked link (404) from a network blip.
      es.onerror = () => {
        void getJson("/state").catch((e) => {
          if ((e as { status?: number }).status === 404) {
            es?.close();
            setGone("This page was removed or its link was changed.");
          }
        });
      };
      es.addEventListener("hello", () => void Promise.all([loadSource(), loadState()]));
      es.addEventListener("state", (e) => {
        setState(JSON.parse((e as MessageEvent).data));
        setActivity(applyActivity(activity, "state", null));
      });
      es.addEventListener("source", () => {
        setActivity(applyActivity(activity, "source", null));
        void loadSource();
      });
      for (const name of ["activity", "agents", "delivery"]) {
        es.addEventListener(name, (e) => {
          try {
            setActivity(applyActivity(activity, name, JSON.parse((e as MessageEvent).data)));
          } catch {
            /* ignore a bad payload */
          }
        });
      }
      es.addEventListener("revoked", () => {
        es?.close();
        setGone("This page was removed or its link was changed.");
      });
    };
    void loadSource().then(loadState).then(connect);
    return () => {
      closed = true;
      es?.close();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  if (gone) return <div className="forge-gone">{gone}</div>;
  return (
    <>
      {Page && (
        <Boundary key={Page.v}>
          <Page.C />
        </Boundary>
      )}
      {notice && <div className={notice.kind === "error" ? "forge-banner" : "forge-note"}>{notice.text}</div>}
    </>
  );
}

// ---- slim header (standalone view only; Forge embeds the page without it) --------

/** Where the page lives inside the Forge app: `<prefix>/#/projects/<project>/pages/<page>`. */
function forgeUrl(href: string): string | null {
  const u = new URL(href);
  const m = u.pathname.match(/^(.*)\/p\/([^/]+)\/([^/]+)\/[^/]+\/?$/);
  return m ? `${u.origin}${m[1]}/#/projects/${m[2]}/pages/${m[3]}` : null;
}

function SlimBar() {
  const act = useActivity();
  const now = useNow();
  const [open, setOpen] = React.useState(false);
  const [title, setTitle] = React.useState(document.title);
  React.useEffect(() => {
    const obs = new MutationObserver(() => setTitle(document.title));
    obs.observe(document.querySelector("title")!, { childList: true });
    return () => obs.disconnect();
  }, []);
  const rows = eventRows(act, 10);
  const inflight = rows.filter((r) => isActive(r.status)).length;
  const url = forgeUrl(window.location.href);
  const working = anyWorking(act.agents);
  return (
    <div className="forge-bar">
      <span className="forge-bar-brand">◆ Forge</span>
      <span className="forge-bar-title">{title}</span>
      <span className="forge-bar-grow" />
      {act.agents.map((a) => (
        <span key={a.target} className={`forge-bar-agent ${a.state}`} title={agentText(a)}>
          <span className={`forge-dot${a.state === "working" ? " pulse" : ""}`} />
          {agentText(a)}
        </span>
      ))}
      {act.lastUpdate != null && <span className="forge-bar-dim">updated {ago(act.lastUpdate, now)}</span>}
      <button className={`forge-bar-btn${working || inflight ? " live" : ""}`} onClick={() => setOpen((v) => !v)} aria-expanded={open}>
        Activity{inflight ? ` (${inflight})` : ""}
      </button>
      {url && (
        <a className="forge-bar-btn" href={url} target="_top">
          Open in Forge
        </a>
      )}
      {open && (
        <div className="forge-pop">
          {rows.length === 0 && <div className="forge-bar-dim">No events sent yet.</div>}
          {rows.map((r) => (
            <div key={r.id} className="forge-pop-row">
              <span className="forge-pop-type">{r.type}</span>
              <span className={`forge-status ${r.status}`}>{r.text}</span>
              <span className="forge-bar-dim">{ago(r.at, now)}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
// Top-level (not inside Forge's iframe): Forge's own slim header with activity indicators.
const barEl = document.getElementById("forge-bar");
if (barEl && window.self === window.top) createRoot(barEl).render(<SlimBar />);
