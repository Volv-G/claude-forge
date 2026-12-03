# Interactive pages

An agent (Prime, or a pipeline agent / worker) creates a small React page that is
**pinned to a project**, has its **own secret link**, lets every element send
**events** to target agents, and that agents change **live**: shared state and
source updates reach every open viewer immediately.

Code: `crates/forge-engine/src/pages.rs` (model, state ops, events),
`crates/forge-server/src/pages_api.rs` (HTTP, SSE, MCP tools, `page.html`),
`ui/src/pages-runtime/` (browser runtime, built to `pages-runtime.js`),
`ui/src/components/PagesSection.tsx` / `PageView.tsx` (Forge UI).
Events: [events.md](events.md).

## Model

`data/projects/<id>/pages/<page-id>/`:

| file | content |
|---|---|
| `page.json` | `{ id, title, current_version, targets, share_secret, created_by, created_at, updated_at }` |
| `v<N>.tsx` | every source version (kept forever). Rollback = a **new** version copying an old one |
| `state.json` | the shared JSON state (object, ≤ 1 MB) |

`id` is a slug (`[a-z0-9_-]`, max 64). `targets` (default `["prime"]`) are the
recipients its events may go to (`prime`, `worker:<name>`, `worker:<name>@<worktree>`).
Page events are published on the project's event bus with source
`{kind: page, id: <page id>}`; the bus delivers them to the targets (Prime now,
workers through the trigger system). Source ≤ 256 KB.

## Source format

A TSX module that may import **only** `react` and `forge`:

```tsx
import { useForgeState, emit, Ask, Button } from "forge";

export default function Page() {
  const items = useForgeState<string[]>("items", []);
  return (
    <div>
      <Ask id="q1" prompt="Ask the project anything" />
      <Button event="add_item" data={{ name: "next" }}>Add item</Button>
      <ul>{items.map((t, i) => <li key={i}>{t}</li>)}</ul>
    </div>
  );
}
```

Runtime API (`forge`):

* `useForgeState(path?, default?)`: value at a dotted path of the shared state
  (`""` = everything); re-renders on change.
* `emit(type, data?, { targets? })`: sends an event. The type is prefixed `page.`
  when missing and validated like every event type; `data` ≤ 16 KB; `targets`
  must be within the page's allowed targets (default: all of them). Resolves to
  the **event id** (a truthy string) or `false` when it could not be sent.
