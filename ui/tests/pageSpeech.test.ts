import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parsePageMessage } from "../src/util/pageHost.ts";
import {
  appendDictation,
  ARM_MS,
  consentKey,
  engineKey,
  FINISH_MS,
  forgetConsent,
  LOCAL_FINISH_MS,
  formatDiagnostics,
  pickEngine,
  readEngineChoice,
  transcribeFailure,
  writeEngineChoice,
  MAX_TEXT_LEN,
  parseSpeechMessage,
  readConsent,
  SILENCE_MS,
  SpeechSession,
  unsupportedReason,
  validLang,
  writeConsent,
  type RecogniserCallbacks,
  type SessionEnv,
} from "../src/util/pageSpeech.ts";

const FRAME = { frame: true };
const tag = { forge: "page-host", v: 1 };
const ev = (data: unknown, over: Partial<{ source: unknown; origin: string }> = {}) => ({ source: FRAME, origin: "null", data, ...over });
const START = { ...tag, type: "speech.start", req: "r1", mode: "hold", interim: true, max_ms: 60000 };

test("parseSpeechMessage accepts exact shapes from the frame only", () => {
  assert.deepEqual(parseSpeechMessage(ev(START), FRAME), { type: "speech.start", req: "r1", mode: "hold", interim: true, max_ms: 60000 });
  assert.deepEqual(parseSpeechMessage(ev({ ...START, lang: "en-US" }), FRAME), { type: "speech.start", req: "r1", mode: "hold", lang: "en-US", interim: true, max_ms: 60000 });
  assert.deepEqual(parseSpeechMessage(ev({ ...tag, type: "speech.stop", req: "r1" }), FRAME), { type: "speech.stop", req: "r1" });
  assert.equal(parseSpeechMessage(ev(START, { source: {} }), FRAME), null, "wrong source");
  assert.equal(parseSpeechMessage(ev(START), null), null, "no frame");
  assert.equal(parseSpeechMessage(ev(START, { origin: "https://evil.example" }), FRAME), null, "wrong origin");
  assert.equal(parseSpeechMessage(ev({ ...START, forge: "x" }), FRAME), null, "wrong tag");
  assert.equal(parseSpeechMessage(ev({ ...START, v: 2 }), FRAME), null, "wrong version");
  assert.equal(parseSpeechMessage(ev({ ...START, req: "" }), FRAME), null);
  assert.equal(parseSpeechMessage(ev({ ...START, req: "x".repeat(65) }), FRAME), null);
  assert.equal(parseSpeechMessage(ev({ ...START, mode: "always" }), FRAME), null, "bad mode");
  assert.equal(parseSpeechMessage(ev({ ...START, lang: "en_US" }), FRAME), null, "bad lang");
  assert.equal(parseSpeechMessage(ev({ ...START, lang: 5 }), FRAME), null);
  assert.equal(parseSpeechMessage(ev({ ...START, interim: "yes" }), FRAME), null);
  assert.equal(parseSpeechMessage(ev({ ...START, max_ms: "10" }), FRAME), null);
  assert.equal(parseSpeechMessage(ev({ ...tag, type: "speech.other", req: "r1" }), FRAME), null, "unknown type ignored");
  assert.equal(parseSpeechMessage(ev({ ...tag, type: "attach", req: "r1" }), FRAME), null);
  assert.equal((parseSpeechMessage(ev({ ...START, max_ms: 5 }), FRAME) as any).max_ms, 1000, "clamped up");
  assert.equal((parseSpeechMessage(ev({ ...START, max_ms: 9e9 }), FRAME) as any).max_ms, 120000, "clamped down");
  // The upload parser leaves speech messages alone.
  assert.equal(parsePageMessage(ev(START), FRAME, null), null);
});

test("validLang", () => {
  for (const ok of ["en", "en-US", "zh-Hant-TW", "fil", "de-CH-1996"]) assert.equal(validLang(ok), true, ok);
  for (const bad of ["", "e", "english", "en_US", "en-", "en US", "en-US;x", 5, null]) assert.equal(validLang(bad), false, String(bad));
});

