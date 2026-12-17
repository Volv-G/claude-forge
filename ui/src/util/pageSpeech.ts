/**
 * Dictation for interactive pages (docs/design/page-speech.md). The Forge UI runs the browser's
 * speech recognition and sends the page text only, never audio. This file is pure (the recogniser,
 * clock, focus probe and frame are injected) so node:test can check it: message parsing, replies,
 * the session state machine with its limits, consent storage and `appendDictation`.
 */
import { HOST_TAG, HOST_VERSION, MAX_REQ_LEN, type MessageLike } from "./pageHost.ts";

export const MAX_TEXT_LEN = 2000;
export const MIN_MS = 1_000;
export const MAX_MS = 120_000;
/** No result for this long ends a session. */
export const SILENCE_MS = 8_000;
export const MAX_STARTS_PER_MINUTE = 20;
export const MAX_LISTEN_MS_PER_LOAD = 15 * 60_000;
/** Enabling dictation on a page load lasts this long. */
export const ARM_MS = 30 * 60_000;
/** How long a stopping session waits for the recogniser's last result. */
export const FINISH_MS = 1_500;
/** The local engine's last result comes after the server is done: above the server's 90 s request limit. */
export const LOCAL_FINISH_MS = 95_000;

/** Which engine hears the user: the browser's own recognition, or Forge's local one (docs/design/page-speech-local.md). */
export type EngineKind = "browser" | "local";

export type SpeechMode = "hold" | "toggle";
export type EndReason = "user" | "released" | "silence" | "max" | "blur" | "navigate" | "denied" | "unsupported" | "busy" | "rate" | "error";
export const END_REASONS: readonly EndReason[] = ["user", "released", "silence", "max", "blur", "navigate", "denied", "unsupported", "busy", "rate", "error"];

/** The `speech` field of the `caps` message. */
export interface SpeechCaps {
  enabled: boolean;
  reason?: string;
  engine: EngineKind;
  armed: boolean;
}

export type SpeechRequest =
  | { type: "speech.start"; req: string; mode: SpeechMode; lang?: string; interim: boolean; max_ms: number }
  | { type: "speech.stop"; req: string };

const LANG = /^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8}){0,3}$/;

/** A BCP 47 style language tag such as `en`, `en-US`, `zh-Hant-TW`. */
export const validLang = (lang: unknown): lang is string => typeof lang === "string" && lang.length <= 35 && LANG.test(lang);

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/**
 * The speech request a message from a page frame makes, or null when it must be ignored: not from
 * the frame, not from the opaque origin `"null"`, another protocol or version, or a shape that isn't exact.
 * `max_ms` is clamped to 1 s – 120 s.
 */
export function parseSpeechMessage(ev: MessageLike, frame: unknown): SpeechRequest | null {
  if (!frame || ev.source !== frame || ev.origin !== "null") return null;
  const d = ev.data;
  if (!isRecord(d) || d.forge !== HOST_TAG || d.v !== HOST_VERSION) return null;
  if (d.type !== "speech.start" && d.type !== "speech.stop") return null;
  if (typeof d.req !== "string" || d.req.length === 0 || d.req.length > MAX_REQ_LEN) return null;
  if (d.type === "speech.stop") return { type: "speech.stop", req: d.req };
  if (d.mode !== "hold" && d.mode !== "toggle") return null;
  if (d.lang !== undefined && !validLang(d.lang)) return null;
  if (typeof d.interim !== "boolean") return null;
  if (typeof d.max_ms !== "number" || !Number.isFinite(d.max_ms)) return null;
  const max_ms = Math.min(MAX_MS, Math.max(MIN_MS, Math.round(d.max_ms)));
  return { type: "speech.start", req: d.req, mode: d.mode, ...(d.lang !== undefined ? { lang: d.lang } : {}), interim: d.interim, max_ms };
}

// ---- replies --------------------------------------------------------------------------

