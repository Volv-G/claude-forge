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

export type SpeechMode = "hold" | "toggle";
export type EndReason = "user" | "released" | "silence" | "max" | "blur" | "navigate" | "denied" | "unsupported" | "busy" | "rate" | "error";
export const END_REASONS: readonly EndReason[] = ["user", "released", "silence", "max", "blur", "navigate", "denied", "unsupported", "busy", "rate", "error"];

/** The `speech` field of the `caps` message. */
export interface SpeechCaps {
  enabled: boolean;
  reason?: string;
  engine: "browser";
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

export const speechStateReply = (req: string, state: "waiting" | "listening") => reply("speech.state", { req, state });
export const speechTextReply = (req: string, seq: number, final: boolean, text: string) => reply("speech.text", { req, seq, final, text: text.slice(0, MAX_TEXT_LEN) });
export const speechEndReply = (req: string, reason: EndReason, error?: string) => reply("speech.end", { req, reason, ...(error ? { error: error.slice(0, 300) } : {}) });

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

/** Whether this user allowed the browser engine (remembered per user and engine). */
export function readConsent(store: KeyValueStore, user: string | undefined): boolean {
  try {
    const v = JSON.parse(store.getItem(consentKey(user)) ?? "null");
    return isRecord(v) && v.browser === true;
  } catch {
    return false;
  }
}

export function writeConsent(store: KeyValueStore, user: string | undefined) {
  store.setItem(consentKey(user), JSON.stringify({ browser: true }));
}

export function forgetConsent(store: KeyValueStore, user: string | undefined) {
  store.removeItem(consentKey(user));
}

// ---- support --------------------------------------------------------------------------

/** Why dictation can't work here (null: it can). */
export function unsupportedReason(env: { hasRecognition: boolean; secure: boolean; userAgent: string }): string | null {
  if (!env.secure) return "Dictation needs Forge over HTTPS or localhost.";
  if (!env.hasRecognition) return /firefox/i.test(env.userAgent) ? "Dictation isn't available in Firefox." : "Dictation isn't available in this browser.";
  return null;
}

// ---- the session ----------------------------------------------------------------------

/** What a started recogniser reports. */
export interface RecogniserCallbacks {
  onResult(text: string, final: boolean): void;
  /** The recogniser ended; `error` is a browser error code (`not-allowed`, `network`, …) when it failed. */
  onEnd(error?: string): void;
}

export interface RecogniserHandle {
  /** Stop listening but deliver pending results, then end. */
  stop(): void;
  /** Stop at once, dropping pending results. */
  abort(): void;
}

export interface SessionEnv {
  /** Starts listening at once; null when the browser has no speech recognition. */
  recogniser: ((opts: { lang: string; interim: boolean } & RecogniserCallbacks) => RecogniserHandle) | null;
  unsupported: string | null;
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

export type SpeechPhase = "idle" | "waiting" | "listening";

/** What the speech bar shows. */
export interface SpeechView {
  phase: SpeechPhase;
  armed: boolean;
  /** Waiting for the user to enable dictation and the consent is still missing. */
  needsConsent: boolean;
}

interface Current {
  req: string;
  mode: SpeechMode;
  lang: string;
  interim: boolean;
  maxMs: number;
  status: "waiting" | "listening";
  seq: number;
  handle?: RecogniserHandle;
  ending?: EndReason;
  restarted: boolean;
  released: boolean;
  startedAt: number;
  timers: { max?: unknown; silence?: unknown; finish?: unknown };
  error?: string;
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

  private env: SessionEnv;

  constructor(env: SessionEnv) {
    this.env = env;
  }

  caps(): SpeechCaps {
    const reason = this.env.unsupported;
    return { enabled: !reason, ...(reason ? { reason } : {}), engine: "browser", armed: this.armed };
  }

  view(): SpeechView {
    return { phase: this.cur?.status ?? "idle", armed: this.armed, needsConsent: this.cur?.status === "waiting" && !this.env.hasConsent() };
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
    this.finish(c.mode === "hold" ? "released" : "user");
  }

  /** The user's Stop in Forge chrome (or Esc). */
  stopByUser() {
    if (this.cur) this.finish("user");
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

  /** The tab was hidden. */
  hidden() {
    if (this.cur) this.finalize("blur");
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
      onEnd: (error) => {
        const cur = this.cur;
        if (!cur || cur.req !== req) return;
        if (cur.ending) return this.finalize(cur.ending);
        if (error === "not-allowed" || error === "service-not-allowed") return this.finalize("denied");
        if (error && error !== "no-speech" && error !== "aborted") {
          cur.error = `Speech recognition failed (${error}).`;
          return this.finalize("error");
        }
        // The engine ended on its own while the user still holds: restart once.
        if (cur.mode === "hold" && !cur.released && !cur.restarted && !error && this.env.now() - cur.startedAt < cur.maxMs) {
          cur.restarted = true;
          return this.listen();
        }
        this.finalize("silence");
      },
    });
  }

  private armSilence() {
    const c = this.cur;
    if (!c) return;
    if (c.timers.silence !== undefined) this.env.clearTimeout(c.timers.silence);
    c.timers.silence = this.env.setTimeout(() => this.finish("silence"), SILENCE_MS);
  }

  /** End the session; the graceful reasons wait briefly for the recogniser's last result. */
  private finish(reason: EndReason) {
    const c = this.cur;
    if (!c || c.ending) return;
    if (IMMEDIATE.has(reason) || !c.handle) return this.finalize(reason);
    c.ending = reason;
    if (c.timers.max !== undefined) this.env.clearTimeout(c.timers.max);
    if (c.timers.silence !== undefined) this.env.clearTimeout(c.timers.silence);
    c.timers.finish = this.env.setTimeout(() => this.finalize(reason), FINISH_MS);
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
    if (c.status === "listening") {
      this.listened += Math.max(0, this.env.now() - c.startedAt);
      try {
        c.handle?.abort();
      } catch {
        /* already ended */
      }
    }
    this.env.send(speechEndReply(c.req, reason, c.error));
    this.env.changed();
  }
}
