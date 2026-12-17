# Local speech-to-text for page dictation (phase 2)

Status: approved and built. Step 1 measured on the host for `turbo` (stdin does not work: temp file; docs/speech.md); not yet: latency of the other models and a real-browser run; `docs/speech.md` says so where it matters. Builds on [page-speech.md](page-speech.md) (phase 1: the speech
bridge with the browser engine). Nothing here changes the page API (`useSpeech()`, `<Dictate>`, `<Ask dictate>`):
pages still get text only and don't know which engine ran.

## Problem

Phase 1 dictation uses the browser's `SpeechRecognition`. That has two gaps:

- **Firefox has none**, so dictation is off there ("Dictation isn't available in Firefox",
  `unsupportedReason` in `ui/src/util/pageSpeech.ts`). Firefox is the primary browser for this feature.
- **Privacy:** Chrome sends the audio to Google and Edge to Microsoft. The consent modal says so
  (`SPEECH_CONSENT_TEXT` in `ui/src/components/PageSpeechBar.tsx`), but users who practise answers may not want
  any vendor to hear them.

Phase 2 adds a **local engine**: the Forge UI records the clip, the Forge server transcribes it on the same
machine, and the text goes to the page through the existing host protocol. No audio leaves the machine.

## How things work today (phase 1)

- `ui/src/util/pageSpeech.ts` (pure): `parseSpeechMessage`, the replies, consent helpers (`forge.speech.consent.<user>`
  = `{browser: true}` in `localStorage`), `unsupportedReason`, and `SpeechSession`. The session owns consent, the
  per-visit enabling (arming), the user-activation check, limits (`MAX_MS`, `SILENCE_MS`, 20 starts a minute, 15
  minutes a load), the end on blur, hidden tab or navigation, and exactly one `speech.end` per session. The
  recogniser is injected (`SessionEnv.recogniser`), with `stop()` (deliver pending results, then end) and
  `abort()`. After `stop()` the session waits `FINISH_MS` (1.5 s) for the last result.
- `ui/src/state/usePageSpeech.ts` wires the session to `window.SpeechRecognition`, window focus and
  visibility, the frame and the tab title ("● " prefix).
- `PageSpeechBar.tsx` shows the enable prompt, the red "Listening" bar with Stop (Esc) and the consent modal.
  `PageView.tsx` has a "Dictation" line in the details drawer (engine text, "Forget my choice").
- Page side: `ui/src/pages-runtime/host.ts` (`parseSpeechCaps` accepts only `engine: "browser"`, `speech.state`
  only `waiting | listening`) and `runtime.tsx` (`useSpeech`, `Dictate`).
- Server: no speech routes. Page documents carry `Permissions-Policy: microphone=(), camera=(), geolocation=()`
  (`crates/forge-server/src/pages_api.rs`).
- Precedents used below: `process.rs` (`spawn` puts every child in a Windows Job Object with kill-on-close;
  `KillGroup`), `util/rate.rs` (`RateLimiter`), the knowledge embedder that keeps a local model under the data
  dir (`knowledge/embed.rs`), `ureq` and `sha2` (already dependencies of forge-engine and forge-server), and
  role routing in `required_role` (`crates/forge-server/src/lib.rs`).

## 1. Engine choice

The host machine is a desktop with a recent 8-core x86-64 CPU (AVX2/AVX-512) and an NVIDIA GPU that has been
unstable under heavy load. It also runs agents and builds. So: CPU by default, modest model, threads capped, the
model in memory only while a clip is transcribed, GPU only as an explicit admin opt-in.

Figures are approximate (upstream docs and typical reports). Step 1 of the build measures them on the real machine
and puts the measured numbers into `docs/speech.md`.