const reply = <T extends object>(type: string, fields: T) => ({ forge: HOST_TAG, v: HOST_VERSION, type, ...fields });

export const speechStateReply = (req: string, state: "waiting" | "listening" | "transcribing") => reply("speech.state", { req, state });
export const speechTextReply = (req: string, seq: number, final: boolean, text: string) => reply("speech.text", { req, seq, final, text: text.slice(0, MAX_TEXT_LEN) });
export const speechEndReply = (req: string, reason: EndReason, error?: string, detail?: string) =>
  reply("speech.end", { req, reason, ...(error ? { error: error.slice(0, 300) } : {}), ...(detail ? { detail: detail.slice(0, 200) } : {}) });

/** What the local recorder measured of a clip (no audio): loudest sample, RMS, length, and whether it was sent. */
export interface ClipDiagnostics {
  peak: number;
  rms: number;
  ms: number;
  sent: boolean;
}

/** The diagnostics as one short line for the `speech.end` message and the console. */
export const formatDiagnostics = (d: ClipDiagnostics) => `peak ${d.peak.toFixed(3)}, rms ${d.rms.toFixed(4)}, clip ${(d.ms / 1000).toFixed(1)} s, ${d.sent ? "sent" : "not sent (no sound)"}`;

// ---- text -----------------------------------------------------------------------------

/**
 * `text` appended to `value`: a space is added when needed, nothing the user typed is changed.
 * Empty text leaves the value as it is.
 */
export function appendDictation(value: string, text: string): string {
  const t = text.trim();
  if (!t) return value;
  if (value === "" || /\s$/.test(value)) return value + t;
  return `${value} ${t}`;
}

// ---- consent --------------------------------------------------------------------------