test("appendDictation never rewrites what the user typed", () => {
  assert.equal(appendDictation("", "hello"), "hello");
  assert.equal(appendDictation("hello", "world"), "hello world");
  assert.equal(appendDictation("hello ", "world"), "hello world");
  assert.equal(appendDictation("line\n", "next"), "line\nnext");
  assert.equal(appendDictation("keep", "  "), "keep");
  assert.equal(appendDictation("keep", " more "), "keep more");
  assert.equal(appendDictation("a  b ", "c"), "a  b c");
});

test("consent is stored per user and can be forgotten", () => {
  const m = new Map<string, string>();
  const store = { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) };
  assert.equal(readConsent(store, "ann"), false);
  writeConsent(store, "ann");
  assert.equal(readConsent(store, "ann"), true);
  assert.equal(readConsent(store, "bob"), false, "per user");
  assert.equal(consentKey(undefined), "forge.speech.consent.local");
  writeConsent(store, undefined);
  assert.equal(readConsent(store, undefined), true);
  forgetConsent(store, "ann");
  assert.equal(readConsent(store, "ann"), false);
  m.set(consentKey("bob"), "{not json");
  assert.equal(readConsent(store, "bob"), false, "corrupt data is no consent");
});

test("unsupportedReason", () => {
  assert.equal(unsupportedReason({ hasRecognition: true, secure: true, userAgent: "Chrome" }), null);
  assert.match(unsupportedReason({ hasRecognition: false, secure: true, userAgent: "Mozilla Firefox/120" })!, /Firefox/);
  assert.match(unsupportedReason({ hasRecognition: false, secure: true, userAgent: "x" })!, /this browser/);
  assert.match(unsupportedReason({ hasRecognition: true, secure: false, userAgent: "Chrome" })!, /HTTPS or localhost/);
});

// ---- the session ----------------------------------------------------------------------

function setup(opts: { consent?: boolean; active?: boolean | undefined; unsupported?: string | null; noRecogniser?: boolean; local?: boolean } = {}) {
  let now = 1_000_000;
  const timers: { fn: () => void; at: number; live: boolean }[] = [];
  const sent: any[] = [];
  const recs: { cb: RecogniserCallbacks; stopped: number; aborted: number; lang: string }[] = [];
  const localOpts = opts.local ? { engine: "local" as const, finishMs: LOCAL_FINISH_MS } : {};
  const logs: string[] = [];
  let levels = 0;
  const st = { consent: opts.consent ?? true, focus: true, active: "active" in opts ? opts.active : true, changed: 0 };
  const env: SessionEnv = {
    ...localOpts,
    recogniser: opts.noRecogniser
      ? null
      : (o) => {
          const r = { cb: o, stopped: 0, aborted: 0, lang: o.lang };
          recs.push(r);
          return { stop: () => void r.stopped++, abort: () => void r.aborted++ };
        },
    unsupported: opts.unsupported ?? null,
    now: () => now,
    setTimeout: (fn, ms) => timers.push({ fn, at: now + ms, live: true }) - 1,
    clearTimeout: (t) => void (timers[t as number].live = false),
    hasFocus: () => st.focus,
    userActive: () => st.active,
    hasConsent: () => st.consent,
    saveConsent: () => void (st.consent = true),
    browserLang: () => "de-DE",
    send: (m) => void sent.push(m),
    levelChanged: () => void levels++,
    log: (l) => void logs.push(l),
    changed: () => void st.changed++,
  };
  const s = new SpeechSession(env);
  const advance = (ms: number) => {
    const to = now + ms;
    for (;;) {
      const next = timers.filter((t) => t.live && t.at <= to).sort((a, b) => a.at - b.at)[0];
      if (!next) break;
      now = Math.max(now, next.at);
      next.live = false;
      next.fn();
    }
    now = to;
  };
  const start = (over: Record<string, unknown> = {}) => s.start({ type: "speech.start", req: "r1", mode: "toggle", interim: true, max_ms: 60_000, ...over } as any);
  const types = () => sent.map((m) => m.type + (m.state ? `:${m.state}` : "") + (m.reason ? `:${m.reason}` : ""));
  return { s, st, sent, recs, advance, start, types, logs, levels: () => levels };
}

