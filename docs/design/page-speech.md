# Voice input for interactive pages (dictation)

Status: revised after design review (round 2). Decisions: build phase 1 only; enabling is asked on every page
visit; the author's `lang` wins, else the browser's. Related: [page-uploads.md](page-uploads.md) (the host
protocol this reuses), [../pages.md](../pages.md).

## Problem

A user practises spoken answers in a page: hold a button, speak, the recognised text lands in an answer box, they
edit it and send. Today any microphone use in a page fails with `NotAllowedError`:

- In Forge, `ui/src/components/PageView.tsx` frames the page with `sandbox="allow-scripts allow-forms allow-popups"`
  and no `allow="microphone"`, so the frame has no microphone permission.
- The page document itself is served with `PAGE_CSP` (`crates/forge-server/src/pages_api.rs`):
  `sandbox allow-scripts allow-forms allow-popups; …`. Opened through the share link it is a top-level
  **opaque-origin** document, and browsers don't grant permissions to opaque origins.

That is deliberate: page code is written by agents (and can be steered by whatever text the agent read), and its
share link is open to anyone. The page must not get a microphone. It needs **text**, after the user chose to speak.

## How things work today

- Pages run in an opaque-origin sandbox with no session and no network beyond their own link (`docs/pages.md`,
  "Serving and security").
- For uploads there is a narrow **host protocol** (`docs/design/page-uploads.md`): the page posts
  `{forge: "page-host", v: 1, type, …}` to its parent; the Forge UI checks it (`parsePageMessage` in
  `ui/src/util/pageHost.ts`: source is the iframe it rendered, origin `"null"`, exact shape) and acts with the
  signed-in user's session (`ui/src/state/usePageHost.ts`). The page side is `HostLink` in
  `ui/src/pages-runtime/host.ts`: it waits 3 s for `caps` and otherwise disables the feature with a hint
  (`NO_FORGE_REASON`); `request()` gates on `caps.enabled` (which means uploads) and resolves on the first reply
  with a matching `req`, with a 120 s timeout. The `forge` module (`ui/src/pages-runtime/runtime.tsx`,
  `forgeModule`) exposes `AttachBox`, `useAttachments`, ….
- The iframe only renders for operators (`PageView`, "Viewing this page needs the operator role").

## Options (in preference order)

### 1. Speech bridge in the Forge UI (chosen)

The Forge UI (real origin, signed in, the only party with microphone permission) runs speech recognition and
streams the recognised text, interim and final, to the page over the existing host channel. Pages get
`useSpeech()` and `<Dictate>` in `forge`. The page never sees audio, a `MediaStream` or a device list.

- Pros: no change to the sandbox; one permission prompt for the Forge origin; the host owns the indicator, the
  stop control, limits and consent; same pattern as uploads, so the same checks and tests apply; the engine
  behind the bridge can be swapped (browser now, local later) without changing the page API.
- Cons: only works inside Forge (not on the share link); a page click doesn't carry user intent the host can
  fully trust (handled below, "Trusting a page's Dictate press").

### 2. `allow="microphone"` on the iframe (rejected)

Delegating the microphone with Permissions Policy would let page code call `getUserMedia` / `SpeechRecognition`
itself.

- **Riskier:** page code gets the raw audio stream. Agent-written code (possibly steered by injected text) could
  keep recording after the button is released, record without a visible control, or send audio out in events or
  state (chunked through `emit`). Nothing in Forge could show or limit it: the only indicator would be the
  browser's own tab icon.
- **Fails for opaque origins:** the frame's origin is `null` (sandbox without `allow-same-origin`, which we must
  not add: it would give page code the Forge origin's storage and session). Browsers either refuse permission
  requests from opaque origins or behave inconsistently (prompts that can't be remembered, Firefox refusing
  sandboxed frames).
- **Share link:** the top-level page is sandboxed by CSP, so it is opaque too; there is no parent to delegate from
  and no way to grant it a permission. It would fail exactly as today.

### 3. Local speech-to-text on the Forge machine (later, opt-in backend of option 1)