| | whisper.cpp (`whisper-cli`) | faster-whisper | Vosk | sherpa-onnx | Rust: whisper-rs / candle |
|---|---|---|---|---|---|
| What it is | C/C++ Whisper, ggml | Whisper on CTranslate2, Python | Kaldi-based, streaming | ONNX Runtime; Whisper and streaming transducer models | whisper-rs: bindings to whisper.cpp; candle: pure-Rust ML framework with a Whisper example |
| Models (disk) | one `.bin` per model: tiny q5_1 ~31 MB, base q5_1 ~57 MB, small q5_1 ~190 MB, large-v3-turbo q5_0 ~550 MB | CT2 folders: small int8 ~250 MB, turbo int8 ~800 MB | small ~40-50 MB, large ~1.8 GB, one per language | Whisper int8 ONNX (similar sizes), streaming models 70-300 MB | whisper-rs: same ggml files; candle: safetensors (f32/f16, larger) |
| RAM while running | base ~0.3 GB, small ~0.6 GB, turbo ~1.5 GB (quantized) | small int8 ~0.5-1 GB plus Python ~150 MB | small ~0.3 GB | similar to whisper.cpp | same as whisper.cpp / larger for candle |
| CPU | strong (AVX2/AVX-512 kernels, quantized) | strongest on CPU (int8) | fast, real time | good | whisper-rs = whisper.cpp; candle noticeably slower on CPU |
| GPU | optional: CUDA or Vulkan builds; `-ng` forces CPU | CUDA 12 + cuDNN DLLs | none | CUDA/DirectML builds | whisper-rs features; candle CUDA |
| Latency, 2-30 s clip, CPU 4 threads | Whisper pads to 30 s windows, so a floor per clip: base ~0.5-1 s, small ~1.5-3 s, turbo ~5-10 s | ~0.7x of whisper.cpp | streaming: final ~0.3 s after release | close to whisper.cpp | whisper-rs same; candle 2-4x slower |
| Accuracy | Whisper: good punctuation, robust to accents, ~99 languages, auto-detect; tiny/base weaker; may invent text on silence | same models, built-in VAD | clearly weaker, no punctuation in small models | Whisper: same; transducers: good per language, few languages | same as the model |
| Windows install | official release zip (`whisper-cli.exe` + DLLs, a few MB); CUDA build zip separately | Python env + pip (hundreds of MB), CUDA libs for GPU | DLL + Python/C API, per-language model zips | release zip with CLI binaries | whisper-rs: CMake + LLVM/clang in Forge's own build; candle: large dependency tree |
| Isolation | separate process, no network code in the CLI | separate process, but a Python env with pip and HF downloads to pin off | separate process possible | separate process | in-process unless we add a worker binary |
| Licence | MIT; Whisper weights MIT | MIT (CTranslate2 MIT) | Apache-2.0; model licences vary | Apache-2.0 | Unlicense (whisper-rs), MIT/Apache (candle) |

**Recommendation: whisper.cpp's `whisper-cli`, one child process per clip, the audio in a short-lived temp file (`-f <path>`).**

- A single native program with no Python and no runtime to install; the same ggml model files would also work
  with whisper-rs if we ever bundle the engine into a Forge binary.
- Quantized models are one file each, so the download, size check and SHA-256 are simple.
- Good accuracy in English and other languages, with punctuation. Vosk is faster but too inaccurate, and
  faster-whisper's small speed gain doesn't justify a Python environment for the service account. sherpa-onnx is
  the fallback if whisper.cpp fails a step 1 check.
- No Forge build change: whisper-rs would put CMake and clang into every Forge build (`AGENTS.md`: don't add
  dependencies lightly), and in-process inference could crash Forge. candle is too slow on CPU.
- **One process per clip** instead of a long-lived worker: `whisper-cli` has no request loop, and
  `whisper-server` would listen on a loopback HTTP port that any local process could call. Per clip, the model
  loads in ~0.1-0.4 s (from the OS file cache after the first use) and is gone when the process exits. So it is
  lazily loaded and unloaded when idle by construction; there is no idle timer and no warm process to kill.
- **Default model: `small-q5_1`** (~190 MB, multilingual). Offered: `base-q5_1` (faster, weaker), `small.en-q5_1`
  (English only, a bit better), `large-v3-turbo-q5_0` (best; meant for the GPU). No `tiny` (too weak).
- **CPU by default:** Forge always passes `-ng` (no GPU) unless the admin ticks "Use the GPU" (which needs a CUDA
  or Vulkan build of whisper.cpp). **Threads:** default 4, capped at 8 and at half the logical cores. The child runs
  at below-normal priority so agents and builds keep the machine.

Assumption checked in step 1: the pinned `whisper-cli` does NOT give text for WAV on stdin with `-f -` (v1.9.2); it reads a file, so Forge writes a short-lived temp file. If this ever fails, the fallback is
sherpa-onnx's CLI or a small worker binary on whisper-rs; the API below doesn't change.

## 2. Privacy and who gets dictation

