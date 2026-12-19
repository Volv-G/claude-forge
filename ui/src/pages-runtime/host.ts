// The page's side of the host protocol for file uploads (docs/design/page-uploads.md). The page
// runs in an opaque-origin sandbox: it reads files itself (picker, paste, drop), posts them to
// the Forge UI that framed it, and gets back an opaque id plus name, type, size and a thumbnail.
// The pure parts (message checks, the link state machine) are unit-tested.
import { pastedFiles, droppedFiles, type ClipboardLike } from "../util/attachments.ts";
import { validAttachmentId, type AttachResult, type PageFile, type StateCaps, type UploadCaps } from "../util/pageHost.ts";
import { END_REASONS, MAX_TEXT_LEN, type EndReason, type SpeechCaps, type SpeechMode } from "../util/pageSpeech.ts";

/** What a dictation is doing, as the host reports it. `transcribing`: the local engine has stopped recording and is making the text. */
export type SpeechState = "waiting" | "listening" | "transcribing";

export type { AttachResult, PageFile, UploadCaps, SpeechCaps, SpeechMode, EndReason, StateCaps };

/** The capability sets the host announces. */
export interface PageCaps {
  upload: UploadCaps;
  speech: SpeechCaps;
  state: StateCaps;
}

const HOST_TAG = "page-host";
const HOST_VERSION = 1;
/** A request the host doesn't answer in this time fails. */
export const REQUEST_TIMEOUT_MS = 120_000;
/** A parent that sends no `caps` in this time isn't Forge. */
export const CAPS_TIMEOUT_MS = 3_000;
export const NO_FORGE_REASON = "Attaching files needs Forge: open this page in Forge while signed in.";
export const NO_FORGE_SPEECH_REASON = "Dictation needs Forge: open this page in Forge while signed in.";
export const NO_FORGE_STATE_REASON = "Saving needs Forge: open this page in Forge while signed in.";
/** What an older Forge UI (caps without `state`) gets. */
export const OLD_FORGE_STATE_REASON = "Saving needs a newer Forge: reload Forge.";
/** A `state.patch` the host doesn't answer in this time fails. */
export const STATE_PATCH_TIMEOUT_MS = 30_000;
/** A `speech.start` the host doesn't answer with a `speech.state` in this time fails. */
export const SPEECH_ANSWER_TIMEOUT_MS = 3_000;
/** Most files one event may carry (the server's limit per message can be lower). */
export const MAX_EVENT_FILES = 10;

export type HostReply =
  | { type: "caps"; upload: UploadCaps; speech: SpeechCaps; state: StateCaps }
  | { type: "state.patched"; req: string; ok: boolean; error?: string }
  | { type: "speech.state"; req: string; state: SpeechState }
  | { type: "speech.text"; req: string; seq: number; final: boolean; text: string }
  | { type: "speech.end"; req: string; reason: EndReason; error?: string; detail?: string }
  | { type: "attached"; req: string; results: AttachResult[] }
  | { type: "removed"; req: string; ok: boolean; error?: string };

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

const num = (v: unknown) => typeof v === "number" && Number.isFinite(v) && v >= 0;

function parseCaps(u: unknown): UploadCaps | null {
  if (!isRecord(u) || typeof u.enabled !== "boolean") return null;
  const keys = ["max_file_bytes", "max_files_per_message", "max_message_bytes", "remaining_files", "remaining_bytes"] as const;
  if (!keys.every((k) => num(u[k]))) return null;
  const caps: UploadCaps = {
    enabled: u.enabled,
    max_file_bytes: u.max_file_bytes as number,
    max_files_per_message: u.max_files_per_message as number,
    max_message_bytes: u.max_message_bytes as number,
    remaining_files: u.remaining_files as number,
    remaining_bytes: u.remaining_bytes as number,
  };
  if (typeof u.reason === "string") caps.reason = u.reason.slice(0, 300);
  return caps;
}

/** The `speech` field of `caps`; a missing or malformed one disables dictation only. */
function parseSpeechCaps(u: unknown): SpeechCaps {
  if (!isRecord(u) || typeof u.enabled !== "boolean" || typeof u.armed !== "boolean" || (u.engine !== "browser" && u.engine !== "local")) return disabledSpeech(NO_FORGE_SPEECH_REASON);
  return { enabled: u.enabled, ...(typeof u.reason === "string" ? { reason: u.reason.slice(0, 300) } : {}), engine: u.engine as "browser" | "local", armed: u.armed };
}