test("no start without consent: the page waits, the prompt shows, Allow then enable starts a toggle session", () => {
  const t = setup({ consent: false });
  t.start();
  assert.deepEqual(t.types(), ["speech.state:waiting"]);
  assert.deepEqual(t.s.view(), { phase: "waiting", armed: false, needsConsent: true, level: 0 });
  assert.equal(t.recs.length, 0, "the microphone is not touched");
  t.s.enable(); // no consent: ignored
  assert.equal(t.recs.length, 0);
  t.s.grantConsent();
  t.s.enable();
  assert.deepEqual(t.types(), ["speech.state:waiting", "speech.state:listening"]);
  assert.equal(t.recs.length, 1);
  assert.equal(t.recs[0].lang, "de-DE", "the browser language when the page gave none");
  assert.equal(t.s.caps().armed, true);
});

test("the first start of a load waits for enabling; No ends it with denied", () => {
  const t = setup();
  t.start();
  assert.deepEqual(t.s.view().phase, "waiting");
  assert.equal(t.recs.length, 0);
  t.s.deny();
  assert.deepEqual(t.types(), ["speech.state:waiting", "speech.end:denied"]);
  assert.equal(t.s.view().phase, "idle");
  assert.equal(t.s.caps().armed, false);
});

test("enabling in hold mode ends the pending session with denied and arms the load", () => {
  const t = setup();
  t.start({ mode: "hold" });
  t.s.stop("r1"); // the button was released while the prompt is up: the prompt stays
  assert.equal(t.s.view().phase, "waiting");
  t.s.enable();
  assert.deepEqual(t.types(), ["speech.state:waiting", "speech.end:denied"]);
  assert.equal(t.s.caps().armed, true);
  assert.equal(t.recs.length, 0);
  // The next press listens.
  t.start({ mode: "hold", req: "r2" });
  assert.deepEqual(t.types().slice(2), ["speech.state:listening"]);
});

test("a newer press replaces a pending prompt", () => {
  const t = setup();
  t.start({ mode: "hold" });
  t.start({ mode: "hold", req: "r2" });
  assert.deepEqual(t.types(), ["speech.state:waiting", "speech.end:user", "speech.state:waiting"]);
});

test("an armed load needs recent user activation for each start", () => {
  const t = setup({ active: false });
  t.s.enable();
  t.start();
  assert.deepEqual(t.types(), ["speech.end:denied"]);
  assert.equal(t.recs.length, 0);
  const u = setup({ active: undefined }); // userActivation unknown (older Safari): rely on enabling
  u.s.enable();
  u.start();
  assert.deepEqual(u.types(), ["speech.state:listening"]);
});

test("one session at a time: busy", () => {
  const t = setup();
  t.s.enable();
  t.start();
  t.start({ req: "r2" });
  assert.deepEqual(t.types(), ["speech.state:listening", "speech.end:busy"]);
  assert.equal(t.s.view().phase, "listening", "the first is unaffected");
});

test("texts carry an increasing seq, are cut at 2000 chars; stop waits for the last result and sends one end", () => {
  const t = setup();
  t.s.enable();
  t.start({ mode: "hold" });
  t.recs[0].cb.onResult("hel", false);
  t.recs[0].cb.onResult("hello", true);
  t.recs[0].cb.onResult("x".repeat(3000), true);
  t.recs[0].cb.onResult("   ", true); // nothing to say
  const texts = t.sent.filter((m) => m.type === "speech.text");
  assert.deepEqual(texts.map((m) => [m.seq, m.final]), [[1, false], [2, true], [3, true]]);
  assert.equal(texts[2].text.length, MAX_TEXT_LEN);
  t.s.stop("r1");
  assert.equal(t.recs[0].stopped, 1, "graceful stop");
  assert.equal(t.sent.filter((m) => m.type === "speech.end").length, 0, "still waiting for the last result");
  t.recs[0].cb.onResult("tail", true); // arrives after the release
  t.recs[0].cb.onEnd();
  const ends = t.sent.filter((m) => m.type === "speech.end");
  assert.deepEqual(ends.map((m) => m.reason), ["released"]);
  assert.equal(t.sent.at(-2).text, "tail");
  t.recs[0].cb.onEnd(); // a second end changes nothing
  t.advance(FINISH_MS * 2);
  assert.equal(t.sent.filter((m) => m.type === "speech.end").length, 1, "exactly one end");
});

test("a recogniser that never ends is cut off after the finish timeout", () => {
  const t = setup();
  t.s.enable();
  t.start();
  t.s.stop("r1");
  t.advance(FINISH_MS);
  assert.deepEqual(t.types().slice(-1), ["speech.end:user"]);
  assert.equal(t.recs[0].aborted, 1);
});

