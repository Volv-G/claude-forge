import test from "node:test";
import assert from "node:assert/strict";
import { encodeWav, GATE_RMS, isAllSilence, isLoud, LevelMeter, levelOf, SEND_FLOOR_PEAK, MAX_CLIP_SAMPLES, MIN_CLIP_SAMPLES, prepareClip, resampleTo16k, rms, toPcm16, trimSilence } from "../src/util/speechAudio.ts";

const sine = (hz: number, rate: number, seconds: number, amp = 0.5) => Float32Array.from({ length: Math.round(rate * seconds) }, (_, i) => amp * Math.sin((2 * Math.PI * hz * i) / rate));

/** Zero crossings per second: the frequency of a clean sine. */
const frequency = (s: Float32Array, rate: number) => {
  let n = 0;
  for (let i = 1; i < s.length; i++) if (s[i - 1] < 0 && s[i] >= 0) n++;
  return (n * rate) / s.length;
};

const view = (b: ArrayBuffer) => new DataView(b);
const text = (b: ArrayBuffer, at: number, n: number) => String.fromCharCode(...new Uint8Array(b, at, n));

test("encodeWav writes a canonical 44-byte header", () => {
  const w = encodeWav(Int16Array.from([1, -2, 3]));
  const v = view(w);
  assert.equal(w.byteLength, 44 + 6);
  assert.equal(text(w, 0, 4), "RIFF");
  assert.equal(v.getUint32(4, true), 36 + 6);
  assert.equal(text(w, 8, 8), "WAVEfmt ");
  assert.equal(v.getUint32(16, true), 16);
  assert.equal(v.getUint16(20, true), 1, "PCM");
  assert.equal(v.getUint16(22, true), 1, "mono");
  assert.equal(v.getUint32(24, true), 16000);
  assert.equal(v.getUint32(28, true), 32000, "byte rate");
  assert.equal(v.getUint16(32, true), 2, "block align");
  assert.equal(v.getUint16(34, true), 16, "bits");
  assert.equal(text(w, 36, 4), "data");
  assert.equal(v.getUint32(40, true), 6);
  assert.deepEqual([v.getInt16(44, true), v.getInt16(46, true), v.getInt16(48, true)], [1, -2, 3]);
});

test("resampling 48 kHz to 16 kHz keeps the length ratio and the pitch", () => {
  const input = sine(440, 48_000, 1);
  const out = resampleTo16k(input, 48_000);
  assert.equal(out.length, 16_000);
  assert.ok(Math.abs(frequency(out, 16_000) - 440) < 5, `${frequency(out, 16_000)} Hz`);
  const out44 = resampleTo16k(sine(440, 44_100, 1), 44_100);
  assert.ok(Math.abs(out44.length - 16_000) <= 1);
  assert.ok(Math.abs(frequency(out44, 16_000) - 440) < 5);
  assert.equal(resampleTo16k(input.subarray(0, 0), 48_000).length, 0);
  assert.equal(resampleTo16k(input, 0).length, 0, "a bad rate gives nothing");
});

test("resampling 8 kHz up interpolates and 16 kHz is copied", () => {
  const up = resampleTo16k(sine(200, 8_000, 1), 8_000);
  assert.ok(Math.abs(up.length - 16_000) <= 1);
  assert.ok(Math.abs(frequency(up, 16_000) - 200) < 5);
  const same = Float32Array.from([0.1, 0.2]);
  const copy = resampleTo16k(same, 16_000);
  assert.deepEqual(Array.from(copy), Array.from(same));
  assert.notEqual(copy, same, "a copy, not the input buffer");
});

test("the level gate tells speech from silence", () => {
  assert.equal(rms(new Float32Array(0)), 0);
  assert.ok(Math.abs(rms(sine(300, 16_000, 1, 0.5)) - 0.5 / Math.SQRT2) < 0.01);
  assert.equal(isLoud(sine(300, 16_000, 0.1, 0.3)), true);
  assert.equal(isLoud(new Float32Array(1600)), false);
  assert.equal(isLoud(sine(300, 16_000, 0.1, GATE_RMS / 4)), false, "faint noise stays under the gate");
});