/** The `state` field of `caps`; a missing or malformed one disables saving only. */
export function parseStateCaps(u: unknown): StateCaps {
  if (!isRecord(u) || typeof u.enabled !== "boolean") return { enabled: false, reason: OLD_FORGE_STATE_REASON };
  return { enabled: u.enabled, ...(typeof u.reason === "string" ? { reason: u.reason.slice(0, 300) } : {}) };
}

function parseFile(f: unknown): PageFile | null {
  if (!isRecord(f) || !validAttachmentId(f.id) || typeof f.name !== "string" || !num(f.size) || typeof f.media_type !== "string" || typeof f.kind !== "string") return null;
  const file: PageFile = { id: f.id, name: f.name, size: f.size as number, media_type: f.media_type, kind: f.kind };
  if (typeof f.thumb === "string" && f.thumb.startsWith("data:image/") && f.thumb.length < 200_000) file.thumb = f.thumb;
  return file;
}

/**
 * A host message the page accepts: from the parent window (`ev.source`), from the Forge origin,
 * the protocol tag and version, and exact shapes. Anything else is ignored (null).
 */
export function acceptHostMessage(ev: { source: unknown; origin: string; data: unknown }, parent: unknown, forgeOrigin: string): HostReply | null {
  if (!parent || ev.source !== parent || ev.origin !== forgeOrigin) return null;
  const d = ev.data;
  if (!isRecord(d) || d.forge !== HOST_TAG || d.v !== HOST_VERSION) return null;
  if (d.type === "caps") {
    const upload = parseCaps(d.upload);
    return upload ? { type: "caps", upload, speech: parseSpeechCaps(d.speech), state: parseStateCaps(d.state) } : null;
  }
  if (typeof d.req !== "string") return null;
  if (d.type === "speech.state") return d.state === "waiting" || d.state === "listening" || d.state === "transcribing" ? { type: "speech.state", req: d.req, state: d.state } : null;
  if (d.type === "speech.text") {
    if (typeof d.seq !== "number" || !Number.isFinite(d.seq) || typeof d.final !== "boolean" || typeof d.text !== "string") return null;
    return { type: "speech.text", req: d.req, seq: d.seq, final: d.final, text: d.text.slice(0, MAX_TEXT_LEN) };
  }
  if (d.type === "speech.end") {
    if (typeof d.reason !== "string" || !END_REASONS.includes(d.reason as EndReason)) return null;
    return { type: "speech.end", req: d.req, reason: d.reason as EndReason, ...(typeof d.error === "string" ? { error: d.error.slice(0, 300) } : {}), ...(typeof d.detail === "string" ? { detail: d.detail.slice(0, 200) } : {}) };
  }
  if (d.type === "state.patched") return typeof d.ok === "boolean" ? { type: "state.patched", req: d.req, ok: d.ok, ...(typeof d.error === "string" ? { error: d.error.slice(0, 500) } : {}) } : null;
  if (d.type === "removed") return typeof d.ok === "boolean" ? { type: "removed", req: d.req, ok: d.ok, ...(typeof d.error === "string" ? { error: d.error.slice(0, 500) } : {}) } : null;
  if (d.type === "attached" && Array.isArray(d.results)) {
    const results: AttachResult[] = [];
    for (const r of d.results) {
      if (!isRecord(r)) return null;
      if (r.ok === true) {
        const file = parseFile(r.file);
        if (!file) return null;
        results.push({ ok: true, file });
      } else if (r.ok === false && typeof r.name === "string" && typeof r.error === "string") {
        results.push({ ok: false, name: r.name, error: r.error.slice(0, 500) });
      } else return null;
    }
    return { type: "attached", req: d.req, results };
  }
  return null;
}

/** The ids an event's `files` option stands for (strings or the files `attach` returned). */
export function fileIds(files: readonly (string | { id: string })[] | undefined): string[] {
  const ids = (files ?? []).map((f) => (typeof f === "string" ? f : f?.id));
  const seen = new Set<string>();
  for (const id of ids) {
    if (!validAttachmentId(id)) throw new Error(`\`${String(id)}\` is not a file id: pass the files that attach() returned`);
    if (seen.has(id)) throw new Error(`file \`${id}\` is attached twice`);
    seen.add(id);
  }
  if (ids.length > MAX_EVENT_FILES) throw new Error(`at most ${MAX_EVENT_FILES} files per event`);
  return ids;
}

