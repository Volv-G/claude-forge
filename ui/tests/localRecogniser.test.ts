import test from "node:test";
import assert from "node:assert/strict";
import { api } from "../src/api/client.ts";
import { startLocalRecogniser } from "../src/state/localRecogniser.ts";

// A fake microphone: MediaStream, AudioContext and AudioWorkletNode of the browser.
const RATE = 48_000;
function fakeBrowser() {
  const st = { trackStopped: 0, ctxClosed: 0, node: null as any, sent: [] as Blob[], transcribe: (async () => ({ text: "hello" })) as (b: Blob) => Promise<{ text: string }> };
  const g = globalThis as any;
  Object.defineProperty(g, "navigator", {
    configurable: true,
    value: { mediaDevices: { getUserMedia: async () => ({ getTracks: () => [{ stop: () => void st.trackStopped++ }] }) } },
  });
  g.AudioContext = class {
    sampleRate = RATE;
    audioWorklet = { addModule: async () => {} };
    resume = async () => {};
    close = async () => void st.ctxClosed++;
    createMediaStreamSource = () => ({ connect: () => {} });
  };
  g.AudioWorkletNode = class {
    port: { onmessage: ((e: { data: Float32Array }) => void) | null } = { onmessage: null };
    constructor() {
      st.node = this;
    }
  };
  (api as any).transcribe = async (b: Blob) => {
    st.sent.push(b);
    return st.transcribe(b);
  };
  return st;
}

const tick = () => new Promise((r) => setTimeout(r, 0));
/** `seconds` of a 300 Hz tone with `amp`, as the worklet delivers it: 128-sample blocks. */
function feed(st: ReturnType<typeof fakeBrowser>, seconds: number, amp: number) {
  for (let i = 0; i < Math.round((seconds * RATE) / 128); i++) {
    const c = new Float32Array(128);
    for (let k = 0; k < 128; k++) c[k] = amp * Math.sin((2 * Math.PI * 300 * (i * 128 + k)) / RATE);
    st.node.port.onmessage({ data: c });
  }
}

function run() {
  const ev = { levels: [] as number[], activity: 0, diag: null as any, transcribing: 0, results: [] as string[], end: [] as unknown[][] };
  const rec = startLocalRecogniser({
    lang: "en",
    interim: false,
    onResult: (t) => void ev.results.push(t),
    onEnd: (...a) => void ev.end.push(a),
    onActivity: () => void ev.activity++,
    onLevel: (l) => void ev.levels.push(l),
    onDiagnostics: (d) => (ev.diag = d),
    onTranscribing: () => void ev.transcribing++,
  });
  return { ev, rec };
}

test("a recording with sound is transcribed; the level, activity and diagnostics are reported; the microphone is released first", async () => {
  const st = fakeBrowser();
  const { ev, rec } = run();
  await tick();
  feed(st, 1, 0.2);
  assert.ok(ev.levels.length >= 15 && ev.levels.at(-1)! > 0.5, "the meter moves");
  assert.ok(ev.activity > 0, "sound resets the silence timer");
  rec.stop(); // what the session does on silence or max: still sends the clip
  assert.equal(st.trackStopped, 1);
  assert.equal(ev.transcribing, 1);
  assert.equal(ev.diag.sent, true);
  assert.ok(ev.diag.peak > 0.19 && ev.diag.rms > 0.1 && Math.abs(ev.diag.ms - 1000) < 5, JSON.stringify(ev.diag));
  await tick();
  assert.deepEqual(ev.results, ["hello"]);
  assert.deepEqual(ev.end, [[]]);
  assert.equal(st.sent[0].type, "audio/wav");
});

test("a quiet recording below the old gate (but with sound) is still sent", async () => {
  const st = fakeBrowser();
  const { ev, rec } = run();
  await tick();
  feed(st, 1, 0.014);
  assert.ok(ev.activity > 0, "a quiet voice still counts as sound");
  rec.stop();
  assert.equal(st.sent.length, 1);
  assert.equal(ev.diag.sent, true);
});

test("an empty clip is dropped: nothing is sent, the end carries the diagnostics", async () => {
  const st = fakeBrowser();
  const { ev, rec } = run();
  await tick();
  feed(st, 1, 0);
  assert.equal(ev.activity, 0);
  rec.stop();
  assert.equal(st.sent.length, 0);
  assert.equal(ev.transcribing, 0);
  assert.equal(ev.diag.sent, false);
  assert.equal(ev.diag.peak, 0);
  assert.deepEqual(ev.end, [[]]);
  assert.equal(st.trackStopped, 1);
});

test("abort drops the clip and sends nothing", async () => {
  const st = fakeBrowser();
  const { ev, rec } = run();
  await tick();
  feed(st, 1, 0.2);
  rec.abort();
  assert.equal(st.sent.length, 0);
  assert.equal(ev.end.length, 0);
  assert.equal(st.trackStopped, 1);
});
