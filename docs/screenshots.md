# Screenshots and throwaway app instances

Agents can look at what they build. Two capabilities, both usable by Prime, the overseer (screenshots only) and pipeline
agents through their MCP endpoints, and by people through the REST API:

- **`screenshot`** renders a page of this Forge, or a path of a running app instance of the project, in a headless
  Microsoft Edge or Google Chrome and returns the PNG: to an agent as an image it can see, and as a stored artifact
  that shows up in the run log or chat transcript.
- **App instances** (`app_start`, `app_wait`, `app_stop`, `app_list`, `app_logs`) start a temporary instance of the
  project's app, defined by the project setting `app`, on a free loopback port.

The design and its reasoning: [design/screenshots-and-app-instances.md](design/screenshots-and-app-instances.md). Routes,
tools and the setting: [projects-api.md](projects-api.md#screenshots).

## Scope

The screenshot tool captures only:

1. **routes of this Forge** (`#/…` or `/…`), rendered as the caller's own identity and role, and
2. **paths of an app instance this Forge started** for the caller's project.

No API takes a URL. There are no external hosts, no other local services, no `file://`.

## Whose eyes

A capture of a Forge route is a real browser session against this Forge, authenticated with a **capture token**
(`forge_cap_…`) minted for that one capture:

| caller | identity | role |
|---|---|---|
| REST user | the same user | the user's role |
| Prime (`/mcp/{project}`) | `prime:<project>` | `forge serve --prime-role` |
| the overseer | `overseer` | `--prime-role` |
| pipeline agents and workers (`/mcp-human`) | `agent:<run>/<exec>` | viewer (runs record no user) |

The token lives in memory only, expires after the capture's time limit plus 10 s and is revoked when the capture ends. It
is **read-only** on every `/api` path (any method but `GET`/`HEAD` gets 403, `/api/auth/logout` included), it reaches
the browser only as an `Authorization` header that Forge adds to requests to its own origin (never in a URL, the DOM or
the PNG), and the MCP endpoints, webhooks and `/p/` pages don't accept it. An instance capture gets no token.

## Keeping the browser inside the allowed origin

Each capture has exactly one allowed origin: Forge's loopback address (`http://127.0.0.1:<port>`) or the instance's
(`http://127.0.0.1:<instance port>`). Five layers:

1. **Input.** A route/path must start with `/` or `#`, not `//`, with no backslash, whitespace or control characters.
   Forge builds the URL and checks that its origin didn't change.
2. **One origin.** Not even another loopback port, `localhost` for `127.0.0.1` or `https` for `http`.
3. **DevTools request interception on every target.** Fetch interception on the page, and auto-attach (paused until
   set up) on every iframe and worker so their requests are intercepted too; dedicated workers' requests go through the
   page's interception. Service workers are bypassed and closed; popups are closed; any other target type fails the
   capture. Every paused request to another origin fails with `BlockedByClient` and is reported in `blocked`
   (redirects pause again, so a redirect to an external host is blocked too). Downloads are denied.
4. **Browser flags** for what interception can't see: a dead proxy and a resolver that resolves nothing but
   `127.0.0.1`, WebRTC limited, background networking, sync, extensions and component updates off. WebSockets to
   another origin are detected and fail the capture (after the fact: detection, not prevention).
5. **The capture marker.** The browser's user agent ends with `ForgeCapture/<nonce>`, a new nonce per capture. The
   outermost layer of the whole Forge app (API, UI, `/p/`, MCP, webhooks) refuses any request with that marker unless it
   carries the live capture token of the same nonce. A request that slipped past interception gets 403, never the
   open-mode `local` admin. The same marker protects Forge during instance captures.

After loading, the page's `location.origin` must still be the allowed origin.

No caller-supplied JavaScript runs: waiting, cropping, hiding, clicking and scrolling are declarative options evaluated
by fixed functions of Forge with the options as JSON arguments. Clicks can't change data because the capture principal
is read-only.

**Threat model.** The hard boundary is Forge's routes and the capture token: Forge renders only its own UI and pages
there, the UI opens no WebSockets, pages are limited by `connect-src 'self'`, and the token is read-only, short-lived,
header-only and bound to one capture's marker. For instance targets the page code is the project's, usually written by
the same agent, which usually has a shell: the browser limits enforce the agreed scope (no external hosts, no other
local services through the tool) and keep the capture token safe; they don't confine a hostile agent.

## Options

All optional except the target (`route`, or `instance` + `path`):

| option | default | range |
|---|---|---|
| `width`, `height` | 1280, 800 | 320..4000, 200..4000 (viewport, CSS px; wide viewports let a whole graph fit at zoom 1) |
| `scale` | 1 | 0.5..3 (device scale) |
| `wait_for` | none | CSS selector to wait for |
| `wait_timeout_ms` | 10000 | ..30000 |
| `settle_ms` | 500 | ..5000 (after loading and actions) |
| `actions` | none | up to 5: `{"click": sel, "text"?: prefix}` or `{"scroll_into_view": sel, "text"?: prefix}`; `"optional": true` skips a step that matches nothing |
| `hide` | none | up to 10 selectors set to `display: none` |
| `crop` | none | `{"selector", "text"?, "padding"? (..200)}`: the box around the matching elements |
| `full_page` | false | the whole document (up to `max_height`) |
| `max_height` | 1600 (MCP), 4000 (REST) | 100..8000 CSS px |
| `title` | none | a caption (≤ 200 characters) |

`text` means "of the elements matching the selector, those whose trimmed text starts with it". Selectors and texts
are at most 500 characters.

## Limits

- **The stored image** (what people view, link and pin): at most 400 KB and 4096 px on the long side. Forge recaptures
  at a lower scale until it fits (`scale × sqrt(limit / size) × 0.9`, at most 3 retries, floor 0.25); when even the
  floor is too big, the capture fails and suggests a crop or a smaller `max_height`.
- **The agent's copy** (the MCP image block): the model sees images downscaled to about 1568 px on the long side and
  about 1.15 megapixels, so Forge captures a separate copy within those limits (and 400 KB) when the stored image is
  bigger; the result text reports `agent_size` and `agent_scale` and links the full image. For readable text, crop to
  the element or keep the height under ~1600 px.
- **Time:** at most 2 browsers run at once Forge-wide; a capture waits at most 10 s for a slot ("screenshot capacity
  busy, try again in a few seconds") and takes at most 60 s from launch to close (the timeout names the phase:
  starting the browser, loading the page, waiting for `wait_for`, running the actions, capturing). The MCP call returns
  within about 70 s.
- **Quotas** (failed captures don't count): 20 per agent turn or chat turn, 100 per run, 200 REST captures per project
  and UTC day.

## Where shots go

| scope | directory | made by |
|---|---|---|
| a run | `<data>/runs/<id>/shots/` | pipeline agents and workers (the execution is recorded) |
| a project | `<data>/projects/<id>/shots/` | Prime and REST callers |
| the overseer | `<data>/overseer/shots/` | the overseer |

Each holds `<uuid>.png` and `shots.jsonl`. A screenshot an agent takes also appears as a `screenshot` entry in its run
log (agents) or chat transcript (Prime, the overseer), with a thumbnail in the UI. The run view's details pane lists the screenshots of
the selected execution; a shot can be pinned (`screenshot:<scope>/<id>`, the result's `pin_ref`), and the pins list
shows its thumbnail. Browser profiles are fresh per capture
(`shots/tmp/shot-<uuid>/`), deleted afterwards; ones left by a crash are deleted at startup.

The browser is started by Forge through its process helper (a job object on Windows, a process group on Unix) and
stopped by that handle: `Browser.close`, then the process tree is killed after 2 s. Nothing is ever killed by image
name.

## App instances

The project setting `app` (REST: `PATCH /api/projects/{id}` with `{"app": {...}}`):

| field | default | meaning |
|---|---|---|
| `start` | none (no app) | bash; must contain `{{ port }}`; runs what is there, **builds nothing** |
| `ready_path` | `/` | a `GET` must answer 2xx/3xx |
| `ready_timeout_secs` | 60 | 5..300 |
| `env` | `{}` | extra variables (templates allowed) |
| `seed` | none | bash, run once after ready (`{{ url }}`) |
| `seed_timeout_secs` | 120 | 5..600 |
| `cwd` | `worktree` | `worktree` (the caller's checkout) or `workspace` |
| `max_lifetime_mins` | 30 | 1..480 |
| `max_instances` | 2 | 1..10 per project |

Templates: `{{ port }}`, `{{ host }}` (always `127.0.0.1`), `{{ url }}`, `{{ instance.id }}`, `{{ instance.dir }}`
(a fresh per-instance folder), `{{ worktree.path }}` (the chosen cwd).

The environment of an instance is Forge's own **minus every `FORGE_*` variable**, plus `TEMP`/`TMP` (the instance's
`tmp/`), `PORT` and `APP_URL`, then `app.env`. `app.env` may set `FORGE_*` names except the ones Forge sets for its own
executions (`FORGE_RUN_ID`, `FORGE_EXECUTION_ID`, `FORGE_PROJECT`, `FORGE_WORKSPACE`, `FORGE_WORKTREE`,
`FORGE_WORKTREE_PATH`, `FORGE_WORKDIR`, `FORGE_OUTPUTS_DIR`, `FORGE_TOOLCHAIN`, `FORGE_GRANT`, `FORGE_PARSE_FILE`,
`FORGE_CMD_*`) and any name containing `TOKEN` or `MCP`.

Lifecycle: `app_start` returns once the process runs and waits up to 90 s for readiness; `status` is `ready`,
`failed` (with the last 40 log lines), or `starting`/`seeding` when the wait ran out (then call `app_wait`). After
readiness Forge checks that the app does **not** answer on the machine's network address (it must bind `127.0.0.1`);
then the seed runs. An instance stops at the first of: `app_stop`, its owner's end (the agent's turn, Prime's chat
turn, the run finishing), `max_lifetime_mins`, Forge's shutdown. Its log (capped at 5 MB) stays viewable for 10 minutes
after it stopped; then its folder is deleted. Agents may stop only instances they started; Prime any of its project.

Ports come from `forge serve --app-ports <lo>-<hi>` (`FORGE_APP_PORTS`, default `21000-21999`, below the Linux
ephemeral range 32768-60999 and Windows' 49152-65535; at most 1000 ports, from 1024). Allocation probes each port with
a bind; a range inside an ephemeral range still works but collides more often. A race with other software shows up as a
readiness failure ("port in use?").

**Forge as its own app** (this repository's project setting, not a built-in): start this checkout's build with a fresh
data dir, the fake Claude CLI of `scripts/screenshots/` and no embedding model download:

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
    FORGE_KNOWLEDGE_MODEL_DIR: "{{ instance.dir }}/no-model/none"   # below a file: never downloaded
    FORGE_DEMO_STATE: "{{ instance.dir }}/fake-state"
  ready_path: /api/health
  cwd: worktree
```

## Browser

`forge serve --browser <path>` (`FORGE_BROWSER`) names the browser; otherwise Forge looks for Microsoft Edge, then
Google Chrome (Windows: under Program Files and `%LOCALAPPDATA%`; macOS: the app bundles; elsewhere `microsoft-edge`,
`google-chrome`, `chromium` on PATH), on every capture, so a browser installed later is found.

## Troubleshooting

- **"no browser for screenshots"**: install Edge or Chrome, or pass `--browser`.
- **"screenshot capacity busy"**: two captures are running; try again in a few seconds.
- **"screenshot timed out while loading the page"** and nothing reached the server: on one machine Chromium stalled
  every request of a profile kept on a particular volume (a build-cache drive); with the data dir (where profiles go)
  on the system drive it worked. The real-browser test puts its profile under `FORGE_TEST_BROWSER_DIR` or the home
  directory for that reason.
- **`blocked` lists URLs**: the page tried to load something from another origin (a CDN font, an analytics script).
  Shots still succeed; serve those assets from the app itself if they matter for the picture.
- **An instance fails with "listens on all interfaces"**: bind the app to `{{ host }}` (127.0.0.1).
- **Open: what Claude Code does with large image results** of MCP tools (design step 5) is not measured yet: the
  account that built this had no Claude Code CLI installed. The agent copy is capped at 400 KB; if a client drops or
  truncates the image block, lower `AgentImageLimits.bytes` in `crates/forge-engine/src/screenshot/mod.rs` and note the
  finding here.

## Tests

Unit tests (`crates/forge-engine/src/screenshot/tests.rs`) cover the origin policy, the WebSocket codec, PNG sizes, the
scale math, the store and the whole capture flow against a fake DevTools endpoint (`fake.rs`): blocked external
requests, the token header, child iframe/worker targets set up before they run, service workers, unknown targets,
popups, WebSockets, redirects, timeouts, downscaling and the agent copy. Server tests
(`crates/forge-server/tests/it/screenshots.rs`) use a fake capturer for the token, the marker, the routes, quotas and the
MCP result. App instances are tested with `forge serve` as the app (`crates/forge-app/tests/app_instances.rs`).

The real-browser test is ignored by default:

```
FORGE_TEST_BROWSER=1 cargo test -p forge-engine --test it screenshot_browser -- --ignored
```