test("max length ends the session", () => {
  const t = setup();
  t.s.enable();
  t.start({ max_ms: 5000 });
  t.recs[0].cb.onResult("a", true);
  t.advance(4900);
  assert.equal(t.s.view().phase, "listening");
  t.advance(200);
  t.recs[0].cb.onEnd();
  assert.deepEqual(t.types().slice(-1), ["speech.end:max"]);
});

test("8 s without a result ends the session with silence", () => {
  const t = setup();
  t.s.enable();
  t.start();
  t.advance(SILENCE_MS - 100);
  t.recs[0].cb.onResult("still here", false);
  t.advance(SILENCE_MS - 100);
  assert.equal(t.s.view().phase, "listening", "a result resets the silence timer");
  t.advance(200);
  t.recs[0].cb.onEnd();
  assert.deepEqual(t.types().slice(-1), ["speech.end:silence"]);
});

test("in hold mode an engine that ends on its own is restarted once while held", () => {
  const t = setup();
  t.s.enable();
  t.start({ mode: "hold" });
  t.recs[0].cb.onEnd();
  assert.equal(t.recs.length, 2, "restarted");
  assert.equal(t.s.view().phase, "listening");
  t.recs[1].cb.onEnd();
  assert.deepEqual(t.types().slice(-1), ["speech.end:silence"]);
  assert.equal(t.recs.length, 2, "only once per session");
  // Toggle mode is not restarted.
  const u = setup();
  u.s.enable();
  u.start();
  u.recs[0].cb.onEnd();
  assert.deepEqual(u.types().slice(-1), ["speech.end:silence"]);
});

test("recogniser errors map to denied and error", () => {
  const a = setup();
  a.s.enable();
  a.start();
  a.recs[0].cb.onEnd("not-allowed");
  assert.deepEqual(a.types().slice(-1), ["speech.end:denied"]);
  const b = setup();
  b.s.enable();
  b.start();
  b.recs[0].cb.onEnd("network");
  assert.deepEqual(b.types().slice(-1), ["speech.end:error"]);
  assert.match(b.sent.at(-1).error, /network/);
  const c = setup();
  c.s.enable();
  c.start();
  c.recs[0].cb.onEnd("no-speech");
  assert.deepEqual(c.types().slice(-1), ["speech.end:silence"]);
});

test("focus moving into the page frame does not stop; leaving the window does; a hidden tab stops at once", () => {
  const t = setup();
  t.s.enable();
  t.start();
  t.s.blur(); // focus went into our own iframe: hasFocus() stays true
  t.advance(0);
  assert.equal(t.s.view().phase, "listening");
  t.st.focus = false; // the window really lost focus
  t.s.blur();
  t.advance(0);
  assert.deepEqual(t.types().slice(-1), ["speech.end:blur"]);
  assert.equal(t.recs[0].aborted, 1);
  const u = setup();
  u.s.enable();
  u.start();
  u.s.hidden();
  assert.deepEqual(u.types().slice(-1), ["speech.end:blur"]);
});

test("navigate (reload or unmount) ends the session and disarms; the enable prompt is not kept", () => {
  const t = setup();
  t.s.enable();
  t.start();
  t.s.navigate();
  assert.deepEqual(t.types().slice(-1), ["speech.end:navigate"]);
  assert.equal(t.s.caps().armed, false);
  t.start({ req: "r2" });
  assert.deepEqual(t.types().slice(-1), ["speech.state:waiting"], "has to be enabled again");
  t.s.navigate();
  assert.deepEqual(t.types().slice(-1), ["speech.end:navigate"]);
});

test("enabling lasts 30 minutes", () => {
  const t = setup();
  t.s.enable();
  t.advance(ARM_MS - 1000);
  assert.equal(t.s.caps().armed, true);
  t.advance(2000);
  assert.equal(t.s.caps().armed, false);
});

test("rate limits: 20 starts a minute, then rate and disarmed", () => {
  const t = setup();
  t.s.enable();
  for (let i = 0; i < 20; i++) {
    t.start({ req: `s${i}` });
    t.s.stopByUser();
    t.recs.at(-1)!.cb.onEnd();
  }
  t.start({ req: "over" });
  assert.deepEqual(t.types().slice(-1), ["speech.end:rate"]);
  assert.equal(t.s.caps().armed, false, "re-enabling is required");
  // After a minute and enabling again it works.
  t.advance(61_000);
  t.s.enable();
  t.start({ req: "again" });
  assert.deepEqual(t.types().slice(-1), ["speech.state:listening"]);
});

