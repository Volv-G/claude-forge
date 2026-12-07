# Screenshots and throwaway app instances for agents

Status: design, round 2.

Scope:

- `forge-engine`: a headless-browser capture module (browser discovery, a minimal DevTools-protocol client, the origin
  policy over every target, size limits), a screenshot store (artifacts per run, chat and project) and an app-instance
  manager (the project setting `app`, ports, child processes, readiness, logs, lifetimes);
- `forge-server`: short-lived capture tokens, the capture marker guard, the REST routes, the MCP tools on the three MCP
  surfaces, image content blocks in MCP results;
- `forge-app`: CLI options (browser path, app port range), shutdown hook;
- `ui/`: screenshots in transcripts and the run view, pins of screenshots, the `app` project setting, instance list and logs;
- `scripts/screenshots.ps1`: captures through the new REST route instead of its own DevTools code;
- the docs (README feature tour, AGENTS.md, `docs/projects-api.md`, `docs/screenshots.md`, ARCHITECTURE.md, CONTRIBUTING.md).

The scope agreed with the user is binding and repeated here because the whole security design rests on it: **the
screenshot tool captures only (1) routes of this Forge, rendered as the caller's identity and role, and (2) paths of a
throwaway app instance that this Forge started (part B).** No arbitrary URLs, no external hosts, no `file://`, no other
file access.

**Round 2 changes** (review of round 1, points 1-6 and the open questions):

| point | where |
|---|---|
| 1. Interception covered only the page target (OOPIFs, workers, service workers); open mode made escaped requests admin | 3.4 (auto-attach on every target, service workers off, the capture marker), 4.3, 5.1, 9, 10 |
| 2. The read-only check sat after `guard`'s early return; capture tokens on non-/api routes | 5.1, 9 |
| 3. Forge as its own app downloaded the embedding model; `FORGE_*` rules too strict; stale builds | 6.1, 6.3, 9, 8.2 |
| 4. `app_start` and `screenshot` could block an MCP call for minutes | 4.3, 5.4, 6.1, 6.4 |
| 5. What the model sees is downscaled to ~1568 px / ~1.15 MP | 3.2, 4.1, 4.3, 5.4, 11, 12 (step 5) |
| 6a. Per-turn quota needs the turn | 4.4 |
| 6b. Leftover profile dirs after a crash | 4.2, 4.4 |
| 6c. README seeding can't go through fake-claude | 8.2 |
| 6d. Default port range inside Linux's ephemeral range | 6.2 |
| Open questions 1-4 | answered; section 13 records the answers |

## 1. Problem

Agents change UIs but can't look at them. A coder that edits `ui/` verifies with typecheck and unit tests only; a
reviewer reads the diff of a CSS change and guesses what it looks like; Prime can't show the user "this is the page I
mean". The only screenshot path today is `scripts/screenshots.ps1`, which a human runs by hand: it starts a throwaway
Forge, seeds it, and drives headless Edge over the DevTools protocol from PowerShell to crop README images.

We want two agent capabilities that generalise that script:

- **A. `screenshot`**: an MCP tool (Prime, overseer, workers) and a REST route that render a Forge route or a path of an
  app instance in headless Edge/Chrome and return the PNG, both to the agent (as an image it can see) and as a stored
  artifact the user can view, link and pin.
- **B. App instances**: start a temporary instance of the project's app (defined per project, like the toolchain), on a
  free loopback port, wait until it is ready, hand back its id and URL, and stop it reliably.

And **C**: the screenshot script uses A instead of its own DevTools code, and the docs say when agents should take
screenshots.

## 2. What exists and constrains the design

- **`scripts/screenshots.ps1`** (708 lines). `Start-Browser` launches Edge with `--headless=new --remote-debugging-port=<Port+1>
  --user-data-dir=<dir>`, finds the page target on `/json/list`, opens a `ClientWebSocket` and speaks CDP
  (`Send-Cdp`/`Receive-Cdp`). `Open-Page` sets `Emulation.setDeviceMetricsOverride`, navigates via `about:blank`, polls
  `document.querySelector(waitFor)` and sleeps `settleMs`. `Save-Shot` computes the union box of the elements matching a
  selector with `Runtime.evaluate`, clips with padding and `maxHeight`, calls `Page.captureScreenshot` with
  `captureBeyondViewport`, warns at 400 KB. `Set-Mark` tags the element whose text starts with a string;
  `Save-GraphShot` injects a style that hides `.side-pane`, renders at device scale 2 and crops to graph nodes. Three
  shots click or scroll first (minimize the question dialog, the backlog's Graph toggle, scrolling the transcript into
  view). The demo Forge runs without users (open mode). `Start-Forge` clears the caller's `FORGE_*` variables, sets
  `FORGE_DEMO_STATE` for the fake CLI, and points `FORGE_KNOWLEDGE_MODEL_DIR` at a path below a file so the embedding
  model can't be downloaded (lines 137-141).
- **`process.rs`**: `command()` (no console window, own process group on Unix), `spawn()` returns a `KillGroup`
  (Windows: started suspended, assigned to a job object with `KILL_ON_JOB_CLOSE`, resumed; `kill()` terminates the job,
  falling back to `taskkill /PID <pid> /T /F`), `pump_lines`, `which`, `shell_prefix` (the bash prefix for commands).
  Every child we start below goes through `spawn()`; nothing is ever killed by image name.
- **Dependencies.** No WebSocket crate in the tree (no `tungstenite`; axum is built without `ws`). The engine has
  `base64`, `sha2`, `rand`, `tokio`, `ureq`, `serde_json`. `image`/`png` appear in `Cargo.lock` only transitively.
- **Auth** (`forge-server/src/auth.rs`): `Auth::identify` yields a `Principal { username, role, method }` from a session
  cookie, Basic credentials or a personal API token (`forge_pat_…`); with no users configured every local request is
  `local`/admin (`AuthMethod::Open`, lines 741-745). `guard` in `lib.rs` computes the identity, then returns early
  without any check when `required_role` is `None` (`/health`, `/auth/me`, `/auth/login`, `/auth/logout`), else
  enforces the role (GET = viewer, writes = operator, library/pipeline writes and `/users` = admin) and CSRF for
  cookie sessions. The MCP endpoints (`/mcp/{project}`, `/mcp/overseer`, `/mcp-human`), the webhooks and `/p/` pages
  are outside `/api` and use their own credentials (chat token, execution token, trigger secret, page secret).
  Agents have **no user identity**; runs don't record which user started them. `ServerOptions::prime_role` is the role
  a user needs to talk to Prime and the overseer.
- **Interactive pages** (`pages_api.rs`, UI `PageView.tsx`) render in a sandboxed iframe with an opaque origin and the
  CSP `PAGE_CSP` (`connect-src 'self'`). Current Chromium isolates sandboxed iframes into their own process: an
  out-of-process iframe is a separate DevTools target.
- **MCP results** (`mcp/rpc.rs` `handle`): every `tools/call` result becomes one `{"type":"text"}` content block; there
  is no way to return an image yet. Tool sets are `ToolSet`s combined into a `Surface` (`human_surface` in
  `mcp/human.rs`); `mcp_surfaces.rs` pins the exact tool names per endpoint. The Claude Code runtime's
  `tool_result_text` already renders an image block as `[image]`, so no base64 reaches transcripts.
- **Images in chats** (`chat/images.rs`, `ChatManager::image_path` → `<chat dir>/images/<uuid>.<ext>`, served by
  `GET /api/projects/{id}/chat/images/{file}` and the overseer twin) and `ChatImage` in user messages: a precedent for
  storing and serving PNGs per scope, with `sniff_image` and `valid_image_file`.
- **Transcripts**: `LogBody` (`model.rs`; UI `api/types/runs.ts`) is shared by run logs and chat transcripts, rendered
  by `components/chat/Transcript.tsx` and `components/LogView.tsx`.
- **Pins** (`pins.rs` `PinTarget`, `pin_resolve.rs`): typed targets (run, execution, log entry, page, note, file, …),
  scoped to a project or the overseer.
- **Project settings** follow the `toolchain` pattern (`toolchain.rs`, a leaf: a serde struct with
  `skip_serializing_if = is_default`, `validate`, `apply_patch`, stored on `Project`, patched through
  `PATCH /api/projects/{id}`, templates rendered with `forge_pipeline::template`).