export interface KeyValueStore {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

export const consentKey = (user: string | undefined) => `forge.speech.consent.${user || "local"}`;

/** The consents stored for a user: `{browser?: true, local?: true}` (the phase 1 format `{browser: true}` reads as is). */
function consents(store: KeyValueStore, user: string | undefined): { browser?: true; local?: true } {
  try {
    const v = JSON.parse(store.getItem(consentKey(user)) ?? "null");
    if (!isRecord(v)) return {};
    return { ...(v.browser === true ? { browser: true as const } : {}), ...(v.local === true ? { local: true as const } : {}) };
  } catch {
    return {};
  }
}

/** Whether this user allowed an engine (remembered per user and engine). */
export function readConsent(store: KeyValueStore, user: string | undefined, engine: EngineKind = "browser"): boolean {
  return consents(store, user)[engine] === true;
}

export function writeConsent(store: KeyValueStore, user: string | undefined, engine: EngineKind = "browser") {
  store.setItem(consentKey(user), JSON.stringify({ ...consents(store, user), [engine]: true }));
}

/** Forget the consent of every engine. */
export function forgetConsent(store: KeyValueStore, user: string | undefined) {
  store.removeItem(consentKey(user));
}

// ---- engine choice --------------------------------------------------------------------

export const engineKey = (user: string | undefined) => `forge.speech.engine.${user || "local"}`;

/** The engine the user picked, if any. */
export function readEngineChoice(store: KeyValueStore, user: string | undefined): EngineKind | null {
  try {
    const v = store.getItem(engineKey(user));
    return v === "local" || v === "browser" ? v : null;
  } catch {
    return null;
  }
}

export function writeEngineChoice(store: KeyValueStore, user: string | undefined, engine: EngineKind | null) {
  if (engine) store.setItem(engineKey(user), engine);
  else store.removeItem(engineKey(user));
}

// ---- support --------------------------------------------------------------------------

/** What `GET /api/speech` and the browser say about the local engine. */
export interface LocalAvailability {
  /** The server says it is set up and enabled. */
  ready: boolean;
  /** `disabled`, `no_binary`, `binary_fails`, `no_model`, `bad_model` when not ready. */
  problem?: string | null;
  /** The browser can record: getUserMedia and AudioWorklet exist. */
  canRecord: boolean;
}

export interface SupportEnv {
  hasRecognition: boolean;
  secure: boolean;
  userAgent: string;
  /** Absent until the status is known (or when it could not be read). */
  local?: LocalAvailability;
}

export interface EnginePick {
  /** The engine to use, null when none works here. */
  engine: EngineKind | null;
  /** Why not (null when an engine was picked). */
  reason: string | null;
  /** The engines that work here, for the choice in the page drawer. */
  available: EngineKind[];
}

const SETUP_HINT = "An admin can set it up under Dictation settings.";

/**
 * The engine to use: the user's choice when it works, else the local engine when it is ready (the private
 * one), else the browser's recognition. With none, a plain reason.
 */
export function pickEngine(env: SupportEnv, choice: EngineKind | null): EnginePick {
  if (!env.secure) return { engine: null, reason: "Dictation needs Forge over HTTPS or localhost.", available: [] };
  const available: EngineKind[] = [];
  if (env.local?.ready && env.local.canRecord) available.push("local");
  if (env.hasRecognition) available.push("browser");
  if (available.length) {
    const engine = choice && available.includes(choice) ? choice : available[0];
    return { engine, reason: null, available };
  }
  const firefox = /firefox/i.test(env.userAgent);
  let reason: string;
  if (env.local?.ready && !env.local.canRecord) reason = "This browser can't record audio for local dictation.";
  else if (env.local?.problem === "no_model" || env.local?.problem === "bad_model") reason = "Local dictation is set up but the model is missing.";
  else if (firefox) reason = `Dictation in Firefox needs the local engine. ${SETUP_HINT}`;
  else reason = env.local ? `Dictation isn't available in this browser. ${SETUP_HINT}` : "Dictation isn't available in this browser.";
  return { engine: null, reason, available };
}

/** Why dictation can't work here (null: it can), with no engine choice made. */
export function unsupportedReason(env: SupportEnv): string | null {
  return pickEngine(env, null).reason;
}

// ---- errors of the local engine --------------------------------------------------------

/** How a failed `POST /api/speech/transcribe` ends the session: a recogniser error code and a short message. */
export function transcribeFailure(status: number, code: string | undefined, message: string | undefined): { error: string; message: string } {
  const detail = (message || "").slice(0, 200);
  if (status === 429) return { error: "rate", message: "Too many transcriptions: wait a moment." };
  if (status === 409 || (status === 503 && code === "busy")) return { error: "busy", message: "Another transcription is running." };
  if (status === 503) return { error: "unsupported", message: detail || "Local dictation isn't set up." };
  if (status === 401 || status === 403) return { error: "forbidden", message: "Transcription isn't allowed for your account." };
  return { error: "transcribe", message: `Transcription failed${detail ? `: ${detail}` : ""}` };
}

// ---- the session ----------------------------------------------------------------------

/** What a started recogniser reports. */
export interface RecogniserCallbacks {
  onResult(text: string, final: boolean): void;
  /** The recogniser ended; `error` is a browser error code (`not-allowed`, `network`, …) when it failed, `message` its text. */
  onEnd(error?: string, message?: string): void;
  /** Local engine: sound was heard (keeps the silence timer from ending the session). */
  onActivity?(): void;
  /** Local engine: the input level 0..1 (about 20 times a second) for the meter in the recording bar. */
  onLevel?(level: number): void;
  /** Local engine: what was measured of the clip, reported when recording stops. */
  onDiagnostics?(d: ClipDiagnostics): void;
  /** Local engine: recording stopped, the microphone is off and the clip is being transcribed. */
  onTranscribing?(): void;
}

export interface RecogniserHandle {
  /** Stop listening but deliver pending results, then end. */
  stop(): void;
  /** Stop at once, dropping pending results. */
  abort(): void;
}

export interface SessionEnv {
  /** Starts listening at once; null when no engine works here. */
  recogniser: ((opts: { lang: string; interim: boolean } & RecogniserCallbacks) => RecogniserHandle) | null;
  unsupported: string | null;
  /** The engine `recogniser` is (default: the browser's). */
  engine?: EngineKind;
  /** The input level changed (only the meter needs to redraw). */
  levelChanged?(): void;
  /** Diagnostics of a finished session (host console). */
  log?(line: string): void;
  /** How long a stopping session waits for the last result (default `FINISH_MS`). */
  finishMs?: number;
  now(): number;
  setTimeout(fn: () => void, ms: number): unknown;
  clearTimeout(t: unknown): void;
  /** `document.hasFocus()` */
  hasFocus(): boolean;
  /** `navigator.userActivation?.isActive`, undefined where unknown. */
  userActive(): boolean | undefined;
  hasConsent(): boolean;
  saveConsent(): void;
  browserLang(): string;
  /** Post a message to the page frame. */
  send(msg: object): void;
  /** The chrome (speech bar) or the caps changed. */
  changed(): void;
}

export type SpeechPhase = "idle" | "waiting" | "listening" | "transcribing";

/** What the speech bar shows. */
export interface SpeechView {
  phase: SpeechPhase;
  armed: boolean;
  /** Waiting for the user to enable dictation and the consent is still missing. */
  needsConsent: boolean;
  /** The input level 0..1 while listening (local engine). */
  level: number;
}

interface Current {
  req: string;
  mode: SpeechMode;
  lang: string;
  interim: boolean;
  maxMs: number;
  status: "waiting" | "listening" | "transcribing";
  seq: number;
  handle?: RecogniserHandle;
  ending?: EndReason;
  restarted: boolean;
  released: boolean;
  startedAt: number;
  timers: { max?: unknown; silence?: unknown; finish?: unknown };
  error?: string;
  diag?: ClipDiagnostics;
}

/** Reasons that stop at once and drop the recogniser's pending results. */
const IMMEDIATE: ReadonlySet<EndReason> = new Set(["blur", "navigate", "denied", "error", "busy", "rate", "unsupported"]);

/** One Forge tab's dictation for one page frame: at most one session, limits, consent and enabling. */
export class SpeechSession {
  private cur: Current | null = null;
  private armed = false;
  private armTimer: unknown;
  private starts: number[] = [];
  private listened = 0;
  private level = 0;