/** A name for a pasted or dropped blob that has none (`image.png`, `file.bin`). */
export function blobName(blob: Blob, index = 0): string {
  const named = (blob as File).name;
  if (typeof named === "string" && named) return named;
  const ext = ({ "image/png": "png", "image/jpeg": "jpg", "image/gif": "gif", "image/webp": "webp", "text/plain": "txt", "application/pdf": "pdf" } as Record<string, string>)[blob.type];
  return `${ext && blob.type.startsWith("image/") ? "image" : "file"}${index ? `-${index + 1}` : ""}.${ext ?? "bin"}`;
}

/** The files a paste brings (images are left out when the clipboard also has text). */
export const filesOfPaste = (data: ClipboardLike): File[] => pastedFiles(data);
/** The files a drop brings. */
export const filesOfDrop = (data: { files: ArrayLike<File> }): File[] => droppedFiles(data);

/** What a link needs from its window; replaceable in tests. */
export interface LinkEnv {
  /** `window.parent` when the page is framed, else null. */
  parent: { postMessage(msg: unknown, origin: string): void } | null;
  forgeOrigin: string;
  setTimeout(fn: () => void, ms: number): unknown;
  clearTimeout(t: unknown): void;
  newReq(): string;
}

const disabled = (reason: string): UploadCaps => ({ enabled: false, reason, max_file_bytes: 0, max_files_per_message: 0, max_message_bytes: 0, remaining_files: 0, remaining_bytes: 0 });

const disabledSpeech = (reason: string): SpeechCaps => ({ enabled: false, reason, engine: "browser", armed: false });
const disabledCaps = (reason: string, speechReason: string, stateReason = reason ? NO_FORGE_STATE_REASON : ""): PageCaps => ({ upload: disabled(reason), speech: disabledSpeech(speechReason), state: { enabled: false, reason: stateReason } });

/** What a dictation session reports to the page. */
export interface SpeechListener {
  onState(state: SpeechState): void;
  onText(seq: number, final: boolean, text: string): void;
  onEnd(reason: EndReason, error?: string): void;
}

type SpeechEntry = { listener: SpeechListener; timer: unknown };

type Pending = { resolve(r: HostReply): void; reject(e: Error): void; timer: unknown };

/** The page's connection to the Forge UI: the capabilities it announced and the requests in flight. */
export class HostLink {
  caps: PageCaps;
  private speech = new Map<string, SpeechEntry>();
  private listeners = new Set<() => void>();
  private pending = new Map<string, Pending>();
  private capsTimer: unknown;
  private env: LinkEnv;