- **No audio leaves the machine.** It goes from the browser to the Forge server over the same connection as the
  UI, into a temp file that a child process reads, and the text comes back. The engine has no network code; see 4 for the
  isolation.
- **Opt-in per engine, per user, remembered.** Consent becomes `{browser?: true, local?: true}` under the same key
  (`forge.speech.consent.<user>`; the old `{browser: true}` still reads). The local text: "Dictation records your
  voice in this tab and sends it to this Forge server, which turns it into text on this machine. The audio is
  never stored, and the page only receives the text." Phase 1's enabling per page visit and the user-activation
  check stay as they are.
- **Recording indicator in Forge chrome:** the red speech bar and the "● " tab prefix, as in phase 1, plus the
  browser's own microphone indicator. The microphone is opened at the start of each session and its tracks are
  stopped the moment recording ends (release, Stop, Esc, limit), so the browser indicator goes off too. While the
  server works the bar is grey: "Transcribing… (microphone off)".
- **Text only to pages:** the host sends the final text with `speech.text`; the page never sees audio, levels or
  devices.
- **Login required:** `POST /api/speech/transcribe` needs the operator role (the role that can see the page
  frame). Share-link viewers aren't signed in and have no parent, so they get `enabled: false` as today. A page of
  another project can't reach another `PageView`'s session (phase 1's frame binding). Forge roles are Forge-wide,
  so the route itself is not tied to a page.
- **Limits** (client and server): one clip of 0.3-120 s and at most 4 MB (16 kHz mono 16-bit: 120 s = 3.84 MB);
  20 transcriptions a minute per user; one in flight per user; the phase 1 per-load limits still apply.

## 3. Audio never stored or logged

- **Browser:** samples live in `Float32Array` chunks in memory, are encoded to one WAV `ArrayBuffer`, posted, and
  dropped. No `MediaRecorder` blobs, no `localStorage`, IndexedDB or Cache API (a source test checks the module).
- **Server:** the body is read into memory (`Bytes`, limit 4 MB + 1 KB), validated, written to a short-lived private
  temp file (`<data>/speech/tmp`, random name, exclusive create, owner-only DACL) that the child reads with `-f <path>`,
  and dropped. The file is deleted by a drop guard when the run ends (success, error, timeout, cancel, panic) and
  leftovers are swept at startup. Reason: v1.9.2 gives no text for `-f -` (measured, see docs/speech.md).
- **Logging:** one `tracing::info` line per clip with the user, clip length, model, elapsed time and outcome:
  never audio, never the text. Error paths don't echo the body; the child's stderr is kept in memory (at most
  4 KB) and only mapped to a short known reason ("model file invalid", "engine crashed (exit 3)"). Forge has no
  request-body logging layer, and `speech_api.rs` says so in its module comment so nobody adds one there.
- **Child process:** argv never contains an output-file flag (`-otxt`, `-of`, …); a unit test checks the argv.
  Text is read from stdout only.
- Not covered: the OS may page process memory to the pagefile. We don't lock or zero buffers; that would need
  privileges for little gain on a single-user machine.

## 4. The engine process

- **Spawned per clip** through `process.rs` (never by image name): `whisper-cli -m <model> -f <temp.wav> -t <threads>
  -l <lang|auto> -nt -np [--prompt <text>] [-ng]` (the prompt only for English clips of 1.5 s or more), stdout piped (text), stderr piped (bounded).
- **Job object limits** (new `process::spawn_limited(cmd, Limits)`, Windows; elsewhere plain `spawn`): kill on job
  close (already), `ActiveProcessLimit = 1` (the engine can't start other programs), a memory cap per model
  (1 GB for base/small, 3 GB for turbo), below-normal priority. Cancelling the request (client gone, timeout,
  Forge stopping) drops the `KillGroup`, which kills the process.
- **No network, realistically:**
  - The CLI has no network code; that is the main guarantee.
  - Defence in depth: a Windows Firewall rule blocking outbound traffic for that exe path. Creating it needs an
    elevated shell once; `docs/speech.md` gives the one `New-NetFirewallRule` line. Forge can't check it
    without admin rights, so the settings dialog only mentions it.
  - Not doing: an AppContainer or restricted token. An AppContainer without network capabilities would block
    network for sure, but it needs ACLs for its SID on the exe, DLLs and models, plus a new launcher. The cost isn't
    worth it next to an engine with no network code.
- **Concurrency:** one transcription at a time Forge-wide (a semaphore), at most 2 waiting; a third gets `503`
  with `Retry-After: 2`. One in flight per user (`409`).
- **Timeouts:** the child gets `min(60 s, 5 s + 2 × clip length)` (`turbo` on CPU: `4 ×`). On timeout it is
  killed and the request gets `504`. Waiting in the queue counts towards a 90 s request limit.
- **Output:** stdout lines joined and trimmed; bracketed non-speech markers such as `[BLANK_AUDIO]` or `(music)`
  removed; an empty result is a normal answer (`text: ""`). Cut at 2 000 chars (`MAX_TEXT_LEN`).
- **Language:** the session's BCP 47 tag (the author's `lang`, else `navigator.language`) is mapped to its
  primary subtag (`en-US` → `en`). When that isn't one of Whisper's languages, or an `.en` model is set and the
  language isn't English, the request fails with a clear `422` instead of guessing; no tag means `auto`.

## 5. Browsers, engine selection, admin setup

### Recording in the Forge UI

`getUserMedia({audio: {channelCount: 1, echoCancellation: true, noiseSuppression: true}})` → an `AudioContext` at
the device rate → an `AudioWorklet` (a small module loaded from a Blob URL, no new file for Vite) that posts
`Float32Array` chunks. On stop: the tracks stop, silence is trimmed, the audio is resampled to 16 kHz mono 16-bit
and wrapped in a WAV header (pure, `ui/src/util/speechAudio.ts`). We don't ask the context for 16 kHz because
older Firefox versions reject a mic source on a context with another rate. `MediaRecorder` isn't used, because it
gives Opus/WebM, which would need decoding.

- **Silence:** an RMS level gate. No sound above the gate for `SILENCE_MS` (8 s) ends the session with `silence`.
  If the whole clip is silence nothing is sent (no request, `speech.end silence`), which also avoids Whisper
  inventing text on silence.
- **Hold and toggle** work as in phase 1. There are no interim results: `interim` is ignored and only one final
  `speech.text` arrives.

### Session changes (`SpeechSession`)

- The engine is injected (`SessionEnv.engine = {kind: "browser" | "local", finishMs, start(...)}`). `finishMs` is
  1.5 s for the browser engine and 95 s for the local one (above the server's 90 s).
- New callback `onTranscribing()`: the recogniser stopped recording and is waiting for the text. The session
  clears the max and silence timers, stops counting listening time, sends `speech.state {state: "transcribing"}`
  and the bar turns grey.
- While transcribing, `blur` and a hidden tab **don't** cancel (the microphone is off; switching windows while
  waiting shouldn't lose the text). Navigation, a reload and "Forget my choice" still cancel (the `fetch` is
  aborted, and the server kills the child).
- A failed request ends with `error` and a short message ("Transcription failed: the engine timed out").
  `429`/`409` end with `rate`/`busy`, and `503` (not set up) ends with `unsupported`.

### Protocol additions (`page-host` v1, additive)

- `caps.speech.engine`: `"browser" | "local"`.
- `speech.state.state`: `"waiting" | "listening" | "transcribing"`.
- `host.ts` and `runtime.tsx` accept both. `useSpeech().state` gains `"transcribing"`, and `<Dictate>` shows
  "Transcribing…" under the button. The runtime ships in the same binary as the host. A page left open across a
  deploy keeps its old runtime and just sees dictation as disabled.

### Behaviour details (bugfixes)

- **Silence or time limit after recording:** the clip is still sent when it has any sound at all (loudest sample above 0.004, about -48 dB; a quiet clip is trimmed with a lower gate and brought up). Only digital silence or a dead input is dropped; whisper decides what is speech.
- **Level meter:** the recording bar shows the live microphone level (local engine), so a wrong microphone is obvious.
- **Diagnostics:** `speech.end` carries an optional `detail` string ("peak 0.083, rms 0.0112, clip 3.2 s, sent") and the host logs it to the console; no audio.
- **Hold mode:** the page button captures the pointer and ends on pointerup, pointercancel, blur or Esc, never on pointerleave. The host bar overlays the top of the page instead of pushing the frame down, so the button does not move when dictation starts.
- **Second start while a session is active:** it is rejected with `speech.end` reason `busy` for the new request only (for example a hold press during a toggle session). The running session is untouched, a `speech.stop` for the rejected request is ignored, and every session gets exactly one `speech.end`.

### Engine selection per user

- Availability: **browser** = phase 1's check. **Local** = `GET /api/speech` says `ready`, the context is secure,
  and `mediaDevices.getUserMedia` and `AudioWorklet` exist.
- Choice: `forge.speech.engine.<user>` in `localStorage` (`"local" | "browser"`). Without a choice: local when it is
  ready, else the browser engine. In Firefox only local is offered.
- In the page drawer's "Dictation" line: a choice between "On this Forge machine (private)" and "Browser (audio goes
  to Google/Microsoft/Apple)", shown when both are available, plus "Forget my choice" for consent.