  private env: SessionEnv;

  constructor(env: SessionEnv) {
    this.env = env;
  }

  caps(): SpeechCaps {
    const reason = this.env.unsupported;
    return { enabled: !reason, ...(reason ? { reason } : {}), engine: this.env.engine ?? "browser", armed: this.armed };
  }

  view(): SpeechView {
    return { phase: this.cur?.status ?? "idle", armed: this.armed, needsConsent: this.cur?.status === "waiting" && !this.env.hasConsent(), level: this.cur?.status === "listening" ? this.level : 0 };
  }

  /** A `speech.start` from the page. */
  start(r: Extract<SpeechRequest, { type: "speech.start" }>) {
    const { env } = this;
    if (!env.recogniser || env.unsupported) return this.reject(r.req, "unsupported");
    if (this.cur?.status === "waiting") this.finalize("user"); // a newer press replaces a pending prompt
    if (this.cur) return this.reject(r.req, "busy");
    const now = env.now();
    this.starts = this.starts.filter((t) => now - t < 60_000);
    if (this.starts.length >= MAX_STARTS_PER_MINUTE || this.listened >= MAX_LISTEN_MS_PER_LOAD) {
      this.disarm();
      return this.reject(r.req, "rate");
    }
    this.cur = {
      req: r.req,
      mode: r.mode,
      lang: r.lang ?? env.browserLang(),
      interim: r.interim,
      maxMs: r.max_ms,
      status: "waiting",
      seq: 0,
      restarted: false,
      released: false,
      startedAt: now,
      timers: {},
    };
    if (!this.armed || !env.hasConsent()) {
      env.send(speechStateReply(r.req, "waiting"));
      env.changed();
      return;
    }
    // Armed: needs some recent interaction with the page (weak, see the design).
    if (env.userActive() === false) {
      this.finalize("denied");
      return;
    }
    this.begin();
  }

