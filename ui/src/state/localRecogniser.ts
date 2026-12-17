// The recorder of the local dictation engine (docs/design/page-speech-local.md). It opens the
// microphone after the user's click, keeps the samples in memory only, and when recording stops it turns
// them into one 16 kHz mono WAV, posts it to Forge (`POST api/speech/transcribe`, which runs the engine on
// the server's own machine) and reports the text. The audio is never stored anywhere, and the microphone is
// released the moment recording ends, before the request is made.
import { api, ApiError } from "../api/client.ts";
import { transcribeFailure, type RecogniserCallbacks, type RecogniserHandle } from "../util/pageSpeech.ts";
import { ACTIVITY_RMS, LevelMeter, prepareClip } from "../util/speechAudio.ts";

/** A tiny audio worklet: hands every block of microphone samples to the main thread. */
const WORKLET = `class ForgeCapture extends AudioWorkletProcessor {
  process(inputs) {
    const ch = inputs[0] && inputs[0][0];
    if (ch && ch.length) this.port.postMessage(ch.slice(0));
    return true;
  }
}
registerProcessor("forge-capture", ForgeCapture);`;

/** Whether this browser can record audio the way the local engine needs. */
export function canRecordLocally(): boolean {
  return typeof navigator !== "undefined" && !!navigator.mediaDevices?.getUserMedia && typeof AudioContext !== "undefined" && typeof AudioWorkletNode !== "undefined";
}

/** Start recording; `stop()` ends it and transcribes, `abort()` drops everything (and cancels the request). */
export function startLocalRecogniser(opts: { lang: string; interim: boolean } & RecogniserCallbacks): RecogniserHandle {
  const chunks: Float32Array[] = [];
  const cancel = new AbortController();
  let rate = 48_000;
  let meter = new LevelMeter(rate);
  let stream: MediaStream | null = null;
  let ctx: AudioContext | null = null;
  let moduleUrl: string | null = null;
  let stopping = false;
  let finished = false;
  let aborted = false;

  /** The microphone is off from here on. */
  const release = () => {
    stream?.getTracks().forEach((t) => t.stop());
    stream = null;
    if (ctx) void ctx.close().catch(() => {});
    ctx = null;
    if (moduleUrl) URL.revokeObjectURL(moduleUrl);
    moduleUrl = null;
  };

  const fail = (error: string, message: string) => {
    if (finished || aborted) return;
    finished = true;
    chunks.length = 0;
    release();
    opts.onEnd(error, message);
  };

  /** Recording is over: release the microphone, make the clip, send it. */
  const finish = () => {
    if (finished || aborted) return;
    finished = true;
    release();
    const clip = prepareClip(chunks, rate);
    chunks.length = 0;
    opts.onDiagnostics?.({ ...meter.stats(), sent: !!clip });
    if (!clip) {
      // Only silence: nothing is sent.
      opts.onEnd();
      return;
    }
    opts.onTranscribing?.();
    api.transcribe(new Blob([clip], { type: "audio/wav" }), opts.lang || undefined, cancel.signal).then(
      (t) => {
        if (aborted) return;
        if (t.text.trim()) opts.onResult(t.text, true);
        opts.onEnd();
      },
      (e: unknown) => {
        if (aborted) return;
        const f = e instanceof ApiError ? transcribeFailure(e.status, e.code, e.message) : { error: "transcribe", message: "Transcription failed: Forge could not be reached." };
        opts.onEnd(f.error, f.message);
      },
    );
  };

  const init = async () => {
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true } });
    } catch (e) {
      const name = (e as { name?: string } | null)?.name;
      return fail(name === "NotAllowedError" || name === "SecurityError" ? "not-allowed" : "audio-capture", "The microphone could not be opened.");
    }
    if (aborted) return release();
    if (stopping) return finish();
    const c = new AudioContext();
    ctx = c;
    rate = c.sampleRate;
    meter = new LevelMeter(rate);
    await c.resume().catch(() => {});
    const url = URL.createObjectURL(new Blob([WORKLET], { type: "application/javascript" }));
    moduleUrl = url;
    await c.audioWorklet.addModule(url);
    if (aborted || finished) return;
    if (stopping) return finish();
    const node = new AudioWorkletNode(c, "forge-capture", { numberOfInputs: 1, numberOfOutputs: 0 });
    node.port.onmessage = (e: MessageEvent) => {
      if (stopping || aborted || finished) return;
      const chunk = e.data as Float32Array;
      chunks.push(chunk);
      // Sound is judged on 50 ms windows (a 128-sample chunk has a very noisy RMS), with a gate lower than the clip trimming's.
      const level = meter.push(chunk);
      if (level !== null) {
        opts.onLevel?.(level);
        if (meter.windowRms > ACTIVITY_RMS) opts.onActivity?.();
      }
    };
    c.createMediaStreamSource(stream!).connect(node);
  };

  init().catch(() => fail("audio-capture", "Recording could not start in this browser."));

  return {
    stop: () => {
      if (stopping || aborted || finished) return;
      stopping = true;
      // Still opening the microphone: `init` finishes as soon as it has it.
      if (stream && ctx) finish();
    },
    abort: () => {
      if (aborted) return;
      aborted = true;
      cancel.abort();
      chunks.length = 0;
      release();
    },
  };
}
