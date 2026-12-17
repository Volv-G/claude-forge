// The Forge side of a page's dictation (docs/design/page-speech.md, page-speech-local.md): wires the pure
// `SpeechSession` to an engine (the browser's SpeechRecognition, or the local engine's recorder), the window's
// focus and visibility, and the page frame. The page only ever gets recognised text; the microphone is used
// here, in Forge's own origin.
import { useEffect, useReducer, useRef, useState, type MutableRefObject, type RefObject } from "react";
import { api } from "../api/client";
import type { LocalSpeechStatus } from "../api/types";
import { useAuth } from "./auth";
import { canRecordLocally, startLocalRecogniser } from "./localRecogniser";
import {
  FINISH_MS,
  forgetConsent,
  LOCAL_FINISH_MS,
  pickEngine,
  readConsent,
  readEngineChoice,
  SpeechSession,
  writeConsent,
  writeEngineChoice,
  type EngineKind,
  type RecogniserCallbacks,
  type RecogniserHandle,
  type SessionEnv,
  type SpeechRequest,
} from "../util/pageSpeech";

/** The browser's recognition constructor (prefixed in Chrome, Edge and Safari). */
function recognitionCtor(): (new () => any) | null {
  const w = window as any;
  return w.SpeechRecognition ?? w.webkitSpeechRecognition ?? null;
}

/** Start the browser recogniser; continuous, with interim results when asked. */
function startBrowserRecogniser(opts: { lang: string; interim: boolean } & RecogniserCallbacks): RecogniserHandle {
  const Ctor = recognitionCtor()!;
  const r = new Ctor();
  r.lang = opts.lang;
  r.interimResults = opts.interim;
  r.continuous = true;
  let error: string | undefined;
  r.onresult = (e: any) => {
    let interim = "";
    for (let i = e.resultIndex; i < e.results.length; i++) {
      const res = e.results[i];
      const text: string = res[0]?.transcript ?? "";
      if (res.isFinal) opts.onResult(text, true);
      else interim += text;
    }
    if (interim) opts.onResult(interim, false);
  };
  r.onerror = (e: any) => {
    error = typeof e?.error === "string" ? e.error : "unknown";
  };
  r.onend = () => opts.onEnd(error);
  r.start();
  return { stop: () => r.stop(), abort: () => r.abort() };
}

/**
 * The dictation session of the page in `frame`. `announceRef.current()` re-sends the caps (upload and
 * speech both) to the page; it is called whenever availability, consent or arming changes.
 */
export function usePageSpeech(frame: RefObject<HTMLIFrameElement | null>, announceRef: MutableRefObject<() => void>) {
  const { me } = useAuth();
  const user = me?.user?.username;
  const userRef = useRef(user);
  userRef.current = user;
  const [, bump] = useReducer((n: number) => n + 1, 0);
  // What the server says about the local engine (null until known, or when it can't be read).
  const [status, setStatus] = useState<LocalSpeechStatus | null>(null);
  const [choice, setChoice] = useState<EngineKind | null>(() => readEngineChoice(localStorage, user));
  useEffect(() => {
    let live = true;
    api
      .speechStatus()
      .then((r) => live && setStatus(r.local))
      .catch(() => live && setStatus(null));
    return () => {
      live = false;
    };
  }, []);
  useEffect(() => setChoice(readEngineChoice(localStorage, user)), [user]);

  const ctor = recognitionCtor();
  const pick = pickEngine(
    {
      hasRecognition: !!ctor,
      secure: window.isSecureContext,
      userAgent: navigator.userAgent,
      local: status ? { ready: status.ready, problem: status.problem ?? null, canRecord: canRecordLocally() } : undefined,
    },
    choice,
  );

  const ref = useRef<{ session: SpeechSession; env: SessionEnv } | null>(null);
  if (!ref.current) {
    const env: SessionEnv = {
      recogniser: null,
      unsupported: null,
      now: () => Date.now(),
      setTimeout: (fn, ms) => window.setTimeout(fn, ms),
      clearTimeout: (t) => window.clearTimeout(t as number),
      hasFocus: () => document.hasFocus(),
      userActive: () => (navigator as any).userActivation?.isActive,
      hasConsent: () => readConsent(localStorage, userRef.current, env.engine ?? "browser"),
      saveConsent: () => writeConsent(localStorage, userRef.current, env.engine ?? "browser"),
      browserLang: () => navigator.language || "en-US",
      send: (msg) => frame.current?.contentWindow?.postMessage(msg, "*"),
      levelChanged: () => bump(),
      log: (line) => console.info(line),
      changed: () => {
        bump();
        announceRef.current();
      },
    };
    ref.current = { session: new SpeechSession(env), env };
  }
  const { session, env } = ref.current;
  // The engine can change under a running page (the status arrives, the user picks one): the session reads these.
  env.engine = pick.engine ?? "browser";
  env.recogniser = pick.engine === "local" ? startLocalRecogniser : pick.engine === "browser" ? startBrowserRecogniser : null;
  env.unsupported = pick.reason;
  env.finishMs = pick.engine === "local" ? LOCAL_FINISH_MS : FINISH_MS;
  // The page learns about the engine (and why dictation may be off) as soon as it is known.
  useEffect(() => {
    announceRef.current();
  }, [pick.engine, pick.reason, announceRef]);

  useEffect(() => {
    const onBlur = () => session.blur();
    const onVisibility = () => document.visibilityState === "hidden" && session.hidden();
    const onKey = (e: KeyboardEvent) => {
      const phase = session.view().phase;
      if (e.key === "Escape" && (phase === "listening" || phase === "transcribing")) session.stopByUser();
    };
    window.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("keydown", onKey);
      session.navigate();
    };
  }, [session]);

  const view = session.view();
  const listening = view.phase === "listening";
  // The tab shows a recording dot too.
  useEffect(() => {
    if (!listening) return;
    const before = document.title;
    document.title = `● ${before}`;
    return () => {
      document.title = before;
    };
  }, [listening]);

  return {
    view,
    /** The engine in use (null: none works here), the ones that do, and the user's choice. */
    engine: pick.engine,
    available: pick.available,
    choice,
    chooseEngine: (kind: EngineKind) => {
      if (session.view().phase !== "idle") return;
      writeEngineChoice(localStorage, userRef.current, kind);
      setChoice(kind);
    },
    caps: () => session.caps(),
    request: (r: SpeechRequest) => (r.type === "speech.start" ? session.start(r) : session.stop(r.req)),
    /** The iframe (re)loaded: a new document, so the old session and the enabling end. */
    navigate: () => session.navigate(),
    enable: () => session.enable(),
    deny: () => session.deny(),
    stop: () => session.stopByUser(),
    hasConsent: () => readConsent(localStorage, userRef.current, env.engine ?? "browser"),
    grantConsent: () => session.grantConsent(),
    forget: () => {
      forgetConsent(localStorage, userRef.current);
      session.consentForgotten();
      bump();
    },
    supported: pick.engine !== null,
    unsupportedReason: pick.reason ?? undefined,
  };
}

export type PageSpeech = ReturnType<typeof usePageSpeech>;