- **Knowledge model** (`knowledge/model.rs:15`): the embedding model lives in `FORGE_KNOWLEDGE_MODEL_DIR` or
  `<data>/models`, and `start_model` downloads it there on first use. A fresh `forge serve` therefore downloads it
  unless that variable points somewhere it can't write.
- **Variables Forge sets for its children**: `FORGE_RUN_ID`, `FORGE_EXECUTION_ID`, `FORGE_PROJECT`, `FORGE_WORKSPACE`,
  `FORGE_WORKTREE`, `FORGE_WORKTREE_PATH`, `FORGE_WORKDIR`, `FORGE_OUTPUTS_DIR`, `FORGE_TOOLCHAIN`, `FORGE_CMD_*`,
  `FORGE_GRANT`, `FORGE_PARSE_FILE`; Forge's own settings come from `FORGE_DATA_DIR`, `FORGE_PORT`, `FORGE_CLAUDE_BIN`,
  `FORGE_REQUIRE_AUTH`, `FORGE_DEPLOY_TARGET_DIR`, `FORGE_USAGE_LIMIT_BACKOFF`, `FORGE_MODEL_ADVISOR`, ….
- **Per-run temp**: `Engine::tmp_dir(run)` is `runs/<id>/review-tmp`; `Store::run_dir(run)` is `runs/<id>`.
- **Engine config**: adding fields to `EngineConfig` breaks every literal in the tests; usage limits added a setter
  instead (`UsageHold::set_backoff`). We do the same.
- **Layering** (`forge-engine/tests/layering.rs`): `types`/`util`/`process`/`toolchain` are leaves; the stores don't
  import `engine`, `chat`, `overseer`, `triggers`.

## 3. Options and decisions

### 3.1 Driving the browser: Rust or a helper

| option | for | against |
|---|---|---|
| a. Rust + `tokio-tungstenite` | mature client | new dependency tree (`tungstenite`, `sha1`, `http`, `httparse`, `utf-8`, `data-encoding`, `bytes`) for one loopback connection |
| b. Rust + a minimal in-house WebSocket codec | no dependency; the same codec runs the fake DevTools server in tests | ~250 lines to own |
| c. Bundled helper (Node/PowerShell script) | the script's code exists | Node isn't a Forge requirement; PowerShell is Windows-only; another process and protocol to supervise; no unit tests in Rust |
| d. `--remote-debugging-pipe` (CDP over fds 3/4, no WebSocket) | no WebSocket at all | passing extra inherited handles on Windows needs CRT `lpReserved2` tricks std doesn't offer |

**Decision: b.** The DevTools endpoint is `ws://127.0.0.1:<port>/devtools/browser/<id>`: plain TCP on loopback, no
TLS, no extensions, one connection, text frames. The codec (`screenshot/ws.rs`) implements the client handshake
(random `Sec-WebSocket-Key`, verifying `Sec-WebSocket-Accept` with a 30-line SHA-1 in the same file), masked client
frames, fragmented and large (64-bit length) server frames, ping → pong, close. A server half (accept handshake,
unmasked frames) exists for the test fake only. Frame size cap 64 MB (a 2× screenshot in base64 is a few MB).

### 3.2 Downscaling, and what the model sees

No image crate: the browser does it. `Page.captureScreenshot` takes `clip.scale`; Forge recaptures at a lower scale
(`scale × sqrt(limit / actual) × 0.9`, at most 3 retries, floor 0.25) until the image fits. PNG width/height come from
the IHDR chunk (no decoding). PNG is kept.

Two limits apply, for two consumers:

- **The stored artifact** (what users view, link and pin): ≤ 400 KB and ≤ 4096 px on the long side.
- **The agent's copy** (the MCP image block): the model sees images downscaled to about 1568 px on the long side and
  about 1.15 megapixels, so a bigger image only costs bytes and becomes unreadable. Forge captures the agent's copy
  separately with the same clip at a scale that fits ≤ 1568 px long side, ≤ 1.15 MP and ≤ the agent byte limit
  (400 KB, lowered if the check in step 5 shows Claude Code's MCP output limit needs it; see 12). When the stored and
  the agent's copy are the same size, one capture serves both.
- To keep text readable, MCP callers get `max_height` default **1600** CSS px (REST: 4000). The tool description says:
  "for readable text, crop to the element (`crop`) or keep the height under ~1600 px; the full-resolution image is
  stored and linked". The text block reports when the agent's copy was reduced (`agent_scale`) and links the full image.

Tiles (one tall page as several image blocks) are not part of this design (section 11): cropping answers the same
need with less machinery.

If even the floor scale is over a limit, the capture fails with a message that suggests a crop or a smaller
`max_height`.

### 3.3 Whose eyes: identity of a capture

A capture of a Forge route is a real browser session against this Forge, so it needs credentials. **Decision:** a
*capture token* minted per capture by the server, never a user's session or API token.

- `forge_cap_<32 random bytes, base64url>`, held in memory only (`auth::CaptureTokens`), mapping to
  `CaptureGrant { username, role, nonce }` (`nonce`: the capture's marker, 3.4), expiring after the capture's time
  limit + 10 s and revoked when the capture ends.
- Who the principal is:
  - REST caller: their own `Principal` (same username, same role), never someone else's.
  - Prime (`/mcp/{project}`) and the overseer: `prime:<project>` / `overseer`, role = `ServerOptions::prime_role`
    (only users with that role can talk to them, so it grants nothing new; the overseer page needs it).
  - Pipeline/worker agents (`/mcp-human`): `agent:<run_id>/<exec_id>`, role **viewer** (runs record no user; viewer
    is the safe floor).
- A capture principal is **read-only**: only `GET`/`HEAD`, on every `/api` path (5.1).
- The token reaches the browser through request interception (3.4): Forge adds `Authorization: Bearer forge_cap_…` to
  each paused request to Forge's own origin. That covers `fetch`, `EventSource` and navigations alike, and the token
  never appears in a URL, the DOM or the stored PNG.
- Capture tokens count **only in the `/api` guard and the capture-marker check** (5.1). The MCP endpoints, webhooks
  and `/p/` pages keep their own credential lookups, which never match a `forge_cap_` token.

### 3.4 Keeping the browser inside the allowed origin

Defence in depth, five layers. Layers 1-4 keep the browser inside the scope; layer 5 is the server-side backstop that
holds even when interception misses a request.

1. **Input**: a target is either `route` (a Forge path) or `instance` + `path`. A route/path must start with `/` or `#`,
   must not start with `//` or `/\`, and contains no backslash, control characters or whitespace; Forge builds the URL
   (`<origin><route>`, `#…` → `<origin>/#…`), parses it and checks the origin is unchanged. No other way to name a URL
   exists in the API.
2. **The allowed origin** is exactly one `scheme://host:port`: Forge's loopback base (`http://127.0.0.1:<port>`, the
   `mcp_base`), or `http://127.0.0.1:<instance port>`. Nothing else, not even another loopback port.
3. **Request interception on every target.**
   - On the page session: `Target.setAutoAttach { autoAttach: true, waitForDebuggerOnStart: true, flatten: true }`.
     Each `Target.attachedToTarget` is handled by type:
     - `iframe` (out-of-process iframes, e.g. Forge's sandboxed interactive pages), `worker`, `shared_worker`: on the
       child session `Fetch.enable` (same patterns), `Network.setBypassServiceWorker { bypass: true }` where the
       domain exists, `Target.setAutoAttach` (same arguments, so grandchildren are paused too), **then**
       `Runtime.runIfWaitingForDebugger`. The child can't send a request before its interception is in place.
     - `service_worker`: `Target.closeTarget`, reported.
     - any other type: closed, reported, and the capture fails ("the page started a `<type>` target, which screenshots
       don't support"). Fail closed.
   - Browser level: `Target.setDiscoverTargets { discover: true }`; any `page` target other than ours (popups,
     `window.open`) is closed and reported.
   - Service workers: `Network.setBypassServiceWorker { bypass: true }` on the page session, and a paused request
     whose `resourceType` is a service-worker script is failed.
   - Every `Fetch.requestPaused`, from any session, is decided by `policy::decide(url, allowed_origin)` (pure,
     unit-tested): same origin → `Fetch.continueRequest` (plus the capture header for Forge); anything else →
     `Fetch.failRequest { errorReason: "BlockedByClient" }`, and the URL (first 20, query stripped) is reported as
     `blocked`. `data:`/`blob:` never reach Fetch. Redirects pause again as new requests, so a 302 to an external host
     is blocked.
   - `Browser.setDownloadBehavior { behavior: "deny" }`.
4. **Browser flags** for what Fetch can't see: `--proxy-server=http://127.0.0.1:1` (a dead proxy; Chromium bypasses
   proxies for loopback, so only non-loopback traffic hits it and fails),
   `--host-resolver-rules="MAP * ~NOTFOUND, EXCLUDE 127.0.0.1"`,
   `--force-webrtc-ip-handling-policy=disable_non_proxied_udp`, `--disable-background-networking`,
   `--disable-component-update`, `--disable-sync`, `--disable-extensions`, `--no-first-run`,
   `--no-default-browser-check`, `--mute-audio`, `--hide-scrollbars`, `--headless=new`, `--disable-gpu`.
   **WebSockets** are not visible to Fetch: Forge listens to `Network.webSocketCreated` on every session and fails the
   capture when one targets another origin ("the page opened a WebSocket to `<origin>`"). This is detection after the
   fact, not prevention; see the threat model below.
5. **The capture marker (server side, independent of interception).** The browser is launched with
   `--user-agent=<the browser's normal UA> ForgeCapture/<nonce>`, a new random nonce per capture. Every request the
   browser makes, from pages, iframes and workers, carries it. A middleware on the **whole Forge app** (outermost,
   before routing: `/api`, the static UI, `/p/`, the MCP routes, webhooks) refuses with 403 any request whose
   `User-Agent` contains `ForgeCapture/` unless it carries a valid capture token whose `nonce` equals the marker's.
   So a request that escaped interception (no token) gets 403, never open-mode admin. The same marker protects Forge
   during **instance** captures: a request from an app page to Forge's origin that slipped past Fetch has the marker
   and no token, so it is refused. The nonce isn't a credential; leaking it to an app only causes refusals.

`file://` from an http page is refused by Chromium itself; Forge also checks after loading that the main frame's
`location.origin` equals the allowed origin and fails the capture otherwise.

**Threat model** (also in `docs/screenshots.md`):

- **The hard boundary is Forge's routes and the capture token.** Forge renders only its own UI and pages there: the
  UI opens no WebSockets (axum is built without `ws`), pages are limited by `connect-src 'self'`, the token is
  read-only, short-lived, header-only and bound to one capture's marker, and the marker guard refuses anything from
  the capture browser without it.
- **For instance targets**, the page code is the project's, usually written by the same agent, and that agent usually
  has a shell. The browser blocks enforce the agreed scope (no external hosts, no other local services through the
  tool) and keep the capture token safe; they don't confine a hostile agent, which could reach the network from its
  shell anyway.

### 3.5 Agent-supplied JavaScript

None. Waiting, cropping, hiding, clicking and scrolling are declarative options (4.1); Forge evaluates fixed functions
of its own with the options as JSON arguments (`Runtime.callFunctionOn` with `arguments`, never string concatenation).
Clicks are allowed because the capture principal is read-only (3.3): they can open a tab or toggle a view, not change
data. This also makes the script's interactive shots possible (C) without a second code path.

### 3.6 App instance lifetime

Options: until explicitly stopped (leaks), until the end of the run, or until the end of the **owner's turn**.
**Decision:** an instance belongs to its owner (an execution, a chat turn, or a REST user) and is stopped at the first
of: `app_stop`, the owner's execution/turn ending, the run finishing, `max_lifetime`, Forge shutdown. A pipeline that
wants an app across nodes starts it in each node (or a command node runs the app itself); keeping instances across
turns is not part of this design (section 11).

### 3.7 Bounded MCP calls

An MCP tool call is one HTTP request; clients time out long calls and the turn stalls. Every new tool returns within
**90 s**: `screenshot` within 70 s (5.4), `app_start` and `app_wait` within 90 s, returning `status: "starting"` when
the app isn't ready yet (6.4).

## 4. Part A: the capture module (`forge-engine/src/screenshot/`)

A new module directory that imports only `types`, `util`, `process` (added to `layering.rs`). It knows nothing about
auth, projects or runs: callers give it a URL, an origin, extra headers, the marker and options.

```
screenshot/
  mod.rs      // Capturer trait, BrowserCapturer, CaptureRequest, CaptureOptions, CaptureResult, limits, the flow
  browser.rs  // discovery, launch flags, DevToolsActivePort, shutdown, profile dir cleanup
  ws.rs       // the minimal WebSocket codec (client; server half for the test fake) + SHA-1
  cdp.rs      // CDP connection: command ids, responses, events, flattened sessions
  targets.rs  // auto-attach handling per target type, popups, service workers, WebSocket detection
  policy.rs   // route/path checks, build_url, decide(url, origin) -> Allow | Block
  page.rs     // the fixed in-page functions (wait, box of selector, hide, click, scroll)
  store.rs    // ShotStore: artifacts per scope, metadata, quotas, startup cleanup
  tests.rs    // unit tests (policy, ws codec, IHDR, scale math, the flow against the fake)
  fake.rs     // #[cfg(test)] fake DevTools endpoint
```

### 4.1 Types

```rust
pub struct CaptureConfig {            // Engine::set_capture_config; from forge-app
    pub browser: Option<PathBuf>,     // --browser / FORGE_BROWSER; None = discover
    pub max_concurrent: usize,        // 2: browsers running at once, Forge-wide (a Semaphore)
    pub slot_wait: Duration,          // 10 s: longest wait for a browser slot
    pub capture_timeout: Duration,    // 60 s: launch to close
    pub max_bytes: usize,             // 400 * 1024 (stored artifact)
    pub max_long_side: u32,           // 4096 px (stored artifact)
    pub agent: AgentImageLimits,      // { long_side: 1568, pixels: 1_150_000, bytes: 400 * 1024 }
}

pub struct CaptureRequest {
    pub url: String,                  // from policy::build_url (checked route/path)
    pub allowed_origin: Origin,       // scheme, host, port
    pub origin_headers: Vec<(String, String)>, // added to requests to allowed_origin (the capture token)
    pub marker_nonce: String,         // appended to the UA as ForgeCapture/<nonce>
    pub options: CaptureOptions,
    pub agent_copy: bool,             // also produce the agent's copy (MCP callers)
    pub profile_parent: PathBuf,      // the scope's tmp/; a fresh shot-<uuid>/ is made in it
}

#[derive(Deserialize)]
pub struct CaptureOptions {
    pub width: u32,                   // 1280; 320..=4000 (wide enough for a graph at zoom 1)
    pub height: u32,                  // 800; 200..=4000 (viewport)
    pub scale: f64,                   // 1.0; 0.5..=3
    pub wait_for: Option<String>,     // CSS selector; default: none (load event + settle)
    pub wait_timeout_ms: u64,         // 10_000; ..=30_000
    pub settle_ms: u64,               // 500; ..=5_000 (fonts, transitions)
    pub actions: Vec<Action>,         // ..=5, after wait_for, in order
    pub hide: Vec<String>,            // ..=10 selectors set to display:none !important
    pub crop: Option<Crop>,           // box around matching elements
    pub full_page: bool,              // whole document (else the viewport); ignored with crop
    pub max_height: Option<u32>,      // CSS px cap of full_page/crop height; ..=8000;
                                      // default 1600 for MCP callers, 4000 for REST
}
pub struct Crop { pub selector: String, pub text: Option<String>, pub padding: u32 /* ..=200 */ }
pub enum Action {                     // {"click": sel, "text"?: s} | {"scroll_into_view": sel, "text"?: s}
    Click { selector: String, text: Option<String> },
    ScrollIntoView { selector: String, text: Option<String> },
}

pub struct CaptureResult {
    pub png: Vec<u8>,                 // the stored artifact
    pub width: u32, pub height: u32,  // pixels, from IHDR
    pub scale_used: f64,
    pub agent_png: Option<Vec<u8>>,   // when agent_copy and it differs from png
    pub agent_size: Option<(u32, u32)>,
    pub blocked: Vec<String>,         // URLs refused by the policy (origin + path, no query)
    pub closed_targets: Vec<String>,  // "service_worker <url>", "page <url>" (popups)
    pub final_url: String,            // origin + path + hash, no query
    pub console_errors: Vec<String>,  // first 10 Runtime.exceptionThrown texts, 300 chars each
}

pub enum CaptureError {
    Invalid(String), NoBrowser(String), Busy,
    Timeout { phase: Phase, partial: Partial }, // phase: launch | navigate | wait_for | actions | capture
    Navigation { error: String, partial: Partial },
    WaitFor { selector: String, ms: u64, partial: Partial },
    Policy { what: String, partial: Partial },  // unsupported target, WebSocket to another origin, origin changed
    TooLarge(String), Browser(String),
}
pub struct Partial { pub blocked: Vec<String>, pub console_errors: Vec<String>, pub closed_targets: Vec<String> }
```

`text` (on crop and actions) means "of the elements matching `selector`, those whose trimmed `textContent` starts with
`text`" (the script's `Set-Mark`). Selectors and texts are capped at 500 characters. Validation errors name the field
and its range.

`Capturer` is a trait (`async fn capture(&self, CaptureRequest) -> Result<CaptureResult, CaptureError>`);
`BrowserCapturer` is the real one, tests register a fake (5.5).

### 4.2 Browser discovery and launch (`browser.rs`)

- Path: `CaptureConfig::browser`, else Windows: `%ProgramFiles(x86)%` and `%ProgramFiles%`
  `\Microsoft\Edge\Application\msedge.exe`, then `\Google\Chrome\Application\chrome.exe` (also under `%LOCALAPPDATA%`);
  macOS: the Edge/Chrome/Chromium app bundles; others: `process::which` of `microsoft-edge`, `google-chrome`,
  `chromium`, `chromium-browser`. None → `CaptureError::NoBrowser`: "no browser for screenshots: install Microsoft Edge
  or Google Chrome, or set `forge serve --browser <path>` (FORGE_BROWSER)". Discovery runs per capture (cheap; a
  browser installed later is found).
- The UA with the marker: it must be set at launch, because `Emulation.setUserAgentOverride` is per target and
  would miss workers. Forge launches with `--user-agent` built from a fixed template
  (`Mozilla/5.0 (<os>) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/<major>.0.0.0 Safari/537.36 ForgeCapture/<nonce>`),
  where `<major>` comes from the browser executable's version (Windows: the version folder next to the exe;
  elsewhere `--version`), cached per path. A process-wide flag applies to every target, workers included.