test("15 minutes of listening per load, then rate", () => {
  const t = setup();
  t.s.enable();
  // Nine sessions of 110 s (results keep the silence timer quiet), then the budget of 900 s is used up.
  for (let i = 0; i < 9; i++) {
    t.start({ req: `s${i}`, max_ms: 120_000 });
    assert.equal(t.s.view().phase, "listening", `session ${i}`);
    for (let k = 0; k < 22; k++) {
      t.recs.at(-1)!.cb.onResult("x", false);
      t.advance(5_000);
    }
    t.s.stopByUser();
    t.recs.at(-1)!.cb.onEnd();
  }
  t.start({ req: "last" });
  assert.deepEqual(t.types().slice(-1), ["speech.end:rate"]);
  assert.equal(t.s.caps().armed, false);
});

test("an unsupported browser answers unsupported and reports disabled caps", () => {
  const t = setup({ noRecogniser: true, unsupported: "Dictation isn't available in Firefox." });
  assert.deepEqual(t.s.caps(), { enabled: false, reason: "Dictation isn't available in Firefox.", engine: "browser", armed: false });
  t.start();
  assert.deepEqual(t.types(), ["speech.end:unsupported"]);
});

test("forgetting the consent ends the session and the enabling", () => {
  const t = setup();
  t.s.enable();
  t.start();
  t.s.consentForgotten();
  assert.deepEqual(t.types().slice(-1), ["speech.end:denied"]);
  assert.equal(t.s.caps().armed, false);
});

// ---- source guards --------------------------------------------------------------------

const src = (p: string) => readFileSync(new URL(p, import.meta.url), "utf8");

test("the page frame never gets same-origin or the microphone, and only Forge touches the recogniser", () => {
  const view = src("../src/components/PageView.tsx");
  const iframe = view.slice(view.indexOf("<iframe"), view.indexOf("/>", view.indexOf("<iframe")));
  assert.match(iframe, /sandbox="allow-scripts allow-forms allow-popups"/);
  assert.doesNotMatch(iframe, /allow-same-origin/);
  assert.match(iframe, /allow="microphone 'none'; camera 'none'"/);
  assert.doesNotMatch(src("../src/pages-runtime/runtime.tsx"), /getUserMedia|SpeechRecognition|MediaRecorder/, "page code has no audio API");
  assert.doesNotMatch(src("../src/pages-runtime/host.ts"), /getUserMedia|SpeechRecognition|MediaRecorder/);
});

// ---- the local engine -----------------------------------------------------------------

const localSession = () => {
  const t = setup({ local: true });
  t.s.enable();
  t.start({ mode: "toggle", interim: false });
  return t;
};

test("local engine: listening, then transcribing, then one final text and one end", () => {
  const t = localSession();
  assert.equal(t.s.caps().engine, "local");
  assert.deepEqual(t.types(), ["speech.state:listening"]);
  t.s.stopByUser();
  assert.equal(t.recs[0].stopped, 1, "the recorder is asked to stop");
  t.recs[0].cb.onTranscribing!();
  assert.deepEqual(t.types(), ["speech.state:listening", "speech.state:transcribing"]);
  assert.equal(t.s.view().phase, "transcribing");
  t.recs[0].cb.onResult("hello there", true);
  t.recs[0].cb.onEnd();
  assert.deepEqual(t.types(), ["speech.state:listening", "speech.state:transcribing", "speech.text", "speech.end:user"]);
  assert.equal(t.sent.filter((m) => m.type === "speech.end").length, 1);
  assert.equal(t.s.view().phase, "idle");
});

test("local engine: the finish timer is the local one (95 s), not the browser's 1.5 s", () => {
  const t = localSession();
  t.s.stopByUser();
  t.recs[0].cb.onTranscribing!();
  t.advance(FINISH_MS + 1000);
  assert.equal(t.s.view().phase, "transcribing", "still waiting for the server");
  t.advance(LOCAL_FINISH_MS);
  assert.deepEqual(t.types().slice(-1), ["speech.end:user"]);
});