  /** A `speech.stop` from the page. */
  stop(req: string) {
    const c = this.cur;
    if (!c || c.req !== req) return;
    if (c.status === "waiting") {
      // A held button released while the enable prompt is up: the prompt stays (hold ends with `denied` once answered).
      if (c.mode === "hold") c.released = true;
      else this.finalize("user");
      return;
    }
    if (c.status === "transcribing") return; // the page can't cancel a clip that is being transcribed
    this.finish(c.mode === "hold" ? "released" : "user");
  }

  /** The user's Stop in Forge chrome (or Esc); while transcribing it cancels the request. */
  stopByUser() {
    if (!this.cur) return;
    if (this.cur.status === "transcribing") this.finalize("user");
    else this.finish("user");
  }

  grantConsent() {
    this.env.saveConsent();
    this.env.changed();
  }

  /** The user clicked Enable on the host's prompt (after the consent, if it was missing). */
  enable() {
    if (!this.env.hasConsent()) return;
    this.armed = true;
    if (this.armTimer !== undefined) this.env.clearTimeout(this.armTimer);
    this.armTimer = this.env.setTimeout(() => this.disarm(), ARM_MS);
    const c = this.cur;
    if (c?.status === "waiting") {
      if (c.mode === "toggle") this.begin();
      else this.finalize("denied");
    }
    this.env.changed();
  }

  /** The user said No to the prompt. */
  deny() {
    if (this.cur?.status === "waiting") this.finalize("denied");
  }

  /** The iframe reloaded or the page view went away: end the session, disarm. */
  navigate() {
    if (this.cur) this.finalize("navigate");
    this.disarm();
    this.starts = [];
    this.listened = 0;
  }

  /** Window `blur`: stops when the window really lost focus, not when focus went into the page frame. */
  blur() {
    this.env.setTimeout(() => {
      if (this.cur?.status === "listening" && !this.env.hasFocus()) this.finalize("blur");
    }, 0);
  }

  /** The tab was hidden. Transcribing goes on: the microphone is off and the text should not be lost. */
  hidden() {
    if (this.cur && this.cur.status !== "transcribing") this.finalize("blur");
  }

  /** Forget the user's consent: the session and the enabling end too. */
  consentForgotten() {
    if (this.cur) this.finalize("denied");
    this.disarm();
  }

  // ---- internals ----

  private disarm() {
    if (this.armTimer !== undefined) this.env.clearTimeout(this.armTimer);
    this.armTimer = undefined;
    if (this.armed) {
      this.armed = false;
      this.env.changed();
    }
  }

  private reject(req: string, reason: EndReason) {
    this.env.send(speechEndReply(req, reason));
  }

  private begin() {
    const c = this.cur!;
    const { env } = this;
    c.status = "listening";
    this.level = 0;
    c.startedAt = env.now();
    this.starts.push(c.startedAt);
    c.timers.max = env.setTimeout(() => this.finish("max"), c.maxMs);
    this.armSilence();
    env.send(speechStateReply(c.req, "listening"));
    this.listen();
    env.changed();
  }