- Launch: `process::command(browser)` with the flags of 3.4, `--user-agent=…`, `--remote-debugging-port=0`,
  `--user-data-dir=<profile_parent>/shot-<uuid>`, `--window-size=<w>,<h>`, `about:blank`; `process::spawn` →
  `KillGroup`. The PID is logged. Port 0 avoids port races: Forge polls `<profile>/DevToolsActivePort` (line 1 port,
  line 2 the browser WebSocket path) for up to 10 s.
- Shutdown (always, also on error/timeout, in a drop guard): `Browser.close`, wait up to 2 s for exit, then
  `KillGroup::kill()`; delete the profile dir (retry 5× 200 ms: Chromium releases its lock files late). Only that
  `shot-<uuid>` directory is deleted. Profile dirs left behind by a crash are removed at startup (4.4).

### 4.3 The capture flow (`mod.rs`, `targets.rs`)

1. Acquire the semaphore within `slot_wait` (10 s), else `CaptureError::Busy`. Start the overall `capture_timeout`
   (60 s); when it fires, the current phase is reported with the partial results.
2. Launch; connect the browser WebSocket; `Target.setDiscoverTargets`; `Browser.setDownloadBehavior deny`;
   `Target.createTarget { url: "about:blank" }`; `Target.attachToTarget { flatten: true }` → `sessionId`.
3. On the page session: `Page.enable`, `Runtime.enable`, `Network.enable`, `Network.setBypassServiceWorker`,
   `Emulation.setDeviceMetricsOverride { width, height, deviceScaleFactor: scale, mobile: false }`, `Fetch.enable`,
   `Target.setAutoAttach { autoAttach: true, waitForDebuggerOnStart: true, flatten: true }`. One event task handles,
   for every session: `Fetch.requestPaused` (policy), `Target.attachedToTarget` (3.4 layer 3: set up the child, then
   `runIfWaitingForDebugger`, or close it), `Target.targetCreated` of foreign pages (close), `Network.webSocketCreated`
   (fail on another origin), `Runtime.exceptionThrown` (collect).
4. `Page.navigate { url }`; wait for `Page.loadEventFired` (or `errorText` → `Navigation`). Check `location.origin`.
5. If `wait_for`: poll `page::exists(selector)` every 100 ms up to `wait_timeout_ms`, else `WaitFor` (with partial
   results, which are often why).
6. Apply `hide` (one injected `<style>`), run `actions` (each: the first matching element, error if none, then
   `click()` or `scrollIntoView({block: "start"})`, then 300 ms), sleep `settle_ms`.
7. The clip: crop → union box of the matches (document coordinates, as `Save-Shot`) ± padding, clamped at 0, height ≤
   `max_height`; full page → `0,0,scrollWidth,min(scrollHeight,max_height)`; else the viewport as a clip.
8. `Page.captureScreenshot { format: "png", captureBeyondViewport: true, clip: {…, scale} }`; check the PNG signature,
   read IHDR; recapture at a lower scale while over the stored limits (3.2). If `agent_copy` and the result exceeds the
   agent's limits, capture once more at the agent scale (same clip, same page state).
9. If a policy failure was recorded at any point (unsupported target, foreign WebSocket, origin change), fail with
   `Policy` instead of returning an image.
10. Shut down (4.2), release the semaphore, return.

### 4.4 The screenshot store (`store.rs`)

A screenshot is an artifact in one of three scopes, with the same layout in each:

| scope | directory | made by |
|---|---|---|
| `run:<run_id>` | `runs/<id>/shots/` | `/mcp-human` agents (exec recorded in the metadata) |
| `<project id>` | `<project chat dir>/shots/` | Prime turns and REST callers |
| `_overseer` | `<data>/overseer/shots/` | the overseer |

Each directory holds `<shot uuid>.png` and `shots.jsonl` (append-only); profile dirs go to a `tmp/` next to it.

```rust
pub struct ShotMeta {
    pub id: String,                 // uuid
    pub created_at: DateTime<Utc>,
    pub by: String,                 // "prime", "overseer", "agent:<worker or node>", or the REST username
    pub exec_id: Option<String>,    // run scope
    pub turn: Option<u64>,          // Prime and overseer: the chat turn
    pub target: ShotTarget,         // {route} | {instance, path}
    pub width: u32, pub height: u32, pub bytes: u64,
    pub title: Option<String>,      // optional caption from the caller (≤ 200 chars)
    pub blocked: Vec<String>,
}
```

Quotas, checked before launching and counted from `shots.jsonl`: per execution (`exec_id`) or chat turn (`turn`) 20
captures, per run 100, per project scope 200 per UTC day for REST. Failed captures aren't stored and don't count.

At startup, `ShotStore::cleanup()` removes leftover `shot-*` directories in the `tmp/` folders of every scope (a crash
kills the browser through the job object but leaves its profile behind). Shots go with their scope (a run directory
deleted takes its shots along).

The store is a plain struct over paths (`ShotStore::new(data_dir)` with `dir(scope)`), not tied to `engine`/`chat`,
so it fits the store layering rule. The chat dir comes from the same function `ChatManager::dir_of` uses (moved to a
small helper both call).

### 4.5 Engine facade

`Engine::capture(req) -> Result<CaptureResult, CaptureError>` (through the registered `Capturer`),
`Engine::set_capturer(Arc<dyn Capturer>)` (tests), `Engine::shots() -> &ShotStore`,
`Engine::set_capture_config(CaptureConfig)`. `CaptureError` maps in `forge-server/src/error.rs`: `Invalid` → 422,
`NoBrowser` → 503 with the message, quota → 429, `Busy` → 503 "screenshot capacity busy, try again in a few seconds",
`Timeout` → 504 with the phase, `Navigation`/`WaitFor`/`Policy`/`TooLarge` → 422 with details and partial results.