test("local engine: blur and a hidden tab while transcribing do not cancel, navigation does and aborts", () => {
  const t = localSession();
  t.s.stopByUser();
  t.recs[0].cb.onTranscribing!();
  t.st.focus = false;
  t.s.blur();
  t.advance(10);
  t.s.hidden();
  assert.equal(t.s.view().phase, "transcribing");
  assert.equal(t.recs[0].aborted, 0);
  t.s.navigate();
  assert.deepEqual(t.types().slice(-1), ["speech.end:navigate"]);
  assert.equal(t.recs[0].aborted, 1, "the request is aborted");
});

test("local engine: blur while still recording stops the session", () => {
  const t = localSession();
  t.st.focus = false;
  t.s.blur();
  t.advance(10);
  assert.deepEqual(t.types().slice(-1), ["speech.end:blur"]);
});

test("local engine: Stop while transcribing cancels, the page's stop does not", () => {
  const t = localSession();
  t.s.stopByUser();
  t.recs[0].cb.onTranscribing!();
  t.s.stop("r1");
  assert.equal(t.s.view().phase, "transcribing", "the page can't cancel");
  t.s.stopByUser();
  assert.deepEqual(t.types().slice(-1), ["speech.end:user"]);
  assert.equal(t.recs[0].aborted, 1);
});

test("local engine: sound keeps the silence timer away, no sound ends the session with silence", () => {
  const t = localSession();
  for (let i = 0; i < 4; i++) {
    t.advance(SILENCE_MS - 1000);
    t.recs[0].cb.onActivity!();
  }
  assert.equal(t.s.view().phase, "listening", "someone is talking");
  t.advance(SILENCE_MS + 10);
  assert.equal(t.recs[0].stopped, 1, "the silence timer asked the recorder to stop");
  t.recs[0].cb.onEnd(); // an all-silent clip: nothing to send
  assert.deepEqual(t.types().slice(-1), ["speech.end:silence"]);
});

test("local engine: the end reasons of a failed request", () => {
  for (const [error, reason] of [
    ["rate", "rate"],
    ["busy", "busy"],
    ["unsupported", "unsupported"],
    ["transcribe", "error"],
    ["not-allowed", "denied"],
  ] as const) {
    const t = localSession();
    t.s.stopByUser();
    t.recs[0].cb.onTranscribing!();
    t.recs[0].cb.onEnd(error, "Transcription failed: the engine timed out");
    const end = t.sent.at(-1);
    assert.equal(end.reason, reason, error);
    if (error === "transcribe") assert.match(end.error, /engine timed out/);
  }
});

test("local engine: a recorder that ends on its own is not restarted", () => {
  const t = setup({ local: true });
  t.s.enable();
  t.start({ mode: "hold" });
  t.recs[0].cb.onEnd();
  assert.equal(t.recs.length, 1, "no second recorder");
  assert.deepEqual(t.types().slice(-1), ["speech.end:silence"]);
});

test("transcribeFailure maps each HTTP error", () => {
  assert.equal(transcribeFailure(429, "rate_limited", "x").error, "rate");
  assert.equal(transcribeFailure(409, "user_busy", "x").error, "busy");
  assert.equal(transcribeFailure(503, "busy", "x").error, "busy");
  assert.equal(transcribeFailure(503, "not_set_up", "local dictation is not set up (the model is missing)").error, "unsupported");
  assert.equal(transcribeFailure(403, undefined, "requires the operator role").error, "forbidden");
  assert.equal(transcribeFailure(401, undefined, "").error, "forbidden");
  const f = transcribeFailure(504, undefined, "the speech engine timed out");
  assert.deepEqual([f.error, f.message], ["transcribe", "Transcription failed: the speech engine timed out"]);
  assert.equal(transcribeFailure(502, undefined, undefined).message, "Transcription failed");
  assert.equal(transcribeFailure(413, undefined, "the clip is longer than 120 s").error, "transcribe");
});

