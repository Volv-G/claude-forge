// The Forge side of a page's dictation (docs/design/page-speech.md): wires the pure `SpeechSession`
// to the browser's SpeechRecognition, the window's focus and visibility, and the page frame. The
// page only ever gets recognised text; the microphone is used here, in Forge's own origin.
import { useEffect, useReducer, useRef, type MutableRefObject, type RefObject } from "react";
import { useAuth } from "./auth";
import {
  forgetConsent,
  readConsent,
  SpeechSession,
  unsupportedReason,
  writeConsent,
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
  const ref = useRef<SpeechSession | null>(null);
  if (!ref.current) {
    const ctor = recognitionCtor();
    const env: SessionEnv = {
      recogniser: ctor ? startBrowserRecogniser : null,
      unsupported: unsupportedReason({ hasRecognition: !!ctor, secure: window.isSecureContext, userAgent: navigator.userAgent }),
      now: () => Date.now(),
      setTimeout: (fn, ms) => window.setTimeout(fn, ms),
      clearTimeout: (t) => window.clearTimeout(t as number),
      hasFocus: () => document.hasFocus(),
      userActive: () => (navigator as any).userActivation?.isActive,
      hasConsent: () => readConsent(localStorage, userRef.current),
      saveConsent: () => writeConsent(localStorage, userRef.current),
      browserLang: () => navigator.language || "en-US",
      send: (msg) => frame.current?.contentWindow?.postMessage(msg, "*"),
      changed: () => {
        bump();
        announceRef.current();
      },
    };
    ref.current = new SpeechSession(env);
  }
  const session = ref.current;

  useEffect(() => {
    const onBlur = () => session.blur();
    const onVisibility = () => document.visibilityState === "hidden" && session.hidden();
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && session.view().phase === "listening" && session.stopByUser();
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
    caps: () => session.caps(),
    request: (r: SpeechRequest) => (r.type === "speech.start" ? session.start(r) : session.stop(r.req)),
    /** The iframe (re)loaded: a new document, so the old session and the enabling end. */
    navigate: () => session.navigate(),
    enable: () => session.enable(),
    deny: () => session.deny(),
    stop: () => session.stopByUser(),
    hasConsent: () => readConsent(localStorage, userRef.current),
    grantConsent: () => session.grantConsent(),
    forget: () => {
      forgetConsent(localStorage, userRef.current);
      session.consentForgotten();
      bump();
    },
    supported: session.caps().enabled,
    unsupportedReason: session.caps().reason,
  };
}

export type PageSpeech = ReturnType<typeof usePageSpeech>;