- When nothing works the reason is plain, e.g. "Dictation in Firefox needs the local engine. An admin can set it
  up under Dictation settings." or "Local dictation is set up but the model is missing."

### Admin setting and model install

Forge-wide settings in `<data>/speech/settings.json`, changed by admins only:

```jsonc
{
  "enabled": false,              // local engine off until an admin turns it on
  "binary": null,                // path to whisper-cli.exe; null = <data>/speech/bin/whisper-cli.exe, then PATH
  "model": "small-q5_1",         // a catalogue name
  "threads": 4,                  // 1..=min(8, cores/2)
  "gpu": false                   // true drops -ng; needs a CUDA/Vulkan build
}
```

- **Model catalogue** (in code, `speech/catalog.rs`): name, file name, pinned Hugging Face URL
  (`huggingface.co/ggerganov/whisper.cpp/resolve/<commit>/<file>`), size, SHA-256 and licence. The hashes and
  sizes are copied from the repository's LFS metadata when this is built and checked by one real download in
  step 1 (never in tests).
- **One-click download** in the settings dialog: `POST /api/speech/models/{name}/download` streams to
  `<data>/speech/models/<file>.part`, hashing as it goes, with the size capped at the catalogue size. If the hash
  matches, the file is renamed; if not, the part file is deleted and an error is shown. One download at a time,
  with progress in `GET /api/speech`. Only catalogue URLs are fetched, so there is no arbitrary URL and no
  request forgery to other servers. A manual install (copying the file into the folder) works too, and its hash
  is checked once and remembered by path, size and modification time.