## 5. Part A: server, REST and MCP

### 5.1 Capture tokens and the marker guard (`auth.rs`, `lib.rs`)

- `CaptureTokens { map: Mutex<HashMap<String, (CaptureGrant, Instant)>> }` on `Auth`; `issue(grant, ttl) -> String`,
  `revoke(token)`, `lookup(token)` (prunes expired entries).
- `AuthMethod::Capture` is new. `Auth::identify` checks a bearer `forge_cap_…` **first, before open mode**, and yields
  `Principal { username, role, method: Capture }`. A `forge_cap_` value that isn't a live token is `Unauthenticated`
  (never a fallback to open mode).
- **`guard`**: right after computing the identity and **before** the `required_role(...) == None` early return:
  a `Capture` principal with a method other than `GET`/`HEAD` → 403 "screenshots are read-only". So the check covers
  every `/api` path, `/auth/logout` and `/auth/login` included.
- **Capture marker middleware** (`capture_marker`, the outermost layer of the app built in `router_with`, so it sees
  `/api`, the static UI fallback, `/p/`, `/mcp*` and the webhooks): if the `User-Agent` contains `ForgeCapture/<n>`,
  the request must carry `Authorization: Bearer forge_cap_…` that is live and whose grant's `nonce == n`; otherwise 403
  "request from a screenshot browser without its capture token". A valid token passes this layer only; what it may do
  is decided by the route's own auth (MCP and webhooks don't accept it: 401).
- Capture tokens are looked up only by `Auth::identify` and `capture_marker`. The MCP endpoints
  (`resolve_exec_token`, chat tokens), webhooks (trigger secret) and `/p/` (page secret) don't change, and none of them
  matches a `forge_cap_` value.
- The UI's `/api/auth/me` answers for the capture principal like for any user, so the page renders with that role.

### 5.2 One server function

`screenshot_api::take(s, who: Who, args: &Value) -> Result<Taken, ApiError>`, used by REST and all MCP surfaces:

1. Parse and validate the arguments (`CaptureOptions`; `max_height` default by caller kind) and the target: exactly
   one of `route` or `instance` (+ `path`, default `/`). `instance` must belong to the caller's project (part B) and be
   ready.
2. Quota check for the scope of `who`.
3. A fresh marker nonce. For a route: origin = Forge's loopback base; mint a capture token for `who`'s principal with
   that nonce; header `Authorization: Bearer …`. For an instance: origin = the instance's, no token, no header (the
   marker still makes Forge refuse anything from that browser).
4. `engine.capture(…)` with `profile_parent` = the scope's `tmp/` and `agent_copy` = caller is MCP; revoke the token
   (also on error).
5. Store the PNG + meta; append a `LogBody::Screenshot` entry in the execution's log (run scope) or the chat
   transcript (Prime/overseer), so the user sees it where the agent works. REST captures add no entry.
6. Emit `screenshot.taken` (project, run, shot id) on the event feed.

`Who` = `Rest(Principal, project)`, `Prime(project, turn)`, `Overseer(turn)`, `Exec(run_id, exec_id)`.

### 5.3 REST (`crates/forge-server/src/screenshot_api.rs`)

| method | path | role | body / answer |
|---|---|---|---|
| POST | `/projects/{id}/screenshots` | operator (guard default) | the tool's arguments (5.4); `201 {shot: ShotMeta, url, blocked, console_errors}`; with `Accept: image/png` the PNG itself, meta in `X-Forge-Shot` |
| GET | `/projects/{id}/screenshots` | viewer | metas of the project scope, newest first (`?limit`) |
| GET | `/projects/{id}/screenshots/{shot}` | viewer | `image/png` |
| GET | `/runs/{id}/screenshots` | viewer | metas of the run scope |
| GET | `/runs/{id}/screenshots/{shot}` | viewer | `image/png` |
| GET | `/overseer/screenshots/{shot}` | operator + prime role (as the overseer routes) | `image/png` |

`{shot}` in the image routes is the file name `<uuid>.png` (checked like `valid_image_file`), so the URL works as a link
and an `<img>`; `cache-control: private, max-age=31536000, immutable`. Each row goes into `route_policy.rs`.

### 5.4 MCP tool `screenshot`

On all three surfaces (`ScreenshotTools` toolset). Schema (all optional except the target):

```json
{
  "route": "#/runs/r-123?exec=code%232",      // a path of this Forge: "#/…" or "/…"
  "instance": "ai-7f3c", "path": "/login",   // or: a running app instance of this project and a path on it
  "width": 1280, "height": 800, "scale": 1,
  "wait_for": ".react-flow__node", "wait_timeout_ms": 10000, "settle_ms": 500,
  "actions": [{"click": "button", "text": "Graph"}],
  "hide": [".side-pane"],
  "crop": {"selector": ".pdetail-section", "text": "Roles", "padding": 8},
  "full_page": false, "max_height": 1600,
  "title": "Roles section after the change"
}
```

Description (agent-facing): "Take a PNG screenshot of a page of this Forge (as your own role) or of a running app
instance started with app_start, and see it. No other URLs. For readable text, crop to the element (`crop`) or keep the
height under ~1600 px; the full-resolution image is stored with your run/chat and linked in the result. Returns within
about 70 s." The overseer's schema omits `instance` (it has no project; section 11).

Success has two content blocks, an image and a text that stands on its own (runtimes without image support still get
the link):

```json
{"content": [
  {"type": "image", "data": "<base64 of the agent's copy>", "mimeType": "image/png"},
  {"type": "text", "text": "{\"shot\":\"<id>\",\"url\":\"api/runs/r-123/screenshots/<id>.png\",\"width\":1280,\"height\":1600,\"agent_scale\":0.98,\"bytes\":181234,\"blocked\":[],\"console_errors\":[]}"}
], "isError": false}
```

Failures are a text block with `isError: true`, never a hung call:

- slot wait exceeded (10 s): "screenshot capacity busy, try again in a few seconds"; no artifact, no quota used;
- capture timeout (60 s): "screenshot timed out while <phase>" plus `blocked`, `console_errors`, `closed_targets`;
- `wait_for`, navigation and policy failures: the message plus the same partial results.

The browser is stopped in every case. The whole call returns within 70 s plus a few hundred ms of storing.

`rpc.rs` gains: a tool result `Value` that is an object with the key `rpc::CONTENT_KEY` (`"$mcp_content"`) is taken as
the content array verbatim; everything else is unchanged. Only `screenshot` produces it (helper
`rpc::with_image(png, text)`).

### 5.5 Testing the server without a browser

`Engine::set_capturer` registers a fake `Capturer` that records the request (URL, origin, headers, nonce) and returns a
fixed PNG. Server tests then check the token and its role mapping, the nonce, quotas, storage, transcript entries and
the MCP shape, and exercise the token and the marker for real by calling the app with the recorded headers and UA.

## 6. Part B: app instances

### 6.1 The project setting `app` (`forge-engine/src/app_setting.rs`, a leaf like `toolchain.rs`)

```rust
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppSetting {
    pub start: Option<String>,             // bash; must contain {{ port }}; None = no app defined
    pub ready_path: String,                // "/"; GET must answer 2xx/3xx
    pub ready_timeout_secs: u64,           // 60; 5..=300
    pub env: IndexMap<String, String>,     // templates allowed; FORGE_* allowed except the denylist (6.3)
    pub seed: Option<String>,              // bash, run once after ready; may use {{ url }}
    pub seed_timeout_secs: u64,            // 120; 5..=600
    pub cwd: AppCwd,                       // workspace | worktree (default worktree: the caller's checkout)
    pub max_lifetime_mins: u64,            // 30; 1..=480
    pub max_instances: usize,              // 2 per project; 1..=10
}
```

Templates (rendered with `forge_pipeline::template`): `{{ port }}`, `{{ host }}` (always `127.0.0.1`), `{{ url }}`
(`http://127.0.0.1:<port>`), `{{ instance.id }}`, `{{ instance.dir }}` (a fresh per-instance directory, 6.3),
`{{ worktree.path }}` (the chosen cwd). `validate` and `apply_patch` as in `toolchain.rs`: `start` without
`{{ port }}` is an error, `""` clears a command, env names must be valid, a denylisted `FORGE_*` name is an error
naming the variable. `Project.app` with `skip_serializing_if = is_default`; `PatchProject.app`; the projects API shows
it; `docs/projects-api.md` documents it.