test("consent is per engine and the phase 1 format still reads", () => {
  const m = new Map<string, string>();
  const store = { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) };
  m.set(consentKey("ann"), JSON.stringify({ browser: true }));
  assert.equal(readConsent(store, "ann", "browser"), true, "old format");
  assert.equal(readConsent(store, "ann", "local"), false, "local needs its own consent");
  writeConsent(store, "ann", "local");
  assert.equal(readConsent(store, "ann", "local"), true);
  assert.equal(readConsent(store, "ann", "browser"), true, "writing one keeps the other");
  assert.equal(readConsent(store, "ann"), true, "the default engine is the browser");
  m.set(consentKey("bob"), JSON.stringify({ local: "yes", other: true }));
  assert.equal(readConsent(store, "bob", "local"), false, "only true counts");
  forgetConsent(store, "ann");
  assert.equal(readConsent(store, "ann", "local") || readConsent(store, "ann", "browser"), false, "forgetting clears every engine");
});

test("the engine choice is stored per user", () => {
  const m = new Map<string, string>();
  const store = { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) };
  assert.equal(readEngineChoice(store, "ann"), null);
  writeEngineChoice(store, "ann", "browser");
  assert.equal(readEngineChoice(store, "ann"), "browser");
  assert.equal(readEngineChoice(store, "bob"), null);
  assert.equal(engineKey(undefined), "forge.speech.engine.local");
  m.set(engineKey("bob"), "carrier-pigeon");
  assert.equal(readEngineChoice(store, "bob"), null, "unknown values are no choice");
  writeEngineChoice(store, "ann", null);
  assert.equal(readEngineChoice(store, "ann"), null);
});

test("pickEngine: the default is local when ready, else the browser; the choice wins when it works", () => {
  const base = { secure: true, userAgent: "Chrome" };
  const ready = { ready: true, canRecord: true };
  assert.equal(pickEngine({ ...base, hasRecognition: true, local: ready }, null).engine, "local", "private by default");
  assert.equal(pickEngine({ ...base, hasRecognition: true, local: ready }, "browser").engine, "browser");
  assert.equal(pickEngine({ ...base, hasRecognition: true, local: ready }, "local").engine, "local");
  assert.deepEqual(pickEngine({ ...base, hasRecognition: true, local: ready }, null).available, ["local", "browser"]);
  assert.equal(pickEngine({ ...base, hasRecognition: true }, null).engine, "browser", "status unknown");
  assert.equal(pickEngine({ ...base, hasRecognition: true, local: { ready: false, problem: "disabled", canRecord: true } }, "local").engine, "browser", "a choice that doesn't work is ignored");
  assert.equal(pickEngine({ ...base, hasRecognition: false, local: ready }, "browser").engine, "local");
});