- **The binary is a documented step**, not a Forge download, because it is code that runs as the Forge service
  account: download the pinned whisper.cpp release zip, check its SHA-256 (both in `docs/speech.md`), unzip it to
  `<data>/speech/bin/`, and optionally add the firewall rule. Forge checks that the file exists and runs
  `whisper-cli --help` once (5 s timeout) to confirm it starts.
- **Settings dialog** (`SpeechSettingsDialog.tsx`, opened from the admin part of `UserMenu`, next to "Pause agents"):
  status (binary found and starts, model present and verified, enabled), the enable switch, the model with a
  Download/Delete button and progress, threads, "Use the GPU" with a warning ("can be unstable under load; CPU
  is recommended"), and **Test**, which records 3 s from the admin's microphone and shows the text, using the same
  route.

## API sketch

| Method and path | Role | Body / result |
|---|---|---|
| `GET /api/speech` | viewer | `{local: {enabled, ready, problem?, model, models: [{name, size, installed, verified, recommended}], download?: {name, bytes, total}, limits: {max_bytes, max_ms, per_minute}}}`. `problem` is one of `disabled`, `no_binary`, `binary_fails`, `no_model`, `bad_model`. No paths here. |
| `POST /api/speech/transcribe?lang=<tag>` | operator | `Content-Type: audio/wav`, 16 kHz mono 16-bit PCM, 0.3-120 s, ≤ 4 MB → `{text, duration_ms, model}`. Errors: `400` bad WAV, `413` too long or large, `415` wrong type, `422` language not supported by the model, `409` one already running for this user, `429` rate (`Retry-After`), `503` not set up or queue full, `504` timeout, `502` engine failed. |
| `GET /api/speech/settings` | admin | settings plus `binary_resolved` (the path Forge will run) |
| `PUT /api/speech/settings` | admin | a patch of the settings; validated (catalogue model, thread bounds); `422` otherwise |
| `POST /api/speech/models/{name}/download` | admin | starts the download, `202`; `409` when one is running |
| `DELETE /api/speech/models/{name}` | admin | deletes that model file |

`required_role` (`crates/forge-server/src/lib.rs`): `/speech/settings` and `/speech/models/*` are admin for every
method. `/speech/transcribe` keeps the default (operator for POST), and `GET /speech` the default (viewer). Each
route gets a row in `crates/forge-server/tests/it/route_policy.rs`.

## Components

| File | Change |
|---|---|
| `crates/forge-engine/src/speech/` (new) | `mod.rs`: `SpeechService` (settings, status, the semaphore and queue, per-user in-flight set, `RateLimiter`, `transcribe(user, wav, lang)`), with the `Transcriber` trait (`WhisperCli` and, for tests, `FakeTranscriber`). `settings.rs`: types, patch, validation, load/save. `catalog.rs`: models. `wav.rs`: pure WAV validation. `whisper.rs`: argv builder, language map, output cleanup. `tempclip.rs`: the private temp clip file with a drop guard and the startup sweep. `runner.rs`: spawn with limits, optional stdin bytes, bounded stderr, timeout. `download.rs`: streaming download with hash behind a `Fetch` trait. |
| `crates/forge-engine/src/process.rs` | `spawn_limited(cmd, Limits {active_processes, memory_bytes, below_normal})`; `spawn` unchanged |
| `crates/forge-engine/src/engine/mod.rs` | `Engine::speech()` (created lazily; nothing loads at start) |
| `crates/forge-engine/tests/it/layering.rs` | `speech` imports only `types`, `util`, `process` |
| `crates/forge-server/src/speech_api.rs` (new) | the routes above; the body limit layer on `/speech/transcribe` |
| `crates/forge-server/src/lib.rs` | merge `speech_api::routes()`; `required_role` rows |
| `ui/src/api/types/speech.ts`, API client | types and calls |
| `ui/src/util/speechAudio.ts` (new, pure) | RMS gate, silence trim, resampling to 16 kHz, WAV encoding, `isAllSilence` |
| `ui/src/util/pageSpeech.ts` | engine-aware `SpeechCaps`/`unsupportedReason`, `transcribing`, `onTranscribing`, `finishMs`, consent per engine (old format read), engine choice storage and default |
| `ui/src/state/localRecogniser.ts` (new) | `getUserMedia`, worklet, level gate, `fetch` with `AbortController`; implements the recogniser contract |
| `ui/src/state/usePageSpeech.ts` | loads `GET /api/speech`, builds the chosen engine, exposes the choice |
| `ui/src/components/PageSpeechBar.tsx` | consent text per engine; the "Transcribing… (microphone off)" state |
| `ui/src/components/PageView.tsx` | drawer: the engine choice and status |
| `ui/src/components/SpeechSettingsDialog.tsx` (new), `UserMenu.tsx` | the admin dialog and its menu entry |
| `ui/src/pages-runtime/host.ts`, `runtime.tsx` | accept `engine: "local"` and `transcribing`; `<Dictate>` shows it |

## Tests

No test downloads a model or needs `whisper-cli`, a microphone or the network.

- **forge-engine unit tests** (`speech/tests.rs`):
  - `wav`: accepts 16 kHz mono s16; rejects stereo, 44.1 kHz, 8-bit, float, truncated `data`, sizes that don't
    match the header, < 0.3 s, > 120 s.
  - `whisper`: argv has `-f -`, `-ng` unless `gpu`, threads clamped, `-l auto` without a tag, `en-US` → `en`,
    unknown language and `.en` model with `de` rejected, **never an output-file flag**. Output cleanup removes
    `[BLANK_AUDIO]` and similar markers, cuts at 2 000 chars, and turns empty output into `""`.
  - `settings`: patch validation and bounds, unknown model rejected, a missing or corrupt file falls back to the
    defaults.
  - `catalog`: names unique, sizes and hashes well formed, URLs on the pinned host only.
  - `download` with a fake `Fetch`: a good hash renames the file; a bad hash or an oversize body deletes the
    `.part` file and keeps no model.
- **Integration** (`crates/forge-engine/tests/it/speech.rs`), with fake engine commands built from the platform
  shell (a `.cmd` script on Windows, `sh` elsewhere, in the test's own temp folder):
  - success: the clip file is read and stdout becomes the text; the file is gone afterwards;
  - non-zero exit → engine error without stderr in the message;
  - a hanging engine is killed at the timeout and its PID is gone;
  - a cancelled request kills the child;
  - on Windows, a child that tries to start another process fails (`ActiveProcessLimit`).
  - Queue with `FakeTranscriber` and a gate: one at a time, a queue of 2, the third gets busy, one in flight per
    user, the rate limit.
  - Nothing is written: the data dir listing is unchanged after a transcription, apart from `settings.json`
    written before the test.
- **forge-server** (`tests/it/speech.rs`, fake transcriber): status codes for bad type, size and WAV; disabled →
  `503`; success; error bodies don't contain bytes from the request; `GET /api/speech` contains no paths.
  Rows in `tests/it/route_policy.rs` for all six routes.
- **UI** (`node --test`):
  - `speechAudio.test.ts`: the WAV header bytes, resampling 48 kHz → 16 kHz (length and a sine's frequency kept),
    silence trim, an all-silent clip → nothing to send, clipping of out-of-range samples.
  - `pageSpeech.test.ts`, extended: local engine with a fake recogniser goes `listening` → `transcribing` → one
    final text → one `speech.end`. Blur and a hidden tab while transcribing don't cancel, navigation does (abort
    called). `finishMs` is used. Consent is per engine and the old consent format still reads. The engine default
    and choice work, and Firefox with no local engine gets the setup hint. Each HTTP error maps to its end
    reason.
  - `pagesRuntime.test.ts`: `engine: "local"` and `transcribing` accepted; unknown values still rejected.
  - Source guard: `localRecogniser.ts` uses no `localStorage`, `indexedDB`, `caches` or `MediaRecorder`, and stops
    the tracks.
- **Manual:** Firefox and Chrome on localhost with a real `whisper-cli` and `small-q5_1`: hold, toggle, Stop, Esc,
  switching windows while transcribing, the settings dialog (download, Test, GPU off), and Firefox without setup
  showing the hint. Step 1 measures the latency for 2, 10 and 30 s clips with base, small and turbo on CPU.

## Docs to update

- New `docs/speech.md`: setup (the binary step with the pinned version and hash, the firewall rule, the model
  download), the settings, privacy (what goes where, what is never stored or logged), limits, the measured
  latency, and troubleshooting.
- `docs/pages.md` "Dictation": engines, Firefox, the `transcribing` state, `engine: "local"`.
- `docs/projects-api.md`: the six routes.
- `docs/design/page-speech.md`: replace the "Phase 2 sketch" with a link to this file.
- `ARCHITECTURE.md` (the `speech` module, the flow); `AGENTS.md` (where `speech/` lives, its layering rule);
  `README.md` (the feature line: private dictation, works in Firefox).
- `crates/forge-engine/src/prime_prompt.md` and the `create_page` description only if their dictation wording
  says "browser only" (to be checked).

## Build order (after approval, one commit each)

1. Check whisper.cpp: file input (stdin does not work), flags, and timings on the host. Pin the release version, its hash and the
   model hashes.
2. `process::spawn_limited` with its tests.
3. `speech/` in forge-engine (pure parts, runner, service, download) with its tests.
4. `speech_api.rs`, `required_role`, route policy rows, server tests.
5. UI pure parts (`speechAudio.ts`, `pageSpeech.ts` changes, the runtime) with their tests.
6. UI wiring (`localRecogniser.ts`, `usePageSpeech`, the bar, the drawer, the admin dialog), with screenshots of
   the bar and the dialog.
7. Docs.

## Not doing

- Streaming or interim text from the local engine (it would need a different engine and a long-lived worker).
- Forge downloading or updating the engine binary; Vosk, faster-whisper or sherpa-onnx support (the `Transcriber`
  trait leaves room for them).
- AppContainer or restricted-token sandboxing; zeroing or locking audio memory.
- Storing audio or transcripts anywhere, including to "improve" anything.
- Dictation for share-link viewers, signed-out users or viewers.
- Speech for anything other than pages (chat input could reuse the route later).

## Open questions

1. **Default model:** `small-q5_1` (better, ~1.5-3 s per clip on CPU) or `base-q5_1` (~0.5-1 s, weaker,
   especially outside English)? The proposal is small, revisited after the step 1 measurements.
2. **Consent and engine choice per browser** (`localStorage`, as in phase 1) or stored on the server per user, so
   they follow the user across browsers? The proposal keeps `localStorage`.
3. **Default when both engines work** (Chrome/Edge with local set up): local, the private one, as proposed, or
   keep the browser engine with its interim text?
4. **GPU:** offer the switch at all, given the GPU's instability, or leave GPU support out of the UI and docs for
   now?