**`start` builds nothing.** It runs what is there. For a compiled app, the agent builds first; a build that exists but is
older than the checkout is the agent's responsibility (AGENTS.md says so, 8.2). A start command can check for its
artifacts and exit with a clear message, which `app_start` reports with the log tail.

Example for Forge itself (in this repository's project settings, not in a built-in):

```yaml
app:
  start: >-
    { test -x "$CARGO_TARGET_DIR/debug/forge" && test -f ui/dist/index.html; } ||
    { echo "build first: cargo build -p forge-app; cd ui && npm run build"; exit 1; };
    mkdir -p "{{ instance.dir }}/ws" && echo "no embedding model here" > "{{ instance.dir }}/no-model" &&
    exec "$CARGO_TARGET_DIR/debug/forge" serve --host {{ host }} --port {{ port }}
    --data-dir "{{ instance.dir }}/data" -w "{{ instance.dir }}/ws"
    --claude-bin scripts/screenshots/fake-claude.cmd --ui-dir ui/dist
  env:
    FORGE_KNOWLEDGE_MODEL_DIR: "{{ instance.dir }}/no-model/none"   # below a file: the model is never downloaded
    FORGE_DEMO_STATE: "{{ instance.dir }}/fake-state"               # the fake CLI's state
  ready_path: /api/health
  cwd: worktree
  max_lifetime_mins: 30
```

The `no-model` file is created in `start`, before `forge serve` runs (a `seed` would run only after readiness, too
late). This is what `scripts/screenshots.ps1` does for its demo: a fresh data dir, the fake Claude CLI, no login, no
tokens, no downloads. (The `-w` workspace is an empty folder; a seed that creates a demo project through the REST API
can be added per need.)

### 6.2 Ports

`forge serve --app-ports <lo>-<hi>` (`FORGE_APP_PORTS`, default **`21000-21999`**, below the Linux ephemeral range
32768-60999 and Windows' 49152-65535; validated: ≥ 1024, ≤ 1000 ports). Allocation: pick ports in the range starting
at a random offset, skip ports of live instances and Forge's own, try `TcpListener::bind(127.0.0.1:p)` then drop it;
first success wins. A range inside an ephemeral range still works thanks to the bind probe but collides more often
(documented). The race with other software between the probe and the app's bind shows up as a readiness failure
("port in use?" with the log tail).

### 6.3 The manager (`forge-engine/src/app_instances.rs`)

```rust
pub struct AppInstances { inner: Mutex<HashMap<String, Instance>>, ports: PortRange, data_dir: PathBuf }
struct Instance {
    id: String,                 // "ai-<8 hex>"
    project: String,
    owner: Owner,               // Exec{run_id, exec_id} | Chat{chat_id, turn} | Rest{username}
    port: u16, url: String, cwd: PathBuf, dir: PathBuf,
    status: InstanceStatus,     // starting | seeding | ready | stopped{reason} | failed{error}
    started_at, expires_at: DateTime<Utc>,
    group: KillGroup, pid: u32,
    ready: watch::Receiver<InstanceStatus>, // for app_start / app_wait
}
```

`start(project, owner, cwd_root: &Path) -> Result<InstanceInfo>` returns as soon as the process runs; readiness and
seeding continue in a background task that updates `status`:

1. The project has `app.start`; fewer than `max_instances` live ones (else "at most N app instances for this project;
   stop one with app_stop").
2. Allocate the port; create `dir` = `<data>/instances/<id>/` (holds `tmp/`, `app.log`, and whatever the app writes
   through `{{ instance.dir }}`).
3. Render the command; `process::command` via `process::shell_prefix` (the same bash as toolchain commands), cwd =
   workspace or the owner's worktree path. Environment:
   - Forge's environment **minus every `FORGE_*` variable** (Forge's own settings must not leak into a child Forge);
   - `TEMP`/`TMP` = `dir/tmp`, `PORT` = port, `APP_URL` = url;
   - then `app.env`, where `FORGE_*` keys are allowed **except the denylist** of variables Forge sets for its own
     executions: `FORGE_RUN_ID`, `FORGE_EXECUTION_ID`, `FORGE_PROJECT`, `FORGE_WORKSPACE`, `FORGE_WORKTREE`,
     `FORGE_WORKTREE_PATH`, `FORGE_WORKDIR`, `FORGE_OUTPUTS_DIR`, `FORGE_TOOLCHAIN`, `FORGE_GRANT`,
     `FORGE_PARSE_FILE`, `FORGE_CMD_*`, and any name containing `TOKEN` or `MCP` (rejected by `validate`, and skipped
     defensively at spawn).
4. `process::spawn` → `KillGroup`; record the PID; pump stdout and stderr into `app.log` (capped at 5 MB, then one
   "log truncated" line and further output dropped).
5. Readiness (background): GET `<url><ready_path>` (ureq on a blocking task, 1 s timeout) every 500 ms until 2xx/3xx or
   `ready_timeout`; the process exiting first fails immediately. On failure: stop, `failed` with the last 40 log lines.
6. **Loopback check**: find the machine's primary non-loopback IPv4 address (`UdpSocket::bind("0.0.0.0:0")`,
   `connect("192.0.2.1:80")` — a TEST-NET address, no packet is sent — `local_addr()`); if a TCP connect to
   `<that ip>:<port>` succeeds within 300 ms, stop and fail: "the app listens on all interfaces; bind it to
   {{ host }} (127.0.0.1)". Skipped when the machine has no such address.
7. Seed (if set): run it the same way, output into the log, `seed_timeout`; non-zero exit → stop, fail with the log tail.
8. `ready`; a timer task stops it at `expires_at`.

`wait(id, timeout) -> InstanceInfo` waits on the `watch` channel until the status leaves `starting`/`seeding` or the
timeout passes.

`stop(id, reason)`: `KillGroup::kill()` (job object terminate; `taskkill /PID <pid> /T /F` fallback), wait for the
child, status `stopped{reason}`. The instance dir is deleted 10 minutes after stopping (logs stay viewable until then);
at startup, leftover instance dirs are deleted. Stopped entries are dropped from memory after an hour.

Hooks that stop owned instances:

- `engine/agent.rs`: when an agent node's execution ends (every way out, a drop guard like the lease's) →
  `stop_owned(Exec{run, exec}, "turn ended")`;
- `engine/drive.rs` `finish_run` → stop everything of that run (safety net);
- `chat/manager.rs` `run_turn` end → `stop_owned(Chat{chat, turn})`;
- Forge shutdown (`forge-app` on Ctrl-C/service stop) → `stop_all`. On Windows the job objects (`KILL_ON_JOB_CLOSE`)
  also kill every instance if Forge dies; on Unix a crash can leave the group running (section 11).

Layering: `app_instances` imports `types`, `util`, `process`, `app_setting`, `projects` (it is store-like); the engine
holds it and calls it; `chat` calls it through the engine handle it already has.

### 6.4 API and tools