The host records audio after the user's press (16 kHz mono PCM via `getUserMedia` + `AudioContext`, encoded as
WAV in the host, no new npm dependency), posts it to a Forge endpoint that runs a local model
(whisper.cpp's `whisper-cli`, or faster-whisper) as an external command, and forwards the text to the page.
It sits **behind the same page API**: pages don't know which engine ran.

| | Browser `SpeechRecognition` | Local Whisper (whisper.cpp / faster-whisper) |
|---|---|---|
| Privacy | Chrome sends audio to Google, Edge to Microsoft, Safari to Apple (some newer versions can recognise on device) | Audio goes from the browser to the Forge server only; nothing leaves the machine |
| Quality | Good for common languages; punctuation varies by vendor | `small`/`medium`/`large-v3-turbo` very good, robust to accents; `tiny`/`base` noticeably weaker; can invent text on silence (needs silence trimming / VAD) |
| Latency | Streaming: interim text while speaking, final ~0.5 s after a pause | Final text only, after release: on CPU roughly 1–2 s for 10 s of speech with `base`, several seconds with `small`, slower than real time with `medium`; under 1 s with a GPU |
| CPU / GPU | None on the Forge machine | Heavy bursts on the machine that also runs agents and builds; needs a thread cap and a queue |
| Install size | None | Binary a few MB (whisper.cpp) or a Python env (faster-whisper, hundreds of MB); models ~75 MB (`tiny`) to ~1.5 GB (`medium`, `large-v3-turbo`) and ~3 GB (`large-v3`) |
| Setup | None; HTTPS or localhost required | Admin downloads binary and model, sets the command in Forge settings |
| Languages | Many; one language per session, must be set (`lang`) | ~99, auto-detect or set |
| Browsers | Chrome, Edge, Safari; not Firefox | Any browser with `getUserMedia` (Firefox too) |

## Plan

- **Phase 1 (this task, after approval):** the bridge with the browser engine; `useSpeech`, `<Dictate>`, a
  `dictate` prop on `<Ask>` and `<AttachBox>`; consent, enabling, indicator, limits; a defensive
  `Permissions-Policy` on page documents. No server routes.
- **Phase 2 (separate backlog item, not built here):** the local engine behind the same protocol, enabled by an
  admin setting; the private option and the Firefox path. Sketch below.
- Not planned: streaming interim results from the local engine (chunked decoding), storing audio.

## Design (phase 1)

### Components

| File | Change |
|---|---|
| `ui/src/util/pageSpeech.ts` (new, pure) | Message parsing (`parseSpeechMessage`), replies, `validLang`, the session state machine (`SpeechSession`, with injected recogniser, clock and focus probe), limits, consent storage helpers, `appendDictation(value, text)` |
| `ui/src/state/usePageSpeech.ts` (new) | Wires `SpeechSession` to `window.SpeechRecognition ?? webkitSpeechRecognition`, window `blur` / `visibilitychange`, the frame; returns state for the chrome |
| `ui/src/util/pageHost.ts` | `capsReply(upload, speech)` takes **both** fields (no default for either); `parsePageMessage` routes `speech.*` to `parseSpeechMessage` |
| `ui/src/state/usePageHost.ts` | One `message` listener (unchanged place) hands speech requests to `usePageSpeech`; `announce()` always sends the current upload caps **and** speech caps, so the reload of upload limits (`[limits]` effect) or a speech change (arming, consent) never drops the other field |
| `ui/src/components/PageView.tsx` | The **speech bar** above the iframe (enable prompt, recording indicator, Stop); consent `Modal` (`components/ui/Modal`); explicit `allow="microphone 'none'; camera 'none'"` on the iframe; "Dictation" line in the details drawer (engine, "Forget my choice") |
| `ui/src/pages-runtime/host.ts` | `HostLink.caps` becomes `PageCaps = {upload: UploadCaps, speech: SpeechCaps}`; uploads keep `request()` gated on `caps.upload.enabled`; speech gets its own gate and session map (below) |
| `ui/src/pages-runtime/runtime.tsx` | `useSpeech`, `Dictate`, `dictate` prop on `Ask` / `AttachBox`; `useUploadCaps` reads `caps.upload`; both added to `forgeModule` |
| `crates/forge-server/src/pages_api.rs` | Page document responses get `Permissions-Policy: microphone=(), camera=(), geolocation=()` (defence in depth); the `create_page` tool description mentions `Dictate` / `useSpeech` |

### Page API (for page authors)

```tsx
import { Dictate, useSpeech } from "forge";

export default function Page() {
  const [answer, setAnswer] = React.useState("");
  return (
    <div>
      <textarea value={answer} onChange={(e) => setAnswer(e.target.value)} />
      {/* Hold to talk; recognised text is appended to `answer`, which stays editable. */}
      <Dictate value={answer} onChange={setAnswer} mode="hold" lang="en-US" />
    </div>
  );
}
```

- `<Dictate value onChange mode?="hold"|"toggle" lang? label? maxSeconds?>`: a mic button. `hold` (default) =
  push-to-talk (pointer down starts, up/leave/cancel stops; Space/Enter held on the focused button too; Esc
  stops); `toggle` = click to start, click to stop. Final text is appended to `value` with `appendDictation`
  (adds a space when needed, never touches what the user typed) and passed to `onChange`; interim text is shown
  greyed **under the button**, not inside the box, so the user's edits never race the recogniser. Disabled, with
  the `reason` as a hint, when dictation isn't available. After a `denied` from enabling in hold mode it shows
  "Dictation enabled: press and hold again".
- `useSpeech({lang?, mode? = "hold", interim? = true, maxSeconds? = 60, onFinal?(text)})` →
  `{enabled, reason?, engine, listening, state, interim, error?, start(), stop()}` for custom UI.
  `start()` resolves when listening begins and rejects with the end reason's message.
- `<Ask dictate>` / `<AttachBox dictate>` (`dictate` = `true` or `{lang, mode}`) add a `<Dictate>` bound to their
  text box.
- **Language:** the author's `lang` when given, else the browser's `navigator.language` (in the host).
- Without Forge (share link, a parent that doesn't answer): `enabled: false`, reason "Dictation needs Forge: open
  this page in Forge while signed in."

### Host ↔ page protocol (extends `page-host` v1)

Version stays 1: new types are additive; the runtime and the host ship in the same binary. All checks of
`parsePageMessage` apply (source is the iframe `PageView` rendered, origin `"null"`, tag, version, exact shape,
`req` 1–64 chars).

Page → host:

- `speech.start {req, mode: "hold" | "toggle", lang?, interim, max_ms}`: `lang` must match
  `^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8}){0,3}$`; `max_ms` clamped to 1 s – 120 s.
- `speech.stop {req}`: ends that session (no-op when not current).

Host → page:

- `caps {upload, speech}`: **always both fields**, `speech = {enabled, reason?, engine: "browser", armed}`. Sent
  on `hello`, on every iframe load, after every upload or remove (limits reload) and whenever speech availability,
  consent or arming changes.
- `speech.state {req, state: "waiting" | "listening"}`: `waiting` = the host shows the enable/consent prompt.
- `speech.text {req, seq, final, text}`: `text` ≤ 2 000 chars, plain string; an interim replaces the previous
  interim, a final is appended and clears the interim. `seq` increases per session.
- `speech.end {req, reason: "user" | "released" | "silence" | "max" | "blur" | "navigate" | "denied" |
  "unsupported" | "busy" | "rate" | "error", error?}`: the session is over; the host sends exactly one.

### Page side: `HostLink` speech path

Speech does not use `request()` (that one gates on uploads, resolves on the first reply and times out after
120 s):

- **Gate:** `speechStart` rejects unless `caps.speech.enabled`. Uploads stay gated on `caps.upload.enabled` only;
  each feature can be off while the other is on.
- **Sessions:** a `Map<req, SpeechListener>` of `{onState, onText, onEnd}`. `onMessage` routes `speech.state` /
  `speech.text` to the listener of their `req` (unknown `req`: ignored), and `speech.end` calls `onEnd` once and
  removes the entry. Later messages for that `req` are dropped.
- **Missing reply:** if no `speech.state` arrives within 3 s of `speech.start`, the link ends the session itself
  with `error` ("Forge did not answer"). There is no other timeout: the host's own limits end every session.
- `acceptHostMessage` parses `caps` as `{upload, speech}` (a missing or malformed `speech` disables speech with
  `NO_FORGE_REASON`, not uploads) and the three `speech.*` replies with exact shapes.

### Trusting a page's `<Dictate>` press

The host cannot know that a `speech.start` comes from a real press of a real button: any page script can post it.
So the host never starts listening on a page message alone:

1. **Consent per engine, per user, remembered.** The first time ever, a Forge `Modal` (not page-controlled) says
   plainly: "Dictation uses your browser's speech recognition. In Chrome and Edge your audio is sent to Google or
   Microsoft to be recognised. Forge never stores audio; the page only receives the text." Buttons: *Allow*
   (remembered) / *Not now*. Stored in `localStorage` as `forge.speech.consent.<user>` = `{browser: true}`
   (`<user>` = the signed-in name, `local` when auth is off). "Forget my choice" in the page drawer clears it.
2. **Enabling per page visit, in Forge chrome.** The first `speech.start` of each iframe load answers
   `speech.state waiting` and shows the speech bar above the frame: "*<page title>* wants to use dictation.
   [Enable dictation] [No]" (after the consent modal, if consent is missing). Only a click on that host button
   arms the load (`armed: true` in caps). Then:
   - *No*: the pending session ends with `denied`.
   - *Enable* in **toggle** mode: that click (or *Allow* in the consent modal, when it is the last step) is a
     gesture in Forge chrome that plainly means "start", so the pending session starts at once (`listening`).
   - *Enable* in **hold** mode: the button is no longer held, so the pending session ends with `denied`; the
     page asks the user to press and hold again.
   Arming ends on iframe reload, navigation away from the page and after 30 minutes.
3. **A recent gesture for each later start.** While armed, a `speech.start` is honoured only when
   `navigator.userActivation.isActive` is true in the host (a click or key in the child frame activates its
   ancestors). Where `userActivation` is missing (older Safari) the host relies on rule 2 and the indicator.
   This check is **weak**: activation lasts a few seconds after *any* click in the frame, so a page can start
   listening right after an unrelated click such as "Next question". It only rules out starts with no recent
   user interaction at all.
4. **The indicator is the host's.** While listening, the speech bar turns red: "● Listening · dictating into
   *<page title>* · [Stop] (Esc)", and the tab title gets a "● " prefix. The page can't hide or style it.
   Esc anywhere in Forge chrome stops; Esc inside the frame is the page's job (`<Dictate>` handles it).

What bounds a misbehaving page: the user consented and enabled dictation on this page themselves in Forge
chrome; listening needs some recent interaction with the page; Forge's red bar and Stop are always visible while
it listens; and the length, silence and rate limits below cap every session. The page only ever gets text.

### Limits and auto-stop

- One session at a time per Forge tab; a second `speech.start` ends with `busy`.
- Session length: `max_ms` (default 60 s, cap 120 s) → `max`.
- Silence: no result for 8 s → `silence` (the browser engine also ends on its own; in `hold` mode it is restarted
  at most once per session while the button is held, within `max_ms`).
- **Focus:** on window `blur` the host waits one tick (`setTimeout 0`) and stops with `blur` only when
  `!document.hasFocus()`. Focus moving into our own page frame (a press on `<Dictate>` does exactly that;
  `document.activeElement === frame`, `hasFocus()` stays true) does not stop. `visibilitychange` to hidden
  stops at once.
- `PageView` unmount (navigation) and iframe reload → `navigate`.
- Rate: at most 20 starts per minute and 15 minutes of listening per page load; beyond that `rate`, and
  re-enabling is required.
- No listening without a held button or an active toggle; nothing starts on load.

### Who gets dictation

- Only the Forge UI touches the microphone (`SpeechRecognition` in the host; no `getUserMedia` in phase 1).
- Only operators see the iframe (unchanged), so only they can dictate.
- Each `PageView` serves only the frame it rendered: a page of another project, or another page, can't reach
  it. Text goes only to that frame's `contentWindow`.
- Share-link viewers (top-level, no parent) and pages framed elsewhere get `enabled: false` with the hint.
- Known limit (as for uploads): a page can navigate its own frame to another sandboxed document. That reload ends
  the session and disarms the load, so the new document has to be enabled again.

### Browsers

| Browser | Phase 1 |
|---|---|
| Chrome (desktop, Android) | Works (`webkitSpeechRecognition`/`SpeechRecognition`); audio to Google unless on-device recognition is available |
| Edge | Works; audio to Microsoft |
| Safari macOS / iOS | `webkitSpeechRecognition`; needs Siri/Dictation enabled in the OS; audio to Apple or on device |
| Other iOS browsers | Use WebKit; availability varies, feature-detected |
| Firefox | No `SpeechRecognition`: disabled with "Dictation isn't available in Firefox" (phase 2 gives it the local engine) |
| Any, over plain HTTP on a LAN address | No microphone in insecure contexts: disabled with "Dictation needs Forge over HTTPS or localhost" |

Mobile: hold mode uses pointer events with `touch-action: none`, no text selection and no context menu on long
press; the speech bar stays visible in the phone layout of `PageView` (above the frame, not in the drawer).

### Privacy summary

Plain words in the consent modal and in `docs/pages.md`: browser engines usually send audio to the vendor; Forge
stores no audio (phase 1 never has it; phase 2 deletes it right after transcription); pages get text only; the
local engine (phase 2) is the private option.

## Phase 2 sketch (separate backlog item)

- Setting (admin): `speech.local = {command, args, model, threads, max_concurrent = 1}`; no new crate.
- `GET /api/speech` → `{local: {available, model, languages?}}` (viewer+).
- `POST /api/speech/transcribe?lang=` raw `audio/wav` (16 kHz mono, ≤ 4 MB / 120 s) → `{text, duration_ms}`
  (operator; 20 per minute per user; one running per user, queue of `max_concurrent`; `413`/`415`/`429`/`503`).
  The audio goes to a unique temp folder, the command runs through `process.rs` with a timeout, the folder is
  deleted afterwards. Rows in `crates/forge-server/tests/it/route_policy.rs`; tests with a fake transcriber
  command.
- Host: engine choice in the drawer when both are available (consent per engine; local needs none beyond the
  browser's mic prompt); `caps.speech.engine: "local"`; `speech.text` final only.

## Tests (phase 1)

- `ui/tests/pageSpeech.test.ts` (`node --test`, pure):
  - `parseSpeechMessage`: wrong source, wrong origin, wrong tag/version, bad `req`, bad `mode`, bad `lang`,
    `max_ms` clamping, unknown types ignored.
  - `SpeechSession` with a fake recogniser, clock and focus probe: no start without consent; the first start of
    a load waits for enabling; *No* → `denied`; *Enable* in toggle mode starts the pending session; *Enable* in
    hold mode ends it with `denied` and arms; no start without user activation; `busy`; `max`; `silence`;
    **focus moves into the frame does not stop**; **focus leaves the window stops** (`blur`); hidden tab stops;
    `navigate` on reload/unmount and disarm; rate limits; exactly one `speech.end` per session; interim/final
    sequence and `seq`; text cut at 2 000 chars.
  - Consent storage keyed by user; "forget".
  - `appendDictation`: spacing, empty value, trailing newline, never rewrites existing text.
- `ui/tests/pageHost.test.ts`: `capsReply` always carries `upload` and `speech`; an upload-limits change and a
  speech change each resend caps with both fields intact.
- `ui/tests/pagesRuntime.test.ts`: `acceptHostMessage` for `caps {upload, speech}` (missing `speech` disables
  speech only) and `speech.*`; `HostLink`: speech gated on `caps.speech.enabled` while uploads stay gated on
  `caps.upload.enabled` (each on with the other off); session listener gets many `state`/`text` messages and
  one `end`, then drops later ones; unknown `req` ignored; no `speech.state` within 3 s → `error`; no parent →
  disabled with the hint.
- Source guard: the `PageView` iframe sandbox has no `allow-same-origin` and its `allow` grants no microphone.
- `crates/forge-server/src/pages_tests.rs`: the page HTML response carries the `Permissions-Policy` header;
  `PAGE_CSP` unchanged.
- No route changes, so `crates/forge-server/tests/it/route_policy.rs` is untouched.
  `crates/forge-server/tests/it/mcp_surfaces.rs` only checks that tool descriptions are strings, so the new
  `create_page` text needs no change there.
- Manual: Chrome and Edge on localhost (hold, toggle, enable flow in both modes, Stop, Esc, switching windows,
  share link disabled), Firefox disabled.

## Docs to update

- `docs/pages.md`: new section "Dictation" (API, who can use it, consent and enabling, privacy, browsers,
  limits) and the protocol additions (`caps {upload, speech}`, `speech.*`); "Serving and security" for the
  `Permissions-Policy` header.
- `crates/forge-engine/src/prime_prompt.md` (Pages section) and the `create_page` tool description in
  `crates/forge-server/src/pages_api.rs`: `<Dictate value onChange>`, `useSpeech`, `<Ask dictate>`; "Forge only;
  the page gets text, never audio".
- `docs/design/page-uploads.md`: note that `caps` now also carries `speech`.
- `README.md` pages feature line; `ARCHITECTURE.md` if it lists the page host modules.

## Not doing

- No microphone, audio or stream for page code; no `allow-same-origin`, no `allow="microphone"`.
- No dictation on share links or for signed-out viewers.
- No always-on or wake-word listening; no audio storage; no server routes in phase 1.
- No local engine in this task (phase 2 is its own backlog item).
- No remembering "enabled" per page across visits.
- No speech output (text-to-speech).

## Open questions

None left: phase 1 only, enabling per page visit, and the author's `lang` with the browser's as fallback were
agreed in review.