test("pickEngine: Firefox gets the local engine or a plain hint", () => {
  const ff = { secure: true, userAgent: "Mozilla/5.0 Firefox/130.0", hasRecognition: false };
  assert.equal(pickEngine({ ...ff, local: { ready: true, canRecord: true } }, null).engine, "local");
  const off = pickEngine({ ...ff, local: { ready: false, problem: "disabled", canRecord: true } }, null);
  assert.equal(off.engine, null);
  assert.match(off.reason!, /Firefox needs the local engine\. An admin can set it up under Dictation settings/);
  assert.match(pickEngine({ ...ff, local: { ready: false, problem: "no_model", canRecord: true } }, null).reason!, /model is missing/);
  assert.match(pickEngine({ ...ff, local: { ready: true, canRecord: false } }, null).reason!, /can't record audio/);
  assert.match(pickEngine({ ...ff, secure: false }, null).reason!, /HTTPS or localhost/);
  assert.match(pickEngine({ ...ff }, null).reason!, /Firefox/, "before the status is known");
});

test("the local recogniser keeps audio in memory only and stops the microphone", () => {
  const rec = src("../src/state/localRecogniser.ts");
  assert.doesNotMatch(rec, /localStorage|sessionStorage|indexedDB|caches\.|MediaRecorder|createObjectURL\(\s*(wav|clip|blob)/i, "no storing of audio");
  assert.match(rec, /getTracks\(\)\.forEach\(\(\w+\) => \w+\.stop\(\)\)/, "the tracks are stopped");
  assert.match(rec, /AbortController/, "the request can be cancelled");
});

// ---- silence end with sound, level meter, diagnostics, second start -------------------------

test("local engine: a silence end after recording still transcribes (the recorder is asked to stop, the text arrives, then one end)", () => {
  const t = localSession();
  t.advance(SILENCE_MS + 10);
  assert.equal(t.recs[0].stopped, 1, "the silence timer stopped the recorder, which sends the clip when it has sound");
  t.recs[0].cb.onTranscribing!();
  assert.equal(t.s.view().phase, "transcribing");
  t.recs[0].cb.onResult("spoken text", true);
  t.recs[0].cb.onEnd();
  assert.deepEqual(t.types().slice(-2), ["speech.text", "speech.end:silence"]);
  // the same at the time limit
  const m = localSession();
  for (let i = 0; i < 12; i++) {
    m.advance(5_000);
    m.recs[0].cb.onActivity!();
  }
  m.advance(10);
  assert.equal(m.recs[0].stopped, 1);
  m.recs[0].cb.onTranscribing!();
  m.recs[0].cb.onResult("long", true);
  m.recs[0].cb.onEnd();
  assert.deepEqual(m.types().slice(-2), ["speech.text", "speech.end:max"]);
});

test("local engine: the level meter value is in the view while listening only", () => {
  const t = localSession();
  assert.equal(t.s.view().level, 0);
  t.recs[0].cb.onLevel!(0.4);
  assert.equal(t.s.view().level, 0.4);
  t.recs[0].cb.onLevel!(7);
  assert.equal(t.s.view().level, 1, "clamped");
  assert.ok(t.levels() > 0, "the bar is told to redraw");
  t.s.stopByUser();
  t.recs[0].cb.onTranscribing!();
  assert.equal(t.s.view().level, 0);
});

test("local engine: the measured level and clip length are in the end message and the log", () => {
  const t = localSession();
  t.s.stopByUser();
  t.recs[0].cb.onDiagnostics!({ peak: 0.0123, rms: 0.00456, ms: 3210, sent: false });
  t.recs[0].cb.onEnd();
  const end = t.sent.at(-1);
  assert.equal(end.detail, "peak 0.012, rms 0.0046, clip 3.2 s, not sent (no sound)");
  assert.equal(end.detail, formatDiagnostics({ peak: 0.0123, rms: 0.00456, ms: 3210, sent: false }));
  assert.match(t.logs.at(-1)!, /dictation ended \(user\): peak 0\.012/);
  assert.ok(!JSON.stringify(end).includes("samples"), "no audio");
});

test("a second start while a session is active is rejected as busy: one session, one end each", () => {
  const t = localSession(); // toggle session r1 is listening
  t.start({ req: "r2", mode: "hold" }); // a hold press on another button
  assert.deepEqual(t.types(), ["speech.state:listening", "speech.end:busy"]);
  assert.equal(t.sent.at(-1).req, "r2");
  assert.equal(t.recs.length, 1, "no second recorder");
  t.s.stop("r2"); // the held button is released: must not touch r1
  assert.equal(t.s.view().phase, "listening");
  assert.equal(t.recs[0].stopped, 0);
  t.s.stop("r1");
  t.recs[0].cb.onEnd();
  const ends = t.sent.filter((m) => m.type === "speech.end");
  assert.deepEqual(ends.map((m) => `${m.req}:${m.reason}`), ["r2:busy", "r1:user"]);
});

test("hold: a press, a release and a second press give two separate sessions", () => {
  const t = setup({ local: true });
  t.s.enable();
  t.start({ mode: "hold", req: "h1" });
  t.s.stop("h1");
  t.recs[0].cb.onEnd();
  t.start({ mode: "hold", req: "h2" });
  assert.equal(t.recs.length, 2);
  assert.equal(t.sent.filter((m) => m.type === "speech.end").length, 1);
});

test("hold mode: the page runtime ends on pointerup/cancel/blur, never on pointerleave, and keeps the pointer captured", () => {
  const rt = readFileSync(new URL("../src/pages-runtime/runtime.tsx", import.meta.url), "utf8");
  assert.doesNotMatch(rt, /onPointerLeave|onPointerOut/);
  assert.match(rt, /setPointerCapture/);
  assert.match(rt, /onPointerUp: sp\.stop/);
  assert.match(rt, /onPointerCancel: sp\.stop/);
  assert.match(rt, /onBlur: sp\.stop/);
  // The recording bar overlays the page: it must not push the frame.
  const css = readFileSync(new URL("../src/components/pages.css", import.meta.url), "utf8");
  assert.match(css, /\.pv-speech \{[^}]*position: absolute/);
});
