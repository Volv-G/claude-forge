/**
 * Audio helpers of the local dictation engine (docs/design/page-speech-local.md): pure, so node:test
 * can check them. The microphone samples live in memory only; `prepareClip` turns them into the one
 * 16 kHz mono 16-bit WAV the server takes, or null when there was nothing but silence.
 */

export const TARGET_RATE = 16_000;
/** The server's limits: 0.3 s to 120 s. */
export const MIN_CLIP_SAMPLES = Math.round(TARGET_RATE * 0.3);
export const MAX_CLIP_SAMPLES = TARGET_RATE * 120;
/** A frame is louder than the gate (RMS) when someone is probably speaking. */
export const GATE_RMS = 0.012;
/** A clip whose loudest sample is below this has no sound at all (digital silence, a dead input): nothing is sent. */
export const SEND_FLOOR_PEAK = 0.004;
/** A 50 ms window of microphone samples above this RMS counts as sound for the silence timer (a 128-sample worklet chunk is too short to judge). */
export const ACTIVITY_RMS = 0.004;
/** The gate never goes below this when trimming a quiet clip. */
const MIN_GATE = 0.0015;
/** Silence trimming works on frames of this many 16 kHz samples (20 ms). */
const FRAME = 320;
/** Kept around the speech when trimming (200 ms). */
const PAD_FRAMES = 10;

/** Root mean square of the samples, 0 for none. */
export function rms(samples: Float32Array): number {
  if (samples.length === 0) return 0;
  let sum = 0;
  for (let i = 0; i < samples.length; i++) sum += samples[i] * samples[i];
  return Math.sqrt(sum / samples.length);
}

/** The loudest absolute sample, 0 for none. */
export function peakOf(samples: Float32Array): number {
  let p = 0;
  for (let i = 0; i < samples.length; i++) {
    const a = Math.abs(samples[i]);
    if (a > p) p = a;
  }
  return p;
}

/** A 0..1 meter value for an RMS level (a square-root curve, so quiet speech still moves the bar). */
export const levelOf = (r: number) => Math.min(1, Math.sqrt(Math.max(0, r)) * 2.5);

/** What was measured of a recording; no audio. */
export interface ClipStats {
  peak: number;
  rms: number;
  ms: number;
}

/**
 * Running level of the microphone samples: overall peak/RMS/length for diagnostics, and a meter value
 * (`push` returns it about every 50 ms of audio, null in between).
 */
export class LevelMeter {
  private peak = 0;
  private sumSq = 0;
  private n = 0;
  private wSumSq = 0;
  private wN = 0;
  private wPeak = 0;
  private readonly window: number;
  private readonly rate: number;
  constructor(rate: number) {
    this.rate = rate;
    this.window = Math.max(1, Math.round(rate * 0.05));
  }
  /** RMS of the last completed 50 ms window. */
  windowRms = 0;
  push(chunk: Float32Array): number | null {
    for (let i = 0; i < chunk.length; i++) {
      const v = chunk[i];
      const a = Math.abs(v);
      if (a > this.peak) this.peak = a;
      if (a > this.wPeak) this.wPeak = a;
      this.sumSq += v * v;
      this.wSumSq += v * v;
    }
    this.n += chunk.length;
    this.wN += chunk.length;
    if (this.wN < this.window) return null;
    this.windowRms = Math.sqrt(this.wSumSq / this.wN);
    const level = levelOf(this.windowRms);
    this.wSumSq = this.wN = this.wPeak = 0;
    return level;
  }
  stats(): ClipStats {
    return { peak: this.peak, rms: this.n ? Math.sqrt(this.sumSq / this.n) : 0, ms: this.rate > 0 ? Math.round((this.n / this.rate) * 1000) : 0 };
  }
}

/** Whether a chunk of microphone samples is above the level gate. */
export const isLoud = (samples: Float32Array, gate = GATE_RMS) => rms(samples) > gate;

/**
 * `input` (at `rate` Hz) resampled to 16 kHz: a box average when going down (which also filters what
 * would alias), linear interpolation when going up.
 */
export function resampleTo16k(input: Float32Array, rate: number): Float32Array {
  if (!(rate > 0)) return new Float32Array(0);
  if (rate === TARGET_RATE) return input.slice();
  const ratio = rate / TARGET_RATE;
  const n = Math.floor(input.length / ratio);
  const out = new Float32Array(n);
  if (ratio > 1) {
    for (let i = 0; i < n; i++) {
      const a = Math.floor(i * ratio);
      const b = Math.min(input.length, Math.max(a + 1, Math.ceil((i + 1) * ratio)));
      let sum = 0;
      for (let k = a; k < b; k++) sum += input[k];
      out[i] = sum / (b - a);
    }
  } else {
    for (let i = 0; i < n; i++) {
      const pos = i * ratio;
      const a = Math.floor(pos);
      const b = Math.min(input.length - 1, a + 1);
      const f = pos - a;
      out[i] = input[a] * (1 - f) + input[b] * f;
    }
  }
  return out;
}

