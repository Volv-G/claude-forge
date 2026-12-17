# Local dictation (speech-to-text on the Forge machine)

Pages can take voice input (`<Dictate>`, `useSpeech()`, see [pages.md](pages.md#dictation)). Besides the browser's own
speech recognition, Forge can run a **local engine**: the Forge UI records a short clip after the user's click, posts
it to this Forge server, and a [whisper.cpp](https://github.com/ggml-org/whisper.cpp) program on the same machine turns
it into text. **No audio leaves the machine**, and it works in Firefox, which has no speech recognition of its own.
Design and reasons: [design/page-speech-local.md](design/page-speech-local.md).

The engine is off until an admin sets it up (below). A page can't tell which engine ran and only ever receives text.

## Setup (admin)

1. **The engine program.** The standard setup installs it: `deploy\install-service.ps1` runs
   `deploy\install-speech-engine.ps1` (skip it with `-NoSpeechEngine`; run it alone to install or repair later). It
   downloads `whisper-bin-x64.zip` from the whisper.cpp release **v1.9.2**
   (`https://github.com/ggml-org/whisper.cpp/releases/download/v1.9.2/whisper-bin-x64.zip`, 8194445 bytes), checks the
   size and the SHA-256 `49dcc16de826f20bd53d44f947a1ae49dfa81f86cad67a64d80820cb192d674a` **before** unzipping (on a
   mismatch it deletes the download and stops with a clear message), copies only `whisper-cli.exe` and the DLLs it
   needs (`whisper.dll`, `ggml*.dll`, `SDL2.dll`) into `<data-dir>\speech\bin\`, checks that `whisper-cli --help`
   starts and writes `engine-version.txt`; with that version already there it does nothing. The pinned version, URL,
   size and hash live in one place, `deploy\speech-engine.json` (a test keeps this page in step with it). The service
   account gets read and execute only on that folder. Forge never downloads or updates this program itself, because it
   is code that runs as the Forge service account. (Another folder works too: give its path in the settings. To
   install by hand, do the same steps yourself.) Forge checks that the file exists and starts (`whisper-cli --help`,
   5 s). This is the CPU build; CUDA and Vulkan builds exist but are not recommended (see *GPU*).
2. **Optional defence in depth: no network for the engine.** `whisper-cli` has no network code; as a belt and braces
   the same script adds an outbound-block Windows Firewall rule for it ("Forge speech engine: no network", idempotent)
   when it runs elevated, and says so when it skips it. By hand (elevated; Forge can't check the rule):

   ```powershell
   New-NetFirewallRule -DisplayName "Forge speech engine: no network" -Direction Outbound -Action Block `
     -Program "<data-dir>\speech\bin\whisper-cli.exe"
   ```
3. **Settings.** Sign in as an admin, open the account menu → **Dictation settings…**:
   * **Enable local dictation.**
   * **Model.** *Download model* fetches it from the pinned Hugging Face URL of the catalogue, checks the size and
     SHA-256 and only then puts it in place (`<data-dir>\speech\models\`); a failed or mismatching download leaves no
     file. Copying the `.bin` into that folder by hand works too: it is checked once. Only catalogue models are ever
     fetched.
   * **Threads** (default 4; at most 8 and half the logical cores). The engine runs at below-normal priority, so agents
     and builds keep the machine.
   * **Test** records 3 s from your microphone and shows the text.

The status shows what is missing (`no_binary`, `binary_fails`, `no_model`, `bad_model`).

### Models

| Name | Size | Notes |
|---|---|---|
| `small-q5_1` (default) | 190 MB | multilingual, good accuracy; ~1.5-3 s per clip on a modern 8-core CPU (estimate) |
| `base-q5_1` | 60 MB | faster, weaker, especially outside English |
| `small.en-q5_1` | 190 MB | English only, a bit better in English |
| `large-v3-turbo-q5_0` | 574 MB | best; slow on a CPU (timeout factor 4x), meant for a GPU build |

Models are MIT licensed (Whisper weights, whisper.cpp). The latencies are estimates from upstream reports; **they have
not been measured on this machine yet**, and neither has the pinned `whisper-cli` been checked end to end with a real
microphone (see *Verification still open*).

### GPU

Off by default: Forge always passes `-ng`. *Use the GPU* only drops that flag and needs a CUDA or Vulkan build of
whisper.cpp in the binary folder. It can be unstable under load; the CPU is recommended.

## What happens to the audio

* **Recording.** After a click, the Forge UI (its own origin; the page never gets the microphone) opens the microphone
  and keeps the samples in memory. When you release, press Stop or Esc, or a limit is reached, the microphone is turned
  off first, then the clip is trimmed of silence, resampled to 16 kHz mono 16-bit and posted. An all-silent recording is
  not sent. Nothing goes to `localStorage`, IndexedDB or the Cache API.
* **Server.** `POST /api/speech/transcribe` reads the body into memory (at most 4 MB, 0.3-120 s), checks the WAV and
  writes it to a **short-lived temp file** in `<data-dir>speech	mp` (random name, created exclusively with a DACL
  for the service account, SYSTEM and Administrators only), which the engine reads with `-f <path>`. The file is
  deleted as soon as the engine ends (success, error, timeout, cancel, panic: a drop guard) and leftovers of a crash
  are swept at startup. (The engine gives no text for `-f -`, WAV on stdin: see *Measurements*.) The engine's argv
  never has an output-file flag (a unit test checks it). The text comes back on stdout.
* **Logs.** One line per clip: the user, the clip length, the model, the time and the outcome. Never the audio, never the
  text. Errors never echo the request body, and the engine's stderr is kept in memory (4 KB) only to pick a short
  known reason ("model file invalid", "engine crashed (exit 3)").
* **Not covered.** The operating system may page process memory to disk; Forge doesn't lock or zero buffers.
* **Who.** Operators and admins (the roles that see the page frame). Share-link viewers aren't signed in and get no
  dictation. The consent ("Dictation records your voice in this tab and sends it to this Forge server, which turns it
  into text on this machine…") is asked once per user and engine and remembered in the browser; *Forget my choice* in the
  page's details drawer undoes it. While recording the bar is red and the tab title has a "● "; while the server works the
  bar is grey ("Transcribing… (microphone off)").

## Limits and isolation

* One transcription at a time, Forge-wide; at most 2 waiting (a third gets `503`, `Retry-After: 2`); one clip per user in
  flight (`409`); 20 transcriptions a minute per user (`429`). Waiting plus running is limited to 90 s; the engine process
  gets `min(60 s, 5 s + 2 x clip length)` (`4 x` for `large-v3-turbo`) and is killed after that (`504`).
* The engine is **one child process per clip**, started through `process.rs` into a Windows Job Object with kill on
  close (cancelling the request kills it), `ActiveProcessLimit = 1` (it can't start other programs), a memory cap (1 GB;
  3 GB for turbo) and below-normal priority. The model is only in memory while a clip is transcribed: there is no
  warm process and no idle timer.
* No AppContainer or restricted token: the engine has no network code, and the optional firewall rule covers the rest.
* Language: the page's `lang` (else the browser language), reduced to its primary subtag (`en-US` is `en`); no tag means
  auto-detect. A language Whisper doesn't know, or non-English with an `.en` model, is a clear `422`.

## Troubleshooting

| Symptom | Cause |
|---|---|
| "Dictation in Firefox needs the local engine…" | the engine is off or not set up: Dictation settings |
| `no_binary` | `whisper-cli.exe` isn't in `<data-dir>\speech\bin\`, the configured path or on PATH |
| `binary_fails` | the program doesn't start (missing DLLs next to it? a CUDA build without CUDA?) |
| `no_model` / `bad_model` | download the model; a damaged file fails its checksum: delete and download again |
| "Local dictation is set up but the model is missing." | same as `no_model`, shown to users |
| "This browser can't record audio for local dictation." | no `getUserMedia` or AudioWorklet, or Forge isn't on HTTPS or localhost |
| 504 "the speech engine timed out" | too few CPU cycles for the model: use `base-q5_1` or more threads |

## Measurements (this host, 2026-12)

`scripts/speech-bench.ps1` speaks three clips with Windows SAPI and runs the installed `whisper-cli` v1.9.2 with
`large-v3-turbo-q5_0`, 4 threads, CPU (`-ng`), `-l en`. Wall time includes loading the model (about 8 s, which
dominates). SAPI speech is clean, so it shows the wall time and that nothing breaks, not a real-voice accuracy gain.

| Clip | stdin (old argv) | `-f file` | `-f file --prompt` |
|---|---|---|---|
| 1.8 s question | empty, 0.4 s | "Is it raining today?" 8.4 s | same, 8.5 s |
| 11.5 s, 3 sentences | empty, 1.2 s | full, punctuated text, 9.0 s | identical text, 8.9 s |
| 30 s, 7 sentences | empty, 2.9 s | full, punctuated text, 9.5 s | identical text, 9.6 s |

Findings: **WAV on stdin gives no text** with v1.9.2 (it warns that `--output-file -` is used without an output
format), which is why Forge now writes the temp file. Forge's real path (`WhisperCli`, ignored test
`real_engine_returns_punctuated_text` in `crates/forge-engine/tests/it/speech.rs`) returns "Hello there. How are you
doing today? I am fine, thanks, and you?" in 9.4 s and leaves the temp folder empty. The prompt costs no measurable
time. It is sent only for English clips of 1.5 s or more (`prompt_for`); the output is dropped when it is just the
prompt echoed back (`is_prompt_leak`). Other languages and `auto` get no prompt (an English prompt would bias them).

Run the real-engine test with `cargo test -p forge-engine --test it real_engine -- --ignored --nocapture`.

Interim words in a browser test ("test", "test blue", "test blue green") come from the **browser** engine
(`SpeechRecognition` with `interimResults`, `usePageSpeech.ts`); the local engine never sends interim results, it
returns one final text per clip.

Ideas, not built: spoken commands ("comma", "new line"), a smaller model option for faster start, a long-lived
`whisper-server` worker (removes the 8 s model load).

## Verification still open

Done in tests (no model, no `whisper-cli`, no microphone): WAV validation, the argv, language mapping, output cleanup,
settings, the catalogue, the checksummed download with a fake fetcher, the runner with fake engine scripts (stdin to
stdout, failure without stderr, timeout, cancel kills the child), the queue and limits with a fake transcriber, the
REST routes and the browser-side audio and session logic.

Checked on the real machine: the engine does not read the WAV from stdin (`-f -`), so the temp file is used; latency for
`turbo` (see *Measurements*). Not done yet: latency for `base` and `small`, and a manual run in Firefox and Chrome.