* `<Ask id prompt placeholder? multiline? />`: text box + Send; emits
  `page.question` `{id, text}` and shows `state.answers[id]` when an agent sets it.
  Until then it shows the delivery status ("delivered to Prime…", "Prime is
  thinking…").
* `<Button event data? targets?>`: emits on click and shows the event's status
  (sending… / sent / working / done) next to the button while it is in flight.
* The runtime also reports compile errors and uncaught runtime errors as
  `page.error` `{kind: "compile"|"runtime", message, version, stack}` to the page's
  targets (once per distinct error); agents read them with `page_events`.

The source is compiled in the browser with sucrase (`typescript` + `jsx` +
`imports` transforms, classic JSX runtime) and evaluated with a `require` that
only knows `react` and `forge`. The server additionally refuses sources without
`export default`, with other imports (`from "x"`, `import "x"`, `require("x")`) or
with `import(`. The real compile happens in the viewer.

### State ops

`patch_page_state` / `PATCH …/state` apply `ops: [{ op, path, value? }]` atomically
(nothing changes if one fails) and broadcast the new state. Paths are dotted;
numeric segments index arrays; `""` is the root.

| op | effect |
|---|---|
| `set` | value at path; missing objects are created; array index = length appends; root must stay an object |
| `merge` | deep-merge an object into the object at path (created if missing) |
| `append` | push onto the array at path (created if missing) |
| `remove` | delete the key / array element (missing: no-op) |

Same implementation in Rust (`pages::apply_ops`) and the runtime
(`ui/src/pages-runtime/patch.ts`); both are unit-tested with the same cases.

## Serving and security

Page code is agent-written and untrusted.

* `GET /p/{project}/{page}/{secret}` (app root, i.e. `/forge/p/...` behind IIS)
  serves the page document. No session auth: **anyone with the link can open it**.
  The secret is checked in constant time; any mismatch is `404`.
  The secret is per page; *Regenerate* (UI, `share_page(regenerate: true)`) makes
  a new one and old links stop working at once (open viewers get `revoked`).
* The document carries
  `Content-Security-Policy: sandbox allow-scripts allow-forms allow-popups; default-src 'self' blob: data:; script-src 'self' 'unsafe-eval' blob:; connect-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'`,
  `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`. `sandbox`
  without `allow-same-origin` gives the document an **opaque origin** even when
  opened top-level: page code never gets the viewer's Forge cookies and cannot
  read `/api` responses. (`unsafe-eval` is for the in-browser compiler.) Inside
  Forge the page is embedded in `<iframe sandbox="allow-scripts allow-forms allow-popups">`.
* `pages-runtime.js` is a classic IIFE script served from the UI folder (module
  scripts would need CORS from the opaque origin). React and the compiler are
  bundled; nothing comes from a CDN.
* Page endpoints, all authorized by the secret in the URL and the **only** ones
  that answer CORS (`Access-Control-Allow-Origin: null`, no credentials; also
  for `OPTIONS` and for `404`s):

  | endpoint | |
  |---|---|
  | `GET …/{secret}/source` | `{id, title, version, targets, source}` |
  | `GET …/{secret}/state` | the shared state |
  | `GET …/{secret}/stream` | SSE: `hello {version}`, `state` (full state), `source {version, title}`, `revoked` (stream ends), plus the activity events below |
  | `POST …/{secret}/events` | `{type, data?, targets?}` → `202 {ok, id}` |

* Limits: event data 16 KB (request body 64 KB), **30 events per minute per page
  and client IP** (`429`), state 1 MB, source 256 KB.
* Events from link visitors have actor `{kind: guest, name: "guest"}`; targets
  outside the page's allowed set are refused (`400`). Visitors can only emit
  `page.*` types.

## Activity indicators

So that people see something is happening, the page header (Forge's in-app header
and the standalone slim header) shows:

* the **target agents' status**: `Prime · working` (animated dot), `idle`,
  `queued (n)`; for worker targets the worker instance (busy / idle);
* **event delivery**: each event sent from the page goes `sent` → `delivered`
  (`started a turn` / `steered in` / `queued` for the next turn) → `<agent> is
  working` → `done` / `failed`. A *queued* worker run stays `delivered` until it
  ends. A chip shows the newest event; the *Activity* popover lists the last 10;
* `updated 3 s ago` when someone (an agent) patched the state or source.

Backend: `forge_engine::deliveries::Deliveries` (in memory, 20 records per page;
recorded by `Events::publish` for page events with targets, advanced by
`ChatManager` when it hands the event over, when Prime's turn starts/ends and
when the worker run ends) and `ChatManager::target_states`. The page's SSE
stream (public and Forge-UI) carries only non-sensitive fields of THIS page:

| SSE event | payload |
|---|---|
| `activity` (at connect) | `{agents: [{target, state: working|idle, queued}], deliveries: [...]}` |
| `agents` (when it changes, polled every 2 s) | `{agents: [...]}` |
| `delivery` | `{id, type, target, status: sent|delivered|working|done|failed, how: started|steered|queued|null, sent, updated}` |

No transcripts, costs, event data or other pages' events. Agents should still
write results into the state promptly; the indicators only show that they work.

## Forge UI

The project panel has a **Pages** section (title, version, last event time).
Opening a page (project panel, run, or a share link pasted in chat) goes to the
in-app route `#/projects/<id>/pages/<page>`, rendered inside the normal layout:
the top bar (Projects / Runs), the breadcrumb `<Project> › Pages › <title>` and
the page header with the activity indicators; the page itself fills the rest of
the viewport in the sandboxed iframe (no double scrollbars). The **details
drawer** (toggle in the header: share link with copy / open / regenerate,
version history with view / roll back, live events, shared state) is open beside
the page on desktop (the choice is remembered) and closed on phones, where it
slides over the page.

Users who can manage the project get a **⋯** menu on each Pages row and in the
page header with **Rename…** (title only; the page id, routes and share link
stay) and **Delete…** (asks for confirmation: the share link stops working and
the state and events are removed; from the page view it returns to the project).

A share link opened top-level (`/p/<project>/<page>/<secret>`) stays a standalone
document for guests, with a slim Forge header: title, the same activity
indicators and an *Open in Forge* link to the in-app route (it leads to the login
for non-users; a session can't be detected from the opaque-origin document, so
the link is always shown). The header is Forge's runtime code, rendered only
top-level; the page code is unchanged and still sandboxed (opaque origin, no
session).

## Agent tools

On Prime's MCP server and on the per-execution endpoint pipeline agents get
(`/mcp-human`, scoped to the run's project; runs without a project are refused):

`create_page(id, title, source, targets?)`, `update_page_source(id, source, title?)`,
`patch_page_state(id, ops)`, `get_page(id)`, `list_pages`, `page_events(id, limit?)`,
`rollback_page(id, version)`, `delete_page(id)`, `share_page(id, regenerate?)`.

There is no separate rename tool: to rename without a new version, call
`update_page_source` with `title` (it does add a version); users rename or delete
a page from the UI.

Tools return `share_path` (`p/<project>/<page>/<secret>`): open it below Forge's
base URL (`https://host/forge/<share_path>`).

## REST (session auth, `/api/projects/{id}/pages…`)

```
GET    /pages                              -> { pages: PageSummary[] }
POST   /pages {id,title,source,targets?}   -> PageDetail            (operator)
GET    /pages/{page}                       -> PageDetail (source, state, versions)
PATCH  /pages/{page} {title}               -> PageDetail            (operator; title only, 1-120 chars; id and share link stay)
DELETE /pages/{page}                                                (operator)
PUT    /pages/{page}/source {source,title?} -> PageDetail           (operator)
GET    /pages/{page}/versions/{n}          -> { version, source }
POST   /pages/{page}/rollback {version}    -> PageDetail            (operator)
POST   /pages/{page}/share/regenerate      -> PageDetail            (operator)
PATCH  /pages/{page}/state {ops}           -> new state             (operator)
GET    /pages/{page}/events                -> { events }  recent page events
GET    /pages/{page}/stream                (SSE: state, source, share, event, revoked)
```

`PageSummary` = `{ id, title, current_version, targets, created_by, created_at, updated_at, share_path, last_event }`.

## Limits of this version

Visitor identity is always `guest` (no signed identity token from the Forge UI);
the in-browser compile is not validated on the server, so a broken source goes
live and is reported through `page.error`; worker delivery of page events depends
on the trigger system.