MCP (Prime and `/mcp-human`; the overseer doesn't get them). Every call returns within 90 s (3.7):

| tool | args | result |
|---|---|---|
| `app_start` | `cwd?: "workspace" \| "worktree"`, `seed?: bool` (default true), `wait_secs?: 0..=90` (default 90) | `{id, url, port, status, expires_at, log_url}`; waits up to `min(wait_secs, ready_timeout + seed_timeout)`; `status` is `ready`, `failed` (with the log tail) or **`starting`/`seeding`** when the wait ran out |
| `app_wait` | `id`, `timeout_secs?: 1..=90` (default 60) | the same object, once ready/failed or when the timeout passes |
| `app_stop` | `id` | `{id, status}` |
| `app_list` | — | the project's instances (id, owner, url, status, expires_at) |
| `app_logs` | `id`, `tail?: 1..=500` (100) | the last lines |

The `app_start` description says: "if status is `starting`, call `app_wait` (or check `app_logs`)". Prime's cwd is
always the workspace. A worker's `worktree` is its execution's worktree (or the workspace for main-workspace workers).
Agents may stop only instances they own; Prime may stop any of its project.

REST (`crates/forge-server/src/app_api.rs`):

| method | path | role |
|---|---|---|
| GET | `/projects/{id}/app/instances` | viewer |
| POST | `/projects/{id}/app/instances` | operator (`{cwd?, seed?}`; owner = the user; answers `202` at once with `status: starting`) |
| GET | `/projects/{id}/app/instances/{iid}` | viewer |
| GET | `/projects/{id}/app/instances/{iid}/log` | viewer (`?tail`) |
| POST | `/projects/{id}/app/instances/{iid}/stop` | operator |

Events: `app.started`, `app.ready`, `app.stopped`, `app.failed` on the project feed.

The instance URL is a loopback URL; the UI shows it as information and links it only when the UI itself is served
from loopback (behind a reverse proxy it would be another machine's loopback).

## 7. UI (`ui/`)

- `api/types/runs.ts`: `LogBody` gets `{ kind: "screenshot"; shot: ShotMeta; url: string }`; `api/types/` gets
  `ShotMeta`, `AppSetting`, `AppInstance`.
- `components/chat/Transcript.tsx` and `components/LogView.tsx`: a screenshot entry renders as a thumbnail (max 360 px
  wide, lazy) with title, size and blocked count; click opens the PNG in a new tab; a pin button (as on messages).
- Run view side pane (node details): a "Screenshots" list for the execution (from `GET /api/runs/{id}/screenshots`
  filtered by `exec_id`).
- Pins: `PinTarget::Screenshot { scope, shot_id }` (refs `screenshot:<scope>/<id>`, scope `run:<id>` / project /
  `_overseer`; `pin_resolve.rs` checks it exists and is in the pin's scope; title = the shot's title or target).
  The pins list shows a thumbnail.
- Project settings: an "App" section beside Toolchain (start, ready path, env, seed, cwd, lifetime, max instances),
  and a live instances list (status, owner, URL, expires, Log, Stop) using `SurfaceHeader` and `components/ui`
  primitives; tests in `ui/tests` for the pure helpers (formatting, status labels, ref parsing).

## 8. Part C: the script and the docs

### 8.1 `scripts/screenshots.ps1`

The seeding stays. `Start-Browser`, `Send-Cdp`, `Receive-Cdp`, `Invoke-Js`, `Open-Page`, `Save-Shot`, `Set-Mark`,
`Save-GraphShot`, `Stop-Browser` are replaced by one `Save-Shot` that posts to the demo Forge:

```powershell
function Save-Shot([string]$name, [hashtable]$opts) {
    if ($Only -and ($Only -notcontains $name)) { return }
    $r = Invoke-WebRequest "$script:base/api/projects/demo-app/screenshots" -Method Post -UseBasicParsing `
        -Headers @{ Accept = 'image/png' } -ContentType 'application/json' -Body ($opts | ConvertTo-Json -Depth 10 -Compress)
    [IO.File]::WriteAllBytes((Join-Path $OutDir "$name.png"), $r.Content)
    # size report as today
}
```

Mapping of today's shots: `Open-Page` + `Save-Shot` → `route`, `height`, `width`, `wait_for`, `settle_ms`, `crop`;
`Set-Mark` → `crop.text`; `Save-GraphShot` → `scale: 2`, `hide: ['.side-pane', '.panel-resizer']`,
`crop.selector: '.react-flow__node[data-id="build"], …'`; the question/overview pair →
`actions: [{click: '.q-dialog button', text: 'Minimize'}]`; backlog graph → `actions: [{click: 'button', text: 'Graph'}]`;
transcript → `actions: [{scroll_into_view: '.side-pane *', text: 'Transcript'}]`. The transcript reload fallback
becomes a retry of the request. REST captures default to `max_height` 4000 and the stored limits (400 KB), which is the
README rule. The demo Forge finds Edge itself; the script passes `--browser $Browser` to `forge serve` when `-Browser`
is given and no longer needs the second port. `-CaptureOnly` keeps working (it posts to the kept instance). The script
always runs this checkout's build, so it doesn't need to support Forges without the route.

### 8.2 Docs

- `README.md` feature tour: a "Screenshots and app previews" section with one image: a transcript showing a
  `screenshot` entry. The script seeds it without an agent: a REST capture of a demo page (`POST …/screenshots`), then
  a `screenshot` entry pointing at that shot written into Prime's transcript file while Forge is stopped (the script
  already writes Prime's transcript as a file), so the chat shows the thumbnail. fake-claude stays as it is.
- `AGENTS.md`: when to take screenshots: coders after visible UI changes (build first: `cargo build -p forge-app` and
  `npm run build` in `ui/`, since `app_start` builds nothing; then `app_start`, capture the changed screen, look at it,
  mention the shot in the `end_turn` summary), reviewers for UI diffs; Forge's own pages only as the agent's role.
  The Screenshots section says the script uses the REST route. The built-in role texts (`worker_types/coder.md`,
  `reviewer.md`) get one project-agnostic sentence each ("If the project defines an app and the change is visible,
  look at it: `app_start`, then `screenshot`").
- `docs/projects-api.md`: the routes, the `app` setting, the MCP tools, the events.
- `docs/screenshots.md` (new subsystem doc): the security model and threat model of 3.3/3.4, limits (stored versus
  agent copy), timeouts, quotas, the port range note, troubleshooting ("no browser", "capacity busy", blocked
  requests), and the finding of the manual Claude Code check (12, step 5).
- `ARCHITECTURE.md`: the `screenshot/` module, `app_instances`, capture tokens and the marker.
- `CONTRIBUTING.md`: the browser requirement for screenshots, the env-gated integration test.

## 9. Tests

Engine, unit (`screenshot/tests.rs`):

- `policy`: routes accepted (`#/runs/x`, `/api/health`, `/p/<id>`), refused (`//evil.com`, `/\evil`, `http://…`,
  `javascript:`, `file:///c:/`, whitespace, control chars, a `#` that changes the origin after parsing); `decide`
  allows the exact origin only (other port → block, `localhost` versus `127.0.0.1` → block, https → block).
- `ws`: handshake against the in-test server half, masking, 16/64-bit lengths, fragmentation, ping/pong, close; SHA-1
  test vectors.
- IHDR parsing; scale computation for the stored and the agent limits; the UA template.
- **The flow against a fake DevTools endpoint** (`fake.rs`: a tokio listener speaking the WS server half and a scripted
  CDP; `capture_on(endpoint)` bypasses the launch):
  - on `Page.navigate` it pauses the page itself, a same-origin script and `https://example.com/track.js`; asserts
    `continueRequest` carries the capture header for the first two and `failRequest` for the external one; the result
    has `blocked == ["https://example.com/track.js"]`;
  - **child targets**: it sends `Target.attachedToTarget` for an `iframe` and a `worker` with
    `waitingForDebugger: true`; asserts that `Fetch.enable` and `Target.setAutoAttach` are sent on each child session
    **before** `Runtime.runIfWaitingForDebugger`; then pauses requests on those sessions (one to Forge's origin, one
    external) and asserts the header on the first and `failRequest` on the second;
  - a `service_worker` target is closed and reported; an unknown target type fails the capture with `Policy`; a popup
    `page` target is closed;
  - `Network.webSocketCreated` to another origin fails the capture;
  - a redirect to an external host is blocked; `wait_for` timeout; navigation error; the overall timeout reports its
    phase; an oversized frame is refused;
  - downscaling: the first `captureScreenshot` answers 600 KB, the retry a small PNG; with `agent_copy`, a second
    capture at the agent scale.
- `browser`: discovery order with a fake path list; `NoBrowser` message.
- `store`: quotas per exec, per turn, per run; startup cleanup removes only `shot-*` dirs in `tmp/`.