/** The part of a 16 kHz clip from the first to the last loud frame (with 200 ms around it); null when no frame is loud. */
export function trimSilence(samples: Float32Array, gate = GATE_RMS): Float32Array | null {
  const frames = Math.ceil(samples.length / FRAME);
  let first = -1;
  let last = -1;
  for (let f = 0; f < frames; f++) {
    if (rms(samples.subarray(f * FRAME, Math.min(samples.length, (f + 1) * FRAME))) > gate) {
      if (first < 0) first = f;
      last = f;
    }
  }
  if (first < 0) return null;
  const from = Math.max(0, first - PAD_FRAMES) * FRAME;
  const to = Math.min(samples.length, (last + 1 + PAD_FRAMES) * FRAME);
  return samples.slice(from, to);
}

/** Whether a 16 kHz clip has no loud frame at all. */
export const isAllSilence = (samples: Float32Array, gate = GATE_RMS) => trimSilence(samples, gate) === null;

/** Float samples as 16-bit PCM; values outside -1..1 are clipped. */
export function toPcm16(samples: Float32Array): Int16Array {
  const out = new Int16Array(samples.length);
  for (let i = 0; i < samples.length; i++) {
    const v = Math.max(-1, Math.min(1, samples[i]));
    out[i] = v < 0 ? Math.round(v * 0x8000) : Math.round(v * 0x7fff);
  }
  return out;
}

/** A canonical mono 16-bit PCM WAV (44-byte header). */
export function encodeWav(pcm: Int16Array, rate = TARGET_RATE): ArrayBuffer {
  const dataLen = pcm.length * 2;
  const buf = new ArrayBuffer(44 + dataLen);
  const v = new DataView(buf);
  const str = (at: number, s: string) => {
    for (let i = 0; i < s.length; i++) v.setUint8(at + i, s.charCodeAt(i));
  };
  str(0, "RIFF");
  v.setUint32(4, 36 + dataLen, true);
  str(8, "WAVE");
  str(12, "fmt ");
  v.setUint32(16, 16, true);
  v.setUint16(20, 1, true); // PCM
  v.setUint16(22, 1, true); // mono
  v.setUint32(24, rate, true);
  v.setUint32(28, rate * 2, true);
  v.setUint16(32, 2, true);
  v.setUint16(34, 16, true);
  str(36, "data");
  v.setUint32(40, dataLen, true);
  for (let i = 0; i < pcm.length; i++) v.setInt16(44 + i * 2, pcm[i], true);
  return buf;
}

/**
 * The WAV to send for recorded `chunks` (microphone samples at `rate` Hz), or null when the recording was
 * only silence (nothing is sent then). Silence around the speech is trimmed, a clip shorter than 0.3 s is padded
 * with silence and one longer than 120 s is cut.
 */
export function prepareClip(chunks: Float32Array[], rate: number): ArrayBuffer | null {
  let total = 0;
  for (const c of chunks) total += c.length;
  const all = new Float32Array(total);
  let at = 0;
  for (const c of chunks) {
    all.set(c, at);
    at += c.length;
  }
  const pcm = resampleTo16k(all, rate);
  const peak = peakOf(pcm);
  // Whisper decides what is speech: only a clip without any sound is dropped, a quiet one is trimmed with a lower gate and brought up.
  if (peak < SEND_FLOOR_PEAK) return null;
  let loudest = 0;
  for (let f = 0; f * FRAME < pcm.length; f++) loudest = Math.max(loudest, rms(pcm.subarray(f * FRAME, (f + 1) * FRAME)));
  const gate = Math.min(GATE_RMS, Math.max(MIN_GATE, loudest * 0.2));
  const trimmed = trimSilence(pcm, gate) ?? pcm;
  if (peak < 0.5) {
    const gain = Math.min(20, 0.7 / peak);
    for (let i = 0; i < trimmed.length; i++) trimmed[i] *= gain;
  }
  const len = Math.min(MAX_CLIP_SAMPLES, Math.max(MIN_CLIP_SAMPLES, trimmed.length));
  const clip = new Float32Array(len);
  clip.set(trimmed.subarray(0, len));
  return encodeWav(toPcm16(clip));
}