test("silence is trimmed to the speech plus 200 ms either side", () => {
  const speech = sine(300, 16_000, 1);
  const clip = new Float32Array(16_000 * 3);
  clip.set(speech, 16_000); // speech from 1 s to 2 s
  const t = trimSilence(clip)!;
  assert.ok(t.length >= 16_000 + 2 * 3_000 && t.length <= 16_000 + 2 * 3_400, `${t.length}`);
  assert.equal(isAllSilence(clip), false);
});

test("an all-silent clip has nothing to send", () => {
  assert.equal(trimSilence(new Float32Array(16_000 * 5)), null);
  assert.equal(isAllSilence(new Float32Array(16_000)), true);
  assert.equal(prepareClip([new Float32Array(48_000), new Float32Array(48_000)], 48_000), null);
  assert.equal(prepareClip([], 48_000), null);
  const faint = sine(300, 16_000, 2, GATE_RMS / 5);
  assert.equal(prepareClip([faint], 16_000), null);
});

test("out-of-range samples are clipped, not wrapped", () => {
  const pcm = toPcm16(Float32Array.from([0, 1, -1, 2, -3, 0.5, -0.5]));
  assert.deepEqual(Array.from(pcm), [0, 32767, -32768, 32767, -32768, 16384, -16384]);
});

test("prepareClip gives one 16 kHz mono WAV from chunks", () => {
  const speech = sine(300, 48_000, 2);
  const chunks: Float32Array[] = [];
  for (let i = 0; i < speech.length; i += 4096) chunks.push(speech.slice(i, i + 4096));
  const wav = prepareClip([new Float32Array(24_000), ...chunks, new Float32Array(24_000)], 48_000)!;
  const v = view(wav);
  assert.equal(text(wav, 0, 4), "RIFF");
  assert.equal(v.getUint32(24, true), 16_000);
  const samples = v.getUint32(40, true) / 2;
  assert.ok(samples >= 32_000 && samples <= 32_000 + 7_000, `${samples} samples`);
  assert.equal(wav.byteLength, 44 + samples * 2);
  assert.equal(v.getUint32(4, true) + 8, wav.byteLength);
});

test("a very short clip is padded to the server's minimum and a long one is cut", () => {
  const blip = sine(300, 16_000, 0.05);
  const short = prepareClip([blip], 16_000)!;
  assert.equal(view(short).getUint32(40, true) / 2, MIN_CLIP_SAMPLES + 0);
  const long = prepareClip([sine(300, 16_000, 130)], 16_000)!;
  assert.equal(view(long).getUint32(40, true) / 2, MAX_CLIP_SAMPLES);
});

test("a quiet clip with some sound is still sent, a clip without sound is dropped", () => {
  const quiet = sine(300, 16_000, 2, 0.014); // peak 0.014, rms 0.01: under the 0.012 gate, well above the floor
  assert.equal(trimSilence(quiet), null, "the old gate would have dropped it");
  const wav = prepareClip([quiet], 16_000);
  assert.ok(wav, "whisper decides");
  assert.equal(prepareClip([new Float32Array(32_000)], 16_000), null, "digital silence");
  assert.equal(prepareClip([sine(300, 16_000, 2, SEND_FLOOR_PEAK / 2)], 16_000), null, "below the floor");
});

test("LevelMeter: meter values and overall stats", () => {
  const m = new LevelMeter(16_000);
  assert.equal(m.push(new Float32Array(128)), null, "less than 50 ms: no value yet");
  const silent = m.push(new Float32Array(800));
  assert.equal(silent, 0);
  const loud = m.push(sine(300, 16_000, 0.1, 0.5))!;
  assert.ok(loud > 0.5 && loud <= 1, `${loud}`);
  assert.equal(levelOf(0), 0);
  assert.ok(levelOf(0.01) > 0.2 && levelOf(0.01) < levelOf(0.1));
  assert.equal(levelOf(5), 1);
  const s = m.stats();
  assert.ok(Math.abs(s.peak - 0.5) < 0.01);
  assert.equal(s.ms, Math.round(((128 + 800 + 1600) / 16_000) * 1000));
  assert.ok(s.rms > 0 && s.rms < 0.35);
});