  private listen() {
    const c = this.cur!;
    const req = c.req;
    c.handle = this.env.recogniser!({
      lang: c.lang,
      interim: c.interim,
      onResult: (text, final) => {
        if (this.cur?.req !== req || !text.trim()) return;
        this.armSilence();
        this.env.send(speechTextReply(req, ++this.cur!.seq, final, text));
      },
      onLevel: (level) => {
        if (this.cur?.req !== req || this.cur.status !== "listening") return;
        this.level = Math.max(0, Math.min(1, level));
        this.env.levelChanged?.();
      },
      onDiagnostics: (d) => {
        if (this.cur?.req === req) this.cur.diag = d;
      },
      onActivity: () => {
        if (this.cur?.req === req && this.cur.status === "listening") this.armSilence();
      },
      onTranscribing: () => {
        if (this.cur?.req === req) this.transcribing(this.cur);
      },
      onEnd: (error, message) => {
        const cur = this.cur;
        if (!cur || cur.req !== req) return;
        const local = this.env.engine === "local";
        // The browser engine's errors after a stop are noise; the local engine's are real (the request failed).
        if (cur.ending && !(local && error && error !== "aborted")) return this.finalize(cur.ending);
        if (error === "rate" || error === "busy" || error === "unsupported") {
          if (message) cur.error = message;
          return this.finalize(error);
        }
        if (error === "not-allowed" || error === "service-not-allowed") return this.finalize("denied");
        if (error && error !== "no-speech" && error !== "aborted") {
          cur.error = message || `Speech recognition failed (${error}).`;
          return this.finalize("error");
        }
        // The engine ended on its own while the user still holds: restart once.
        if (!local && cur.mode === "hold" && !cur.released && !cur.restarted && !error && this.env.now() - cur.startedAt < cur.maxMs) {
          cur.restarted = true;
          return this.listen();
        }
        this.finalize("silence");
      },
    });
  }

  private armSilence() {
    const c = this.cur;
    if (!c || c.status === "transcribing") return;
    if (c.timers.silence !== undefined) this.env.clearTimeout(c.timers.silence);
    c.timers.silence = this.env.setTimeout(() => this.finish("silence"), SILENCE_MS);
  }

  /** Recording stopped: the clip is being transcribed. No more listening time counts, the timers stop. */
  private transcribing(c: Current) {
    if (c.status !== "listening") return;
    const { env } = this;
    this.listened += Math.max(0, env.now() - c.startedAt);
    c.status = "transcribing";
    if (c.timers.max !== undefined) env.clearTimeout(c.timers.max);
    if (c.timers.silence !== undefined) env.clearTimeout(c.timers.silence);
    c.timers.max = c.timers.silence = undefined;
    if (c.timers.finish === undefined) {
      // A safety net when nobody asked for the end: the request has its own limit, this one is a bit above it.
      c.timers.finish = env.setTimeout(() => {
        c.error = "Transcription took too long.";
        this.finalize("error");
      }, env.finishMs ?? FINISH_MS);
    }
    env.send(speechStateReply(c.req, "transcribing"));
    env.changed();
  }

  /** End the session; the graceful reasons wait briefly for the recogniser's last result. */
  private finish(reason: EndReason) {
    const c = this.cur;
    if (!c || c.ending) return;
    if (IMMEDIATE.has(reason) || !c.handle) return this.finalize(reason);
    c.ending = reason;
    if (c.timers.max !== undefined) this.env.clearTimeout(c.timers.max);
    if (c.timers.silence !== undefined) this.env.clearTimeout(c.timers.silence);
    c.timers.finish = this.env.setTimeout(() => this.finalize(reason), this.env.finishMs ?? FINISH_MS);
    try {
      c.handle.stop();
    } catch {
      this.finalize(reason);
    }
  }

  /** Send the one `speech.end` and drop the session. */
  private finalize(reason: EndReason) {
    const c = this.cur;
    if (!c) return;
    this.cur = null;
    for (const t of Object.values(c.timers)) if (t !== undefined) this.env.clearTimeout(t);
    if (c.status !== "waiting") {
      if (c.status === "listening") this.listened += Math.max(0, this.env.now() - c.startedAt);
      try {
        c.handle?.abort();
      } catch {
        /* already ended */
      }
    }
    const detail = c.diag ? formatDiagnostics(c.diag) : undefined;
    if (detail) this.env.log?.(`dictation ended (${reason}): ${detail}`);
    this.env.send(speechEndReply(c.req, reason, c.error, detail));
    this.env.changed();
  }
}