App instances need a real HTTP server started by a command, and no test may depend on tools outside the repo (Python,
Node, `nc`). `forge-engine` has no binary, but `forge-app` has `forge`, available to its integration tests as
`CARGO_BIN_EXE_forge`. So the instance tests live in `crates/forge-app/tests/app_instances.rs` and the app *is*
`forge serve` (the Forge-on-Forge case): an `AppInstances` with a temp data dir (a unique folder the test deletes) and
a port range the test passes in (a random 20-port window in 21000-29999). The app setting sets
`FORGE_KNOWLEDGE_MODEL_DIR` to a path below a file, so **no test downloads anything**. Cases: start → ready → GET works
→ stop (the PID is gone); `app_start`-style wait returns `starting` when the wait is shorter than readiness, and `wait`
then sees `ready`; readiness timeout (`ready_path` answering 404 → failed with the log tail); the process exits early;
`max_instances`; lifetime expiry; the owner's end stops it; inherited `FORGE_*` not passed (the test sets a
`FORGE_PORT` in its own env and the child doesn't see it), explicit `FORGE_KNOWLEDGE_MODEL_DIR` passed; a denylisted
name in `app.env` is rejected; seed failure stops the instance. Unit tests in `app_setting.rs` for
`validate`/`apply_patch`/templates/denylist, and in `app_instances.rs` for port allocation.

Server:

- `route_policy.rs`: rows for the 11 new routes.
- `mcp_surfaces.rs`: tool names (`screenshot` on all three; `app_start`, `app_wait`, `app_stop`, `app_list`,
  `app_logs` on Prime and `/mcp-human`); the two-block image result and the `isError` text on `Busy`/timeout through a
  fake capturer.
- `access_control.rs`:
  - a capture token reads `GET /api/runs` as the granted role and gets 403 on `POST /api/runs`;
  - **`POST /api/auth/logout` with a capture token → 403** (the check sits before the early return);
  - open mode: a capture token is read-only there too;
  - expiry and revocation after the capture; a worker's grant is a viewer; a REST caller's grant carries their own
    username (`/api/auth/me` with the recorded header);
  - **marker**: a request with `User-Agent: … ForgeCapture/<n>` and no token → 403, in open mode, on `/api/runs`, on
    the static UI and on `/p/<id>`; with a token for another nonce → 403; with the matching token → passes;
  - **`/mcp/{project}` and `/mcp-human` called with a capture token → 401**.

Integration with a real browser, env-gated: `crates/forge-engine/tests/screenshot_browser.rs`, `#[ignore]` and run only
when `FORGE_TEST_BROWSER=1` and a browser is found. It serves a local page (tokio listener) with an `<img>` from
`http://example.invalid/`, a `fetch` to `http://127.0.0.1:<other port>/`, a dedicated worker that fetches
`http://127.0.0.1:<other port>/w`, and a sandboxed `<iframe srcdoc>` that loads an external image; captures with crop
and `wait_for`; asserts a valid PNG under the limit, all external/foreign URLs in `blocked`, the marker in the UA the
local server saw (also from the worker), the browser PID gone and the profile dir deleted. No network needed (all of
them are blocked).

UI: `ui/tests` for the new helpers. No test needs Claude, a login or the network.

## 10. Security summary

| threat | answer |
|---|---|
| agent screenshots an arbitrary/external URL | no API accepts a URL; route/path checks; one allowed origin; Fetch on every target; dead proxy and resolver rules |
| requests from iframes/workers escape interception | auto-attach with `waitForDebuggerOnStart` on every target; service workers bypassed and closed; unknown targets fail the capture; the marker guard refuses anything from the capture browser without its token |
| open mode turns a tokenless request into admin | the marker guard runs before `identify`, on every route |
| agent reads data beyond its role | capture principal = caller's own identity; workers are viewers |
| page or click changes state | capture principal can only GET/HEAD, on every `/api` path |
| token leaks or is replayed elsewhere | in memory, per capture, header-only, bound to the marker nonce, ≤ timeout + 10 s, revoked at the end; not accepted by MCP, webhooks or `/p/` |
| local file access | no `file:` targets; Chromium blocks http→file; downloads denied; origin re-checked after load |
| another local service on another port | different origin → blocked by Fetch; WebSockets detected and the capture failed (after the fact); for instance targets this enforces scope, not confinement (3.4 threat model) |
| runaway processes | `process::spawn` job objects, PIDs only, timeouts, lifetimes, owner hooks, shutdown; profile and instance dirs cleaned at startup |
| app reachable from the network | loopback check after readiness |
| stalled turns | every tool returns within 90 s |
| disk/CPU abuse | size limits, quotas, 2 concurrent browsers, ≤ N instances per project, log cap |

## 11. Not in this design

- Arbitrary URLs, other hosts, other users' sessions, uploads of files into pages, agent-supplied JavaScript.
- Tiles (one tall capture as several image blocks); crop instead.
- Video, GIFs, visual diffing against a baseline, mobile emulation beyond width/scale.
- App instances that outlive their owner's turn, shared between agents, or reachable from other machines; a proxy that
  exposes them through Forge's origin; per-project port sub-ranges.
- Building the app before starting it.
- App tools for the overseer (it has no project); it can screenshot Forge routes only.
- Orphaned instances after a Forge crash on Unix (Windows job objects cover it).
- Docker/compose-based apps (the start command may call them, but Forge doesn't manage containers).
- Confining a hostile agent's own app code (3.4 threat model).

## 12. Incremental plan (one commit each)

1. **engine: screenshot policy and WebSocket codec**: `screenshot/{policy,ws}.rs` + tests; layering rule.
2. **engine: CDP client and capture flow**: `cdp.rs`, `targets.rs`, `page.rs`, `browser.rs`, `mod.rs`; the fake
   DevTools endpoint tests (blocked external request, child iframe/worker targets, service worker, unknown target,
   WebSocket detection, timeouts, downscaling, agent copy); `CaptureConfig` setter; the env-gated real-browser test.
3. **engine: screenshot store**: `store.rs`, quotas (exec, turn, run, day), startup cleanup, `LogBody::Screenshot`,
   `Engine::capture`/`shots`/`set_capturer`.
4. **server: capture tokens, marker guard and the screenshot routes**: `AuthMethod::Capture`, the read-only check
   before the early return, `capture_marker` middleware, `screenshot_api.rs`, error mapping, `route_policy.rs` and
   `access_control.rs` tests; `forge serve --browser`.
5. **server: `screenshot` MCP tool**: image content in `rpc.rs`, the toolset on three surfaces, the agent copy,
   transcript entries, events, `mcp_surfaces.rs`. **Manual check, once:** a near-400 KB image block through Claude
   Code's MCP tool output; if it doesn't fit, lower `AgentImageLimits.bytes` to what does. The finding goes into
   `docs/screenshots.md` (created in this step with the security model).
6. **engine: the `app` setting**: `app_setting.rs` (denylist, templates), `Project.app`, patch, projects API;
   `docs/projects-api.md`.
7. **engine: app instances**: `app_instances.rs` (background readiness, `wait`), ports (`--app-ports`, default
   21000-21999), hooks (agent node, `finish_run`, chat turn, shutdown), startup cleanup,
   `forge-app/tests/app_instances.rs` (no downloads).
8. **server: app tools and routes**: `app_api.rs`, the five MCP tools with the 90 s bound, rows in both safety nets;
   screenshots of instances (marker without token).
9. **ui: screenshots, pins, app settings and instances**: types, transcript/log thumbnails, run-view list,
   `PinTarget::Screenshot`, settings section; `ui/tests`.
10. **scripts: screenshots.ps1 uses the screenshot route**: remove its DevTools code; seed the README screenshot entry;
    regenerate images; check sizes and content.
11. **docs**: README section + screenshot, AGENTS.md (when to screenshot, build first), role texts, ARCHITECTURE.md,
    CONTRIBUTING.md, the rest of `docs/screenshots.md`.

Each step builds and passes its targeted tests on its own (`cargo test -p forge-engine screenshot`, `-p forge-server
--test route_policy --test mcp_surfaces --test access_control`, `-p forge-app --test app_instances`, `npm test` in
`ui/`). Docs that follow a step's code go into that step's commit; step 11 is the cross-cutting rest.

## 13. Open questions

None open. Answers from the round 1 review:

1. Agent roles: workers viewer, Prime and overseer `prime_role` (agreed).
2. WebSockets: detected via `Network.webSocketCreated` and the capture failed; documented as detection after the fact,
   with the threat model of 3.4 (agreed).
3. Port range: one Forge-wide range, no per-project sub-ranges; default moved to 21000-21999 (review point 6d).
4. App-instance tests run `forge serve` through `CARGO_BIN_EXE_forge`, with no downloads (point 3).