  constructor(env: LinkEnv) {
    this.env = env;
    if (!env.parent) {
      this.caps = disabledCaps(NO_FORGE_REASON, NO_FORGE_SPEECH_REASON);
      return;
    }
    // Disabled until the host answers `hello`; a parent that never does isn't Forge.
    this.caps = disabledCaps("", "");
    this.send({ type: "hello" });
    this.capsTimer = env.setTimeout(() => {
      this.capsTimer = undefined;
      this.setCaps(disabledCaps(NO_FORGE_REASON, NO_FORGE_SPEECH_REASON));
    }, CAPS_TIMEOUT_MS);
  }

  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => void this.listeners.delete(fn);
  };
  getCaps = () => this.caps;

  private setCaps(c: PageCaps) {
    this.caps = c;
    this.listeners.forEach((l) => l());
  }

  private send(msg: Record<string, unknown>) {
    this.env.parent?.postMessage({ forge: HOST_TAG, v: HOST_VERSION, ...msg }, this.env.forgeOrigin);
  }

  /** Feed a `message` event of the page window. */
  onMessage(ev: { source: unknown; origin: string; data: unknown }) {
    const m = acceptHostMessage(ev, this.env.parent, this.env.forgeOrigin);
    if (!m) return;
    if (m.type === "caps") {
      if (this.capsTimer !== undefined) {
        this.env.clearTimeout(this.capsTimer);
        this.capsTimer = undefined;
      }
      this.setCaps({ upload: m.upload, speech: m.speech, state: m.state });
      return;
    }
    if (m.type === "speech.state" || m.type === "speech.text" || m.type === "speech.end") return this.onSpeech(m);
    const p = this.pending.get(m.req);
    if (!p) return;
    this.pending.delete(m.req);
    this.env.clearTimeout(p.timer);
    p.resolve(m);
  }

  private request(msg: Record<string, unknown>, gate: { enabled: boolean; reason?: string } = this.caps.upload, fallback = NO_FORGE_REASON, timeoutMs = REQUEST_TIMEOUT_MS): Promise<HostReply> {
    if (!gate.enabled) return Promise.reject(new Error(gate.reason || fallback));
    const req = this.env.newReq();
    return new Promise((resolve, reject) => {
      const timer = this.env.setTimeout(() => {
        this.pending.delete(req);
        reject(new Error("Forge did not answer in time"));
      }, timeoutMs);
      this.pending.set(req, { resolve, reject, timer });
      this.send({ ...msg, req });
    });
  }

  private onSpeech(m: Extract<HostReply, { type: "speech.state" | "speech.text" | "speech.end" }>) {
    const e = this.speech.get(m.req);
    if (!e) return;
    if (m.type === "speech.end") {
      this.speech.delete(m.req);
      if (e.timer !== undefined) this.env.clearTimeout(e.timer);
      e.listener.onEnd(m.reason, m.error);
      return;
    }
    if (e.timer !== undefined) {
      this.env.clearTimeout(e.timer);
      e.timer = undefined;
    }
    if (m.type === "speech.state") e.listener.onState(m.state);
    else e.listener.onText(m.seq, m.final, m.text);
  }

  /**
   * Ask the host to listen; the listener gets states, text and exactly one end. Returns the request id for
   * `speechStop`. Throws when dictation isn't available here. Speech has its own gate (`caps.speech`):
   * uploads being on or off doesn't matter.
   */
  speechStart(opts: { mode: SpeechMode; lang?: string; interim: boolean; maxMs: number }, listener: SpeechListener): string {
    if (!this.caps.speech.enabled) throw new Error(this.caps.speech.reason || NO_FORGE_SPEECH_REASON);
    const req = this.env.newReq();
    const timer = this.env.setTimeout(() => {
      const e = this.speech.get(req);
      if (!e) return;
      this.speech.delete(req);
      this.send({ type: "speech.stop", req });
      e.listener.onEnd("error", "Forge did not answer");
    }, SPEECH_ANSWER_TIMEOUT_MS);
    this.speech.set(req, { listener, timer });
    this.send({ type: "speech.start", req, mode: opts.mode, ...(opts.lang ? { lang: opts.lang } : {}), interim: opts.interim, max_ms: opts.maxMs });
    return req;
  }

  /** End a dictation session (a released button, a second click). */
  speechStop(req: string) {
    if (this.speech.has(req)) this.send({ type: "speech.stop", req });
  }

  /** Upload files through the host; one result per file, in order. */
  async attach(files: { blob: Blob; name: string }[]): Promise<AttachResult[]> {
    const r = await this.request({ type: "attach", files });
    if (r.type !== "attached") throw new Error("unexpected answer from Forge");
    return r.results;
  }

  /**
   * Patch this page's own shared state through the host (same ops as `patch_page_state`, including `test`).
   * Rejects with the host's or the server's error. `flush` marks the best-effort save when the page is leaving.
   */
  async patchState(ops: { op: string; path?: string; value?: unknown }[], flush = false): Promise<void> {
    const r = await this.request({ type: "state.patch", ops, flush }, this.caps.state, NO_FORGE_STATE_REASON, STATE_PATCH_TIMEOUT_MS);
    if (r.type !== "state.patched") throw new Error("unexpected answer from Forge");
    if (!r.ok) throw new Error(r.error || "the state could not be saved");
  }

  /** Remove a file this load uploaded and no agent has received yet. */
  async remove(id: string): Promise<void> {
    const r = await this.request({ type: "remove", id });
    if (r.type !== "removed") throw new Error("unexpected answer from Forge");
    if (!r.ok) throw new Error(r.error || "the file could not be removed");
  }
}
