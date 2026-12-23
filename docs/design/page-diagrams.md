# Editable diagrams in interactive pages

Status: built (see Implementation notes at the end for what differs from this design).

## Problem

Agents build pages where the user draws a system diagram (boxes, arrows, groups) and an agent reads it, comments on
it or draws one back. One project already has a capable editor of this kind: about 2,000 lines of minified TSX pasted into
each page that needs it (the original `practice` page, a `diagram-test` page and read-only copies on review pages).
Every other agent would have to rewrite or copy that editor, at up to 78 KB of page source each time (the limit is 256 KB),
with its own ad-hoc format. There is also no way to persist an edit: a page can't write its shared state (details below).

Goal: a standard page tool in the `forge` module, `<Diagram>` plus `useDiagram()` and a few pure helpers, with a small,
stable, versioned JSON format that agents can write, read and patch, and a way to save the user's edits into page state.

## How it works today

### Forge's page SDK

- `ui/src/pages-runtime/runtime.tsx` builds the `forge` module (`forgeModule`, line 602): `useForgeState`, `emit`,
  `Button`, `Ask`, `AttachBox`, `useAttachments`, `attach`, `attachData`, `removeAttachment`, `useSpeech`, `Dictate`.
  The page TSX is compiled in the browser with sucrase (`compile.ts`) and may import only `react` and `forge`.
- State is **read-only for the page**. `useForgeState(path)` reads the in-memory copy that `/state` and the SSE `state` event
  fill. The page's public endpoints (`pages_api.rs`, routes at line 804) are `source`, `state` (GET), `stream` and `events`
  (POST). Only agents (`patch_page_state`) and operators (`PATCH /api/projects/{id}/pages/{page}/state`, `patch_state_api`)
  change state. The ops (`set`, `merge`, `append`, `remove`) are applied atomically by `forge_engine::pages::apply_ops` and,
  identically, by `pages-runtime/patch.ts`. State is at most 1 MB (`MAX_STATE_BYTES`).
- The page is sandboxed with an opaque origin and no network beyond its own link. Uploads and dictation go through
  the Forge UI that frames it: page → host messages `{forge: "page-host", v: 1, type, …}` (`pages-runtime/host.ts`
  `HostLink`), checked by `util/pageHost.ts` `parsePageMessage` and executed by `state/usePageHost.ts` with the signed-in
  operator's session. On the share link, or in a parent that doesn't answer the handshake, these features are disabled and
  carry a `reason` (`NO_FORGE_REASON`). The diagram design reuses this pattern.
- The page document uses `color-scheme: light dark` (`forge-server/src/page.html`), and the Forge UI follows
  `prefers-color-scheme` (`ui/src/styles.css`). So "match Forge's theme" means following `prefers-color-scheme`.
- The iframe is `sandbox="allow-scripts allow-forms allow-popups"` (`PageView.tsx:357`), and the document CSP is
  `sandbox allow-scripts allow-forms allow-popups`. Neither has `allow-downloads` or `allow-same-origin`.
- UI tests run with `node --test tests/*.test.ts` (Node 24 type stripping). Node can't load `.tsx`, which is why every
  tested module under `ui/src` is plain `.ts` (`host.ts`, `patch.ts`, `util/pageSpeech.ts`).
- Bundle: the deployed `pages-runtime.js` is 448 KB minified, 122 KB gzipped (React, ReactDOM and sucrase make up most of
  it).

### The original editor (studied read-only; no content copied)

This describes the structure only, with generic examples.

**Stored shape** (`dgNormalize`, version 1, short keys):

```json
{ "v": 1,
  "n": [{ "i": "web", "t": "Web app", "s": "client", "x": 120, "y": 80 }],
  "e": [{ "i": "e1", "a": "web", "b": "api", "l": "HTTPS" }],
  "g": [{ "i": "g1", "t": "Backend", "m": ["api", "db"] }] }
```

- Nodes: `i` id (`[A-Za-z0-9_-]{1,12}`), `t` text (max 120, may contain line breaks), `s` shape, and `x`/`y` (the
  **centre**, rounded) that may be missing. **Size is never stored**: `dgNodeSize` computes it from the text (canvas
  `measureText`, 13px system-ui, with a 7.2 px/char fallback) plus per-shape padding and minimum sizes.
- Shapes (`DG_SHAPES`): `svc` (service), `store` (database), `queue`, `client`, `decision` (diamond), `ext` (external),
  `api` (API / interface, a wider shape with its own edge clipping), `layer` (a "software layer" bar). Edges are clipped to
  each shape's outline (`dgClip`).
- Edges: `a` → `b`, optional label `l` (max 60). There are no self-loops, no duplicate `a>b` pairs and no edge kinds.
- Groups: `g` with caption `t` (max 60) and members `m`. Groups are flat (no nesting), a node belongs to at most one
  group, and a group has at least one member. Group boxes are computed from member bounds and never stored.
- Limits: 40 nodes, 80 edges, 8 groups, 8 KB.
- `dgNormalize` is lenient: it silently drops anything invalid and returns `{v:1,n:[],e:[]}` for garbage.

**Editing** (`DiagramEditor`): add a node by double-clicking the canvas or with the `+` buttons (one per shape, including
"+ API" and "+ Layer"). Selecting a node shows dots on its four sides (`dgAnchors`): clicking a dot adds a connected node
downstream, at a free spot (`dgNewNodeAt`, `dgFreeSpot`). Dragging a dot onto a node connects the two; dropping it on empty
space creates a node there. Nodes can be dragged; multi-selection works with Shift/Ctrl-click or a Shift-drag marquee. Labels are
edited in place (double-click or Enter; Enter commits, Shift+Enter adds a line). The bar above the canvas changes the
shape, reverses or deletes an edge, and groups, ungroups or removes nodes from a group; dragging a group caption moves the
whole group, and a node dropped on a group joins it. The Delete key removes the selection, Ctrl+Z / Ctrl+Y undo and redo
(snapshot history, 50 steps), the wheel zooms and dragging the background pans.
Nodes can't be resized. There is no export: no SVG or PNG code.

**Layout**: `dgAutoLayout` runs a layered layout (`dgLayerLayout`, or `dgCompoundLayout` when there are groups), picks LR or TB by
aspect ratio, routes edges as polylines and places edge labels so they avoid nodes. It runs when any node lacks coordinates,
so agent-written diagrams without positions still render.

**Persistence and the agent**: the editor holds the diagram in React state. The `practice` page seeds it from
`state.diagram` (written by the agent) and tries to keep a copy in `localStorage`. In the sandbox (opaque origin) `localStorage`
throws, and the code swallows the error, so that copy never persists. The agent receives the diagram only when the user
presses send: the page `emit`s `page.answer` with `diagram` (the short-key JSON) and drops it if the event would exceed
~15.5 KB. The agent keeps its own copies in state (`diagram`, and on review pages `user_diagram` and
`reference.diagrams[].diagram`, often without coordinates), and those pages render them read-only with
`DiagramView`.

What carries over: the shape set, centre coordinates with computed sizes, side ports, "drag a port to connect or create",
group behaviour, the layered auto-layout for coordinate-less diagrams, and lenient loading. What doesn't: the short keys
(hard for agents to read), the tiny limits, saving that doesn't work, and the missing export.

## Options considered

**A. Component library.**
1. *Plain SVG + pointer events, our own code* (chosen). Diagrams here are small (tens of nodes). The original editor proved the
   interactions fit in a few thousand unminified lines, and every piece can be a pure function tested with `node --test`.
   Estimated +36 KB minified, +12 KB gzipped (see Bundle size).
2. *`@xyflow/react`* (already used by the Forge UI's pipeline graph). Rejected: it adds ~150 KB minified plus CSS, the
   page runtime would have to inject that CSS, and its document model (React Flow nodes) would leak into the stored
   format.
3. *`@dagrejs/dagre` only for layout* (already a dependency). Rejected for now: +49 KB minified, +17 KB gzipped, which is
   more than the whole component, for graphs where a simple layered layout is enough. It stays the fallback if our layout
   proves poor (Open questions).

**B. Saving edits** (a page can't write state today).
1. *Through the Forge host* (chosen): a new page → host message `state.patch {req, ops}`. The Forge UI applies it through
   the existing operator route `PATCH /api/projects/{id}/pages/{page}/state` (`patch_state_api`) with the signed-in
   user's session. This adds no new server route. The route already lets any operator change this state through the API
   (and agents through `patch_page_state`); no Forge UI screen calls it today (the details drawer shows the state
   read-only, `PageView.tsx:305`). **What is new:** the page now changes its own state with the operator's session
   without the operator acting on that write. It can only touch its own page's state. On the share link, saving is
   disabled with a reason, as uploads and dictation are.
2. *A public `PATCH …/{secret}/state`*. Rejected: anyone with the link (guests) could rewrite state that agents rely on,
   such as `answers`. Making it safe needs per-path write permissions, which is a bigger design.
3. *Events only* (the page emits each edit and an agent patches state). Rejected: one agent turn per edit.

**C. Concurrent edits** (an agent patches while the user edits).
1. *Last writer wins*. Rejected: an agent appending a node would be overwritten by the next autosave.
2. *A revision counter*. Rejected: agents would have to remember to bump it.
3. *Compare-and-set with a new `test` op, plus a three-way merge by element id* (chosen). Each save sends
   `[{op:"test", path, value: <what the page last saw>}, {op:"set", path, value: <new doc>}]`, which is atomic, so a
   concurrent agent change makes the save fail instead of being lost. The page then merges and retries. Agents need
   to do nothing special.

**D. Export download.** The sandbox has no `allow-downloads`, so `<a download>` in the page is blocked (Chrome and
Firefox honour the flag).
1. *Show the PNG/SVG in a panel* (chosen): an `<img>` the user can right-click → "Save image as…" (a browser action,
   which the sandbox doesn't block), plus the SVG source in a read-only box with a select-all button. Programmatic
   `diagramToSvg` / `diagramToPng` let a page hand the image to agents with `attachData` (inside Forge).
2. *A host `download` message* (the Forge UI saves the blob). Deferred: SVG from untrusted page code would need a
   sanitizer, and a page could trigger downloads. Open question.

**E. Where the component lives.** `forge` module, as `ui/src/pages-runtime/diagram/*.ts`, all plain `.ts`: the view uses
`React.createElement` (aliased `h`) instead of JSX so that `node --test` can import it and render it with
`react-dom/server`. Keeping the editor in page source was rejected because it is the problem we are solving.

## Design

### 1. Document format `forge.diagram` v1

```json
{
  "format": "forge.diagram",
  "version": 1,
  "title": "Checkout",
  "direction": "LR",
  "nodes": [
    { "id": "web", "kind": "client",   "label": "Web app",    "x": 80,  "y": 60 },
    { "id": "api", "kind": "api",      "label": "Orders API", "x": 280, "y": 60, "w": 140, "h": 48 },
    { "id": "db",  "kind": "database", "label": "Orders DB",  "x": 480, "y": 60, "data": { "tech": "Postgres" } }
  ],
  "edges": [
    { "id": "e1", "from": "web", "to": "api", "label": "HTTPS" },
    { "id": "e2", "from": "api", "to": "db",  "kind": "async", "fromPort": "r", "toPort": "l" }
  ],
  "groups": [ { "id": "backend", "label": "Backend", "members": ["api", "db"] } ],
  "meta": { "source": "agent" }
}
```

| field | rule |
|---|---|
| `format`, `version` | `"forge.diagram"`, `1`. A missing `format` is accepted when `nodes` is an array; `version` greater than 1 is an error ("made by a newer Forge"): the component renders what it understands **read-only and never autosaves or overwrites it** (no save is scheduled, `setDoc` is refused, and the toolbar's edit buttons are hidden) |
| `title` | optional string ≤ 120 |
| `direction` | optional `"LR"` or `"TB"`: the auto-layout hint (default `LR`) |
| `nodes[].id` | `^[A-Za-z0-9_]+(-[A-Za-z0-9_]+)*$`, ≤ 40 chars, unique **across** nodes, edges and groups (one namespace, so a selection or a merge entry is never ambiguous). No leading or trailing `-` and no `--`, so the text form's arrows stay unambiguous. Legacy ids (`[A-Za-z0-9_-]{1,12}`, with nodes and edges in separate namespaces) that break either rule are rewritten by the converter (section 8). Every generated id (`n1…`, `e1…`, `g1…`, duplicates, merge renames) is the first one free across all three collections |
| `nodes[].kind` | a registered kind (built-ins below, or the page's own). Default `service`. An unknown kind is a **warning**: it is kept and drawn as `service`, so a newer page version's kinds survive an older one |
| `nodes[].label` | string ≤ 200, may contain `\n`; may be empty |
| `nodes[].x`, `y` | optional, the node's **centre**, finite, \|v\| ≤ 100 000, rounded to integers on save. Missing on any node → auto-layout places it (see 5) |
| `nodes[].w`, `h` | optional, 20–2000. Missing → the kind's default size grown to fit the label (like the original editor). Set by resizing |
| `nodes[].data` | optional JSON object ≤ 2 KB serialized, for the page's own use (shown nowhere by default) |
| `edges[]` | `id`, `from`, `to` (existing node ids, `from ≠ to`), optional `label` ≤ 120, `kind` (`flow` default: solid arrow; `async`: dashed arrow; `both`: arrows at both ends; `line`: no arrow), optional `fromPort`/`toPort` (a port id of the node's kind; missing = the edge is clipped to the outline along the centre line), `data` ≤ 2 KB. Duplicates (same `from`, `to` and `kind`) are an error |
| `groups[]` | `id`, `label` ≤ 120, `members` (node ids, ≥ 1), `data` ≤ 2 KB. Flat: a node is in at most one group. The box is computed from the members (padding 16, caption row 20) and never stored |
| `meta` | optional JSON object ≤ 4 KB for the page (for example who generated it); the component never writes it |
| limits | ≤ 300 nodes, ≤ 600 edges, ≤ 50 groups, ≤ 128 KB serialized (state is 1 MB; this leaves room for several diagrams plus other state) |

Unknown top-level or element fields are dropped with a warning (forward compatibility comes from `version`, not from
silently kept junk).

**Built-in kinds** (the original editor's eight plus `note`), each with a shape outline used for drawing, edge clipping and export:

| kind | outline | default size | legacy `s` |
|---|---|---|---|
| `service` | rounded rect | 120×48 | `svc` |
| `database` | cylinder | 110×60 | `store` |
| `queue` | rounded rect with stripes at the ends | 130×44 | `queue` |
| `client` | ellipse | 120×48 | `client` |
| `decision` | diamond | 120×72 | `decision` |
| `external` | dashed rect | 120×48 | `ext` |
| `api` | hexagon (the original editor's API outline) | 140×48 | `api` |
| `layer` | wide flat bar | 260×36 | `layer` |
| `note` | folded-corner rect, no fill | 140×56 | — |

Every built-in kind has four ports `t`, `r`, `b`, `l` (side midpoints).

### 2. Module layout (`ui/src/pages-runtime/diagram/`, all `.ts`, pure unless noted)

| file | content |
|---|---|
| `format.ts` | types (`DiagramDoc`, `DiagramNode`, `DiagramEdge`, `DiagramGroup`, `Issue = {path, message}`), limits, `validateDiagram(input) → {ok, doc, errors, warnings}`; `doc` is the best-effort normalized document (offending elements dropped) so the editor can still show something |
| `parse.ts` | `parseDiagram(input: unknown)`: dispatches by shape: a `forge.diagram` object → `validateDiagram`; the original editor's legacy short-key object → `fromLegacy` → validate; a string → `diagramFromText` → validate; `null`/`undefined` → an empty doc |
| `legacy.ts` | `fromLegacy(v1)`: the converter (section 8) |
| `text.ts` | `diagramFromText(text) → {doc, errors}` and `diagramToText(doc, opts?)` (section 4) |
| `kinds.ts` | the built-in kind table, `resolveKinds(custom)`, outline geometry (`outlinePath`, `clipToOutline`, `portPoint`), `nodeSize(node, kind, measure)` |
| `layout.ts` | `layoutDiagram(doc, {direction?, mode: "missing"|"all", measure?})` (section 5) |
| `edit.ts` | edit operations `(doc, args) → {doc} | {error}` and the snapshot history (section 6) |
| `merge.ts` | `mergeDiagrams(base, mine, theirs) → {doc, conflicts}` and `rebaseHistory` (section 7) |
| `model.ts` | `renderModel(doc, kinds, theme, measure)`: the positioned primitives (outlines, labels, edge paths and arrowheads, group boxes, content bounds) that both the view and the exporters draw |
| `svg.ts` | `diagramToSvg(doc, opts?)`: an SVG string from `renderModel` (labels XML-escaped, explicit colours, no CSS or scripts); `diagramToPng(doc, opts?) → Promise<Blob>` (browser only: SVG → `Image` → `canvas.toBlob`) |
| `gesture.ts` | the editor's pointer/keyboard state machine: `(ui, event, ctx) → {ui, edit?}`, pure, so drag, connect, marquee and keys are unit-tested without a DOM |
| `view.ts` | React (via `h`): `DiagramCanvas` (SVG), the toolbar, the label editor (an HTML `<textarea>` overlaid at the label's position, not `foreignObject`, so exports stay clean), the export panel |
| `component.ts` | `Diagram` and `makeUseDiagram(store)`: the binding to page state, debounced saving and conflict handling, with the store injected (`useForgeState`, `patchForgeState`, the host's caps) so tests can pass a fake |
| `index.ts` | re-exports for `runtime.tsx` |

`runtime.tsx` adds `Diagram`, `useDiagram`, `parseDiagram`, `validateDiagram`, `diagramFromText`, `diagramToText`,
`layoutDiagram`, `diagramToSvg`, `diagramToPng` and `patchForgeState` to `forgeModule`. Styles for the toolbar and
panels go in `page.html` (`.forge-diagram*`, reusing `.forge-btn`); the SVG itself uses explicit attributes only.

### 3. Component API

```tsx
import { Diagram } from "forge";
export default function Page() {
  return <Diagram path="diagram" height={480} toolbar={{ share: { event: "diagram_shared", label: "Send to agent" } }} />;
}
```

```ts
type DiagramInput = DiagramDoc | LegacyDiagram | string | null;

<Diagram
  path?: string              // bind to shared state at this path: load, autosave, merge (the usual way)
  value?: DiagramInput       // controlled value (instead of path)
  defaultValue?: DiagramInput // uncontrolled start value (instead of path)
  onChange?: (doc: DiagramDoc) => void   // debounced: changeDelay ms after the last edit, at most maxWait
  changeDelay?: number       // default 600 ms
  readOnly?: boolean         // view only: select, pan, zoom, export; no toolbar edit buttons
  kinds?: Record<string, NodeKindDef>  // extra or overridden kinds
  toolbar?: boolean | {
    kinds?: string[]         // which "+ Kind" buttons (default: all with inToolbar !== false)
    layout?: boolean; fit?: boolean; undo?: boolean; group?: boolean; export?: boolean;  // default true
    share?: { event: string; label?: string; data?: Record<string, unknown> }        // optional, see below
  }
  theme?: "auto" | "light" | "dark"   // auto = prefers-color-scheme, like Forge and page.html
  height?: number | string   // default 420; width is 100%
  fit?: "contain" | "none"   // initial view: fit the content (default) or 1:1 at the origin
  autoLayout?: "missing" | "always" | "never"   // default "missing"
  direction?: "LR" | "TB"    // overrides doc.direction for auto-layout
  onSelect?: (sel: { nodes: string[]; edges: string[]; groups: string[] }) => void
  className?: string; style?: React.CSSProperties
/>

type NodeKindDef = {
  label: string;                         // button and menu name
  shape?: "rect"|"round"|"cylinder"|"ellipse"|"diamond"|"hexagon"|"bar"|"note"|"dashed";  // default "round"
  size?: { w: number; h: number }; minSize?: { w: number; h: number };
  ports?: { id: string; x: number; y: number }[];   // fractions 0..1 of the box; default t, r, b, l
  style?: { fill?: string; stroke?: string; text?: string; dash?: string };
  render?: (p: { node: DiagramNode; w: number; h: number; theme: DiagramTheme; selected: boolean }) => React.ReactNode;
  inToolbar?: boolean;
};

useDiagram(path: string, opts?: { changeDelay?: number }) → {
  doc: DiagramDoc;                       // normalized, laid out where positions were missing
  setDoc(next: DiagramDoc | ((d: DiagramDoc) => DiagramDoc)): void;   // goes through the same save path
  issues: { errors: Issue[]; warnings: Issue[] };
  status: "saved" | "saving" | "unsaved" | "local" | "error";        // local: can't save here (share link)
  reason?: string;                       // why "local" or "error"
  flush(): Promise<void>;                // save now
}

patchForgeState(ops: StateOp[]) → Promise<void>   // general: the same ops as patch_page_state, through the host
```

- Exactly one of `path`, `value`, `defaultValue` is expected. `path` is the recommended form; `value` + `onChange`
  is for pages that keep the doc elsewhere (for example inside a larger object they save themselves).
- A custom `render` draws inside a `<g>` whose origin is the node's top-left corner. The outline `shape` is still used for
  edge clipping, hit testing and the exports (which can't run React; documented).
- Several `<Diagram>`s on one page are independent; SVG ids (arrow markers) are made unique with `React.useId`.
- **Share**: `toolbar.share` adds a button that `emit`s `share.event` with
  `{...share.data, path, text, nodes: n, edges: n, truncated: bool}`. The size cap is in **bytes**, not characters:
  `shareData(doc, extra, maxBytes)` (pure, in `text.ts`) builds the whole `data` object and measures
  `new TextEncoder().encode(JSON.stringify(data)).length`, which counts JSON escaping (`\n`, quotes) and multi-byte
  UTF-8. Budget: `MAX_EVENT_DATA_BYTES` (16 KB, `validate.ts`) minus a 512-byte margin. When the data is too large it
  drops whole lines from the end of `text` (binary search on the line count), and the last line says how much was left
  out (`%% … 12 more nodes, 30 more edges`), with `truncated: true`. If `share.data` alone leaves no room for a header
  line, the button shows the error "Share data is too large" and sends nothing. The agent reads the full JSON with
  `get_page`. Pages that don't want Share omit it.
- **Status line** under the canvas: "Saved", "Saving…", "Unsaved changes" (with a retry button on error), or for `local`
  "Not saved: open this page in Forge while signed in to save" (the share link). Validation errors in agent-written
  input show as a collapsible notice ("2 problems in the diagram: edges[1].to: unknown node `cache` …").
- **Agent-visible errors**: when the loaded value has errors, the component reports them once per distinct set as
  `page.error {kind: "diagram", path, message}` through the runtime's existing `report` (runtime.tsx:607). `report`'s
  `kind` type widens to `"compile" | "runtime" | "diagram"`, and for `diagram` the dedup key is
  `diagram:<version>:<path>:<message>`, so two diagrams on one page each report. Agents are already taught to check
  `page_events` after changing a page. (This does not cover an agent's own failed `patch_page_state`: that error comes
  back from the tool call itself; see the agent recipes in section 7.)

### 4. Text form (Mermaid-like subset) and `diagramToText`

For agents that generate diagrams and for compact prompts. Grammar, one statement per line:

```
flow LR                          %% header, optional: flow|graph|flowchart, then LR|TB (default LR)
title Checkout                   %% optional
web[Web app]:client              %% node: id, optional [label] or ["label with ] or | chars"], optional :kind
api["Orders API"]:api
db[(Orders DB)]                  %% shortcuts on input only: [( )] database, { } decision
web --> api : HTTPS              %% edge; label also as  web -->|HTTPS| api
api -.-> queue[Events]:queue     %% dashed = async; endpoints may declare nodes inline
api <--> cache                   %% both;  a --- b  line
web --> api --> db               %% chains
subgraph backend [Backend]       %% group; members are the nodes declared or referenced inside
  api
  db
end
%% comment (also # comment)
```

- A `%%` comment may also end a line, as in the example. Ids follow the format's id rule; arrows must not be glued to an id that ends in `-`, so `a-->b` parses as `a --> b`.
- **Kind vs. label.** A kind is a `:` **glued** to the end of a node reference (directly after the id or after the
  closing `]`, `)]` or `}`), followed by a bare kind name (`[a-z][a-z0-9_-]*`). An edge label suffix is ` : ` with
  **whitespace before the colon**, after the last endpoint, and the rest of the line (to a `%%`) is the label. So:
  - `a --> b:api : HTTPS` → node `b` of kind `api`, edge label "HTTPS";
  - `a --> b : x` → label "x";
  - `a --> b: x` (the Mermaid habit: glued colon, space, word) is not valid kind syntax, because a kind must follow the
    colon directly. If `x` is a registered kind, the parser reads it as the kind and warns
    (`line 3: "b: x" read as kind x; write "b:x" for a kind or "b : x" for a label`). Otherwise it reads it as the label
    with the warning `line 3: read "x" as the edge label; write "b : x"`.
  - `a --> b:xyz` with an unregistered `xyz` → kind `xyz` kept with the unknown-kind warning, as in the JSON format.
  - Labels containing ` : ` use the `-->|label|` form or quotes: `a --> b : "ratio 1 : 2"`.
- Errors carry line numbers: `line 4: unknown arrow "->"; use -->, -.->, <--> or ---`, `line 9: nested subgraph is not
  supported`, `line 12: "end" without "subgraph"`. A node referenced before its declaration is fine; a label given twice
  for the same id is a warning (the last one wins).
- `diagramFromText` produces a doc without positions (laid out on load), with edge ids `e1`, `e2`, … in order, and
  group ids taken from `subgraph`. Each generated edge id is the first `eN` free across all collections, so a node
  named `e1` makes the first edge `e2`.
- `diagramToText(doc, {maxChars?, data?: boolean})` writes the canonical form: header, title, nodes in document order
  (`id[label]:kind`, `:kind` omitted for `service`, quoted when needed, `\n` written as `\n`), edges as
  `from -->|label| to` (Mermaid syntax, so models already know it), then groups. With `maxChars` it cuts on a line
  boundary and appends `%% … 12 more nodes, 30 more edges`. `data: true` adds `%% web: {"tech":"…"}` lines.
  Positions and sizes are not in the text.

Round trips (tested): canonical text → doc → text is the identity; doc → text → doc keeps ids, kinds, labels, edge
kinds, edge order and groups, and loses positions, sizes, ports, `data` and edge ids (renumbered).

### 5. Auto-layout (`layout.ts`)

A small layered layout for graphs of up to a few hundred nodes, deterministic so it can be tested:

1. Sizes from `nodeSize` (the label measured with the injected `measure`; in the browser a canvas `measureText` at
   13px system-ui, in tests the 7.2 px/char estimate, the same as the original editor's fallback).
2. Break cycles: a DFS in document order reverses back edges, for ranking only.
3. Rank by longest path; isolated nodes go to rank 0.
4. Order within ranks: start in document order, then four barycenter sweeps (down, up, down, up). Members of one
   group are kept contiguous by sorting on (the group's mean barycenter, the node's barycenter).
5. Coordinates: ranks 90 px apart along `direction` (LR: x, TB: y), nodes 40 px apart within a rank, and a 24 px extra
   gap at group boundaries plus room for the caption. Each rank is centred.
6. Edges are drawn straight and clipped to the outlines (or from or to a port when one is set). Parallel edges between
   the same pair bow apart as quadratic curves, and labels sit at the midpoint on a background box. No polyline
   routing in v1 (non-goal).

Modes: `all` re-lays out everything (the toolbar's "Auto layout" button, one undo step). `missing` keeps positioned nodes
where they are: if none are positioned it runs a full layout; otherwise each unpositioned node goes next to its first
positioned neighbour, on the side given by `direction`, at the first free spot (a spiral search over the bounding
boxes, as in the original editor's `dgFreeSpot`), and with no neighbour below the content. This is what makes "the agent appends
a node" look right.

### 6. Editing

All operations are pure functions in `edit.ts`, returning `{doc}` or `{error: "At most 300 nodes"}` (the error is
shown in the status line for 3 s). The view and the gesture machine call them.

| operation | rule |
|---|---|
| `addNode(kind, at?, label?)` | new id `n1`, `n2`, … (the first free across nodes, edges and groups; a group named `n1` makes the new node `n2`), default label = the kind's label; `at` = the given point or a free spot near the view centre |
| `addConnectedNode(from, port)` | a new node of the same kind beside the port, an edge from → new, and the new node joins `from`'s group (as in the original editor) |
| `moveNodes(ids, dx, dy)` | rounded; a single node dropped inside another group's box joins it, and dragged fully out of its own group's box it leaves (`dropJoin`, as in the original editor) |
| `resizeNode(id, w, h, anchor)` | clamped to `minSize`, keeping the opposite corner fixed (the centre moves) |
| `connect(from, to, fromPort?, toPort?)` | new edge id `eN`, first free across all collections; refuses self-loops and duplicates (same `from`, `to`, `kind`) |
| `setLabel(target, text)` | trimmed, cut to the limit; an empty node label is allowed, an empty group label falls back to "Group" |
| `setKind(nodeIds, kind)`, `setEdgeKind(id, kind)`, `reverseEdge(id)` | |
| `deleteItems(sel)` | nodes take their edges and their group memberships with them, and a group left empty is removed. Deleting a group keeps its members unless `withMembers` |
| `group(nodeIds, label?)` | refused if a node is already in a group (message says which), or the limit is reached |
| `ungroup(groupId)`, `removeFromGroup(nodeIds)`, `duplicate(nodeIds)` | duplicate: offset +24/+24, copies edges between the copied nodes |

**History**: snapshots of the doc, at most 100, deep-equal pushes ignored. A drag or resize is a single step (pushed
on pointer up), and so is a label edit (pushed on commit).

**Gestures** (`gesture.ts`; the canvas is focusable, `tabIndex=0`):
- Click selects; Shift/Ctrl+click toggles; dragging the background pans; Shift+drag draws a marquee; Ctrl+wheel or
  the toolbar's +/− zoom (plain wheel scrolls the page, since the diagram sits inside a page); Fit button.
- Dragging a node moves it (with the selection) on an 8 px grid; Alt turns off snapping. A selected single node shows
  four corner resize handles and its ports. Dragging a port onto a node connects (the target port is the nearest one
  when the pointer is over a port, otherwise none). Dropping it on empty space creates a connected node there.
  Clicking a port runs `addConnectedNode`.
- Double-click: on empty canvas adds a node of the last used kind; on empty space inside a group's body (`gbody` hit) adds
  the node as a member of that group; on a node, edge or group header row (the 20 px caption row, caption text included, `group` hit) edits the label
  (Enter commits, Shift+Enter adds a line, Esc cancels; an empty text keeps the old label, except on an edge, where it
  removes the label; the editor is limited to the label's maximum, 120 characters for a group; one undo step; not in
  read-only). Enter/F2 on a selected node, edge or group opens the same editor, and a pencil button (`role=button`, `aria-label` "Rename group …", keyboard reachable, hidden when read-only) at the right end of each group header opens it without a double-click. The canvas captures the pointer on pointer down, so browsers retarget the `dblclick` to the `<svg>`; the view therefore resolves the hit with `document.elementFromPoint`, not `event.target`. There are no layers or lanes. Dragging a group caption moves the group.
- Keys: Delete/Backspace deletes; Ctrl+Z undoes; Ctrl+Shift+Z and Ctrl+Y redo; Enter/F2 edits the label; Esc
  cancels or clears the selection; the arrows move 8 px (Shift: 1 px); Ctrl+A selects all; Ctrl+D duplicates; Ctrl+G groups;
  Ctrl+Shift+G ungroups; Tab / Shift+Tab move the selection through the nodes in document order (keyboard access).
- Selection bar (above the canvas, like the original editor): kind menu for nodes, edge kind and reverse for edges, Group,
  Ungroup, Remove from group, Delete.
- Read-only: select, pan, zoom, Fit and Export only.

**Theme**: two palettes in `model.ts`, derived from `ui/src/styles.css` (dark: canvas `#0f1115`, node fill `#1c2030`,
stroke `#363c52`, text `#d9dce5`, accent `#d97757` for the selection, edges `#a3a9bb`; light: `#ffffff`, `#eef0f4`,
`#c9cdd8`, `#1d2130`, the same accent, `#444b5e`). `auto` follows `matchMedia("(prefers-color-scheme: dark)")` and
its changes. Exports use the palette that is on screen, with the canvas colour as the background (option
`background: "transparent"`).

### 7. Persistence, saving and conflicts

**Host channel, additive to `page-host` v1:**
- Page → host: `state.patch {req, ops, flush?}`, where `ops` has the same shape as `patch_page_state` (1–20 ops; the
  message is ≤ 512 KB serialized; paths ≤ 256 chars). `flush: true` marks the best-effort save when the page is leaving
  (see below).
- Host → page: `state.patched {req, ok, error?}`.
- `caps` gains `state: {enabled, reason?}`, disabled on the share link or without a handshake, with the reason
  "Saving needs Forge: open this page in Forge while signed in."
- **Compatibility with an older or cached Forge UI.** Such a host sends `caps` without `state`. In
  `pages-runtime/host.ts`, a new `parseStateCaps(d.state)` works like `parseSpeechCaps` (host.ts:62): a missing or
  malformed `state` becomes `{enabled: false, reason: "Saving needs a newer Forge: reload Forge."}`, and the rest of
  `caps` (uploads, speech) is still accepted. A bad `state` field never drops the whole message. The same holds for
  `state.patched`: an unknown reply to a pending `req` is ignored, and the request times out.
- `util/pageHost.ts` `parsePageMessage` checks the exact shape of `state.patch` (unknown fields, more than 20 ops or a
  too-large message: dropped). `state/usePageHost.ts` sends it through a new `api.patchPageState(project, page, ops)`
  to the **existing** `PATCH /api/projects/{id}/pages/{page}/state` (operator role) with the session of the user who
  is viewing the page. **The host never does more than that route allows.** If the route refuses the session (401
  signed out, 403 below operator, 404 page gone), the host answers `ok: false` with that error, and nothing is retried
  with other credentials. The host also refuses up front when it already knows the user can't (no operator role; in
  practice the iframe only renders for operators). Server errors come back as text (for example
  `op 0 (test at diagram): …`). Rate limit: 120 patches per minute per page load (the component's debounce makes 1–2
  per second the worst case); beyond that it answers `ok: false, error: "rate"`.
- `pages-runtime/host.ts` `HostLink` gains `patchState(ops) → Promise<void>` (it rejects with the error; times out
  after 30 s), and `runtime.tsx` exports it as `patchForgeState`.

**Trust.** There is no new route and no new role: the route already lets any operator change this page's state through
the API, and agents change it with `patch_page_state`. No Forge UI screen calls the route today; the details drawer
shows the state read-only. **The new capability:** the page's own code changes its page's state with the operator's
session, **without the operator acting on each write** (the user edits the diagram; the page decides what to write).
The limits: only its own page's state, only the four ops plus `test`, and only while a signed-in operator has the page
open in Forge. Agents read state written this way as page-written user data, the same as page events, and the docs say
so. This is the decision behind Open question 2 (answered: keep it general).

**New state op `test`** (Rust `forge_engine::pages::apply_one` and `pages-runtime/patch.ts`, tested with the same cases
in both): `{op: "test", path, value}` fails the whole patch with `value at \`diagram\` changed` unless the current value
deep-equals `value`. A missing path equals `null`. Numbers compare by value (`1` equals `1.0`, because serde_json keeps
integer and float apart). It changes nothing itself. Added to the `patch_page_state` tool's op enum, `docs/pages.md`'s
op table, and `mcp_surfaces.rs` if it pins the enum.

**The component's model** (`component.ts`, with `path`; a plain reducer, so it is tested without React):

- `server`: the raw value last known to be stored at `path`, with `serverDoc = parseDiagram(server)`.
- `base`: the doc that `local` is based on, as stored on the server (the last stored value).
- `local`: what is shown and edited, with its history. `dirty` = `local` is not deep-equal to `base`.
- `sent`: the doc of the save in flight, or none. **At most one save is in flight.**
- `readOnly` (the prop, or a doc with `version > 1`): no save is ever scheduled, and `setDoc` is refused with "This
  diagram is read-only".
- Loading: `local = base = layout(serverDoc, mode "missing")`. Layout and migration on load are **not** saved: the value
  at `path` stays what the agent or the original editor wrote until the user edits.
- **Save.** It is scheduled when `dirty` and no save is in flight: debounced (`changeDelay`, default 600 ms; at most
  3 s while edits keep coming), or at once on pointer up after a drag, and on blur. It sends
  `[test(path, server), set(path, local)]` and sets `sent = local`.
- **Save confirmed**: by the `ok` reply, **or** by an SSE state whose value at `path` deep-equals `sent` (the echo may
  arrive before the reply). The first of the two counts and the other is ignored. Then `server = sent`,
  `base = sent`, `sent = none`; `dirty` is recomputed as `local ≠ base`. If the user edited while the save was in flight,
  `local` still differs, so the next save is scheduled at once, with `test(path, sent)`. `local` is never replaced
  by `sent`, so in-flight edits are kept.
- **Not an echo**: an SSE value at `path` that deep-equals neither `server` nor `sent` is a remote change (below).
  One that equals `server` is ignored, since nothing changed at `path` (another part of the state changed).
- **Remote change**:
  - clean: `local = base = newServerDoc`, `server = new value`;
  - dirty: `local = mergeDiagrams(base, local, newServerDoc)`, `base = newServerDoc`, `server = new value`, then a save
    is scheduled. If a save was in flight, it will be refused by `test` (or it already succeeded before the remote change,
    in which case the merge base is still correct because `base` was set from the confirmation); a refused save goes to the
    rule below;
  - during a drag, resize or label edit: the newest remote value is held and applied when the gesture ends;
  - the undo/redo snapshots are rebased with the same merge (`rebaseHistory`), so undo reverts only the user's own edits
    and keeps the agent's;
  - when the merge had conflicts: "The agent changed 2 items you were editing; your version was kept." (4 s).
- **Save refused by `test`** (an agent changed the value first): `sent = none`. Wait for the SSE state that carries the
  agent's value (up to 2 s, otherwise re-fetch `/state`), merge as above, retry. After 3 refusals in a row the status
  becomes "error" with a Retry button, and the local doc is kept.
- **Leaving the page** (`pagehide`, `visibilitychange` to hidden): a **best-effort** flush. When the page moves inside
  the Forge app (the iframe goes away, the Forge UI stays), the host still finishes the request. When the tab or
  browser closes, the host's own `fetch` may be cancelled. So the host sends a flush request with `keepalive: true`
  when its body is under 64 KB (the browsers' keepalive limit), and as a normal request otherwise. A save can be up
  to about 2 × 128 KB because of the `test` value. **Edits from the last debounce window (about 0.6 s) or a large
  diagram's last save may be lost when the tab is closed**; the docs say so. The page message carries `flush: true`
  so that the host knows to use keepalive.
- Other errors (size limit, rate, network): `status: "error"` with the reason; the doc stays dirty and Retry saves again.
  Too-large docs are caught before sending (the 128 KB format limit), with the message "The diagram is too large to
  save (max 128 KB)".
- Share link (`caps.state.enabled === false`): edits work locally, `status: "local"`, and `onChange` and Share still
  work. Nothing is written.

**`mergeDiagrams(base, mine, theirs)`**, by id within nodes, edges and groups (whole elements, not fields):

| base | mine | theirs | result |
|---|---|---|---|
| a | a | b | b (only the agent changed it) |
| a | b | a | b |
| a | b | c | b, counted as a conflict (the user is looking at it) |
| a | deleted | a | deleted |
| a | deleted | c | c, conflict (a modified item beats a delete) |
| a | b | deleted | b, conflict |
| — | new | — | added |
| — | — | new | added; on an id clash with a different mine-new element, theirs is renamed `id-2` and its references are updated |

Scalars (`title`, `direction`, `meta`) follow the same rule. Order: theirs' order, then mine's new elements. The result is
then normalized: edges whose endpoints are gone are dropped, so are group members that are gone, and a node that ends up in two
groups stays in mine's group.

**How agents use it** (for the docs):
- *Draw*: **by default write JSON v1**, without positions, which the page lays out:
  `patch_page_state(page, [{op: "set", path: "diagram", value: {format: "forge.diagram", version: 1, nodes: [{id: "web", kind: "client", label: "Web app"}, …], edges: [{id: "e1", from: "web", to: "api"}, …]}}])`.
  The text form (`value: "flow LR\nweb[Web app]:client --> api[Orders API]:api --> db[(Orders DB)]"`) is for one-off
  drawings you won't patch later: until the user edits, the stored value stays a string.
- *Change*: when `get_page` shows a `forge.diagram` v1 object at the path, append or set elements, for example
  `{op: "append", path: "diagram.nodes", value: {id: "cache", kind: "database", label: "Cache"}}` plus an edge. The new
  node is placed next to its neighbour and merged into the user's open editor. **If the value is a string or another
  shape** (the text form, or an old short-key diagram), sub-path ops fail (`diagram.nodes` is not an array), so `set`
  the whole diagram as v1 JSON instead. Use `test` before a `set` if you must not overwrite the user's concurrent
  edit. Ids are stable, so refer to them.
- *Read*: `get_page(page)` → `state.diagram`. This is either the agent's own input (a string or a doc, if the user hasn't
  edited) or a `forge.diagram` v1 doc written by the page (user data). For a compact view, the page's Share event carries
  `diagramToText` output.
- *Errors*: a refused op comes back from `patch_page_state` itself. When the page can't read a stored value,
  `page_events` shows `page.error {kind: "diagram", …}`.

### 8. Migration of the original editor's pages

`fromLegacy` (in `legacy.ts`, applied automatically by `parseDiagram`, so any `<Diagram>` given the old value just works):

- Detection: an object with array `n` and no `format` (`v` is 1 or missing).
- Node `{i, t, s, x?, y?}` → `{id, label: t, kind: map(s), x, y}`. Coordinates are the centre in both formats, so they are
  copied unchanged. `w`/`h` are omitted: sizes keep being computed from the label, as in the original editor.
- `s` map: `svc→service`, `store→database`, `queue→queue`, `client→client`, `decision→decision`, `ext→external`,
  `api→api`, `layer→layer`; unknown or missing → `service` with a warning.
- Edge `{i, a, b, l?}` → `{id, from: a, to: b, label: l, kind: "flow"}`; group `{i, t, m}` → `{id, label: t, members: m}`.
- **Ids.** In the legacy format, nodes and edges have separate namespaces (`dgNormalize` keeps one set for each); only
  group ids are checked against both. So a node `e1` next to an edge `e1` is valid legacy data. v1 has one namespace,
  so `fromLegacy` renames ids in this order:
  1. ids that break the v1 id rule (a leading or trailing `-`, or `--`): runs of `-` → `_`;
  2. node ids keep priority (edges and groups refer to them); a clashing edge id becomes the first free `eN` across all
     collections, a clashing group id the first free `gN`;
  3. group member lists and edge endpoints are rewritten through the rename map.

  Each rename is a warning (`edges[0].id: renamed e1 → e2 (clashes with node e1)`). Everything else is kept, and
  invalid pieces are dropped with warnings, as `dgNormalize` did.
- **Empty labels.** Legacy drops nodes with an empty label; v1 allows them. This doesn't affect migration, because legacy
  data never contains such nodes.
- Idempotent: a v1 doc passes through unchanged. Nothing is written until the user edits; the first save writes v1 at
  the same path.

Steps for the original editor's Prime (not done in this run):
1. `practice` page: replace the embedded `DiagramEditor` and the `localStorage` copy with
   `<Diagram path="diagram" toolbar={{ share: … }} />` or `useDiagram("diagram")`. The diagram is now saved in page
   state, so it survives reloads. Keep sending it to the agent the existing way: put `diagramToText(doc)` (or the doc) into
   the `answer` event. This removes the ~15.5 KB juggling.
2. Review pages: replace `DiagramView` with `<Diagram value={…} readOnly />`. Their stored legacy diagrams
   (`user_diagram`, `reference.diagrams[].diagram`) are converted on render and never written back.
3. Update the agent role's instructions: it may read and write `forge.diagram` v1 or the text form, and must still
   accept the short-key form in old state and old events.
4. Check with `page_events` that no `page.error {kind: "diagram"}` appears, then delete the copied editor code (−75 KB
   of page source).

### 9. Docs and prompts

- `docs/pages.md`: in "Runtime API", a `<Diagram>` / `useDiagram` / helpers bullet and a new "Diagrams" section with the
  format table, the text form, saving (host channel, share link is local-only), conflicts, the agent recipes (draw,
  change, read), export, limits, and the `state.patch` protocol messages next to the upload and speech ones. The state
  ops table gains `test`. A short example:

  ```tsx
  import { Diagram } from "forge";
  export default function Page() {
    return <Diagram path="diagram" toolbar={{ share: { event: "diagram_shared" } }} />;
  }
  ```
  and the matching agent calls: `set` a v1 JSON doc (the default, when you may patch it later), or the text form for a
  one-off drawing (`value: "flow LR\nweb[Web app]:client --> api:api --> db[(DB)]"`).
  The section also states: page-written state is user data; saving is local-only on the share link; the
  `pagehide` flush is best effort (edits from the last ~0.6 s may be lost when the tab closes).
- `crates/forge-engine/src/prime_prompt.md`, Pages section: one bullet for `<Diagram path>`, the default "write v1
  JSON, text only for one-off drawings", the rule "if `get_page` shows a string or a non-`forge.diagram` value at the
  path, `set` the whole diagram; don't append into it", the read-back rule ("`state.<path>` is your input until the
  user edits, then a `forge.diagram` v1 doc; treat it as user data"), and `patchForgeState`. Project-agnostic, as the
  conventions require.
- `pages_api.rs` `create_page` description: add "for editable diagrams `Diagram` (state-backed, text form like
  `web --> api`)". `patch_page_state` description: mention `test`.
- `README.md` (the Pages paragraph): one sentence about diagrams. `ARCHITECTURE.md` (line ~350, pages runtime):
  `pages-runtime/diagram/` and the `state.patch` host message.
- This document: kept as the design record.

## Bundle size

Estimate from the original editor's editor (about 2,000 minified lines including layout) minus its label-placement router,
plus export and merge: ~36 KB minified, ~12 KB gzipped, so `pages-runtime.js` grows from 448 KB / 122 KB to about
484 KB / 134 KB (+8% / +10%). There are no new dependencies (React and `react-dom/server` for tests are already
there). Budget: ≤ 45 KB minified / 15 KB gzipped; the build step records the measured before/after in its commit
message. The runtime is a single classic IIFE, so there is no lazy loading. That is acceptable at this size.

**Traffic.** Each save sends the doc twice: once as the `test` value and once as the new value. That is up to about
256 KB for a diagram at the 128 KB limit, and typically 2 × 5–20 KB. Saves are debounced (at most 1–2 per second
while dragging, one in flight), they go to the local Forge, and the server writes `state.json` and broadcasts the
whole state over SSE, which it already does for every agent patch. A hash-based `test` would halve the upload but
needs canonical JSON in both Rust and TS; not worth it at this size.

## Testing

`node --test` (the repo's UI test runner) rather than vitest: the request asked for vitest, but `ui/` has no vitest or
jsdom, and adding them is a new heavy dev dependency for no gain. All logic is pure `.ts`, and rendering is checked with
`react-dom/server`. New files in `ui/tests/`:

| file | covers |
|---|---|
| `diagramFormat.test.ts` | valid doc passes unchanged; each rule fails with a clear `path` + message (duplicate id across collections, e.g. a node and an edge both `e1`; unknown endpoint, self-loop, duplicate edge, node in two groups, empty group, bad id, label/data/size limits, non-finite coordinates, `version: 2`); unknown kind and unknown fields are warnings; the best-effort `doc` drops only the offenders |
| `diagramText.test.ts` | the grammar (inline declarations, chains, both label syntaxes, shortcuts, quoting, comments, subgraph), errors with line numbers; **kind vs. label**: `a --> b:api : HTTPS` (kind + label), `a --> b : x` (label), `a --> b: x` with `x` registered (kind + warning) and unregistered (label + warning), `a --> b:xyz` (unknown kind warning), quoted label with ` : `; edge ids skip a node named `e1`; canonical text → doc → text identity, doc → text → doc structural equality, `maxChars` truncation line, `data` option, escaping of `]`, `\|` and `\n`; **`shareData`**: a non-ASCII, newline- and quote-heavy label set whose text is under 12 000 chars but over 16 KB as JSON bytes is cut on a line boundary, the serialized `data` (with `share.data`) fits the byte budget, `truncated` is set, and too-large `share.data` alone is refused |
| `diagramLegacy.test.ts` | a generic synthetic legacy fixture (web → API → DB with a group, some nodes without coordinates) → the expected v1 doc; every shape mapped; bad pieces dropped with warnings; **a node `e1` and an edge `e1`** (the edge becomes `e2`, with a rename warning), a group id clashing with a node, ids with `--` or a trailing `-`, references (edge endpoints, group members) following every rename; idempotence; `parseDiagram` dispatch (doc, legacy, string, null, garbage) |
| `diagramLayout.test.ts` | deterministic output; along `direction`, edges point forward except reversed cycle edges; no node boxes overlap; group members contiguous, and group boxes don't contain non-members in simple cases; `missing` mode keeps positioned nodes and places a new node next to its neighbour without overlap |
| `diagramEdit.test.ts` | every operation in section 6; generated ids are the first free across collections (`addNode` beside a group `n1`, `connect` beside a node `e1`, `duplicate`); cascades (delete a node → its edges and its emptied group), refusals with messages, drop-join/leave, resize anchoring, history push/undo/redo, the 100-step cap |
| `diagramMerge.test.ts` | every row of the merge table, the id clash rename, normalization after the merge, `rebaseHistory` (undo after an agent change keeps the agent's node) |
| `diagramGesture.test.ts` | the gesture machine: click/shift-click selection, node drag → one `moveNodes` step on pointer up, a port dragged to a node → `connect`, a port dragged to empty space → a connected node, marquee, double-click → add/edit, keys (Delete, Ctrl+Z/Y, arrows, Ctrl+G, Tab), read-only ignores edits |
| `diagramSvg.test.ts` | `diagramToSvg`: well-formed (balanced tags, one root, `xmlns`), labels escaped (a label `<script>` appears as text), no `<script>`, `on*` attributes or `foreignObject`, a viewBox equal to the content bounds plus margin, theme colours, unique marker ids |
| `diagramView.test.ts` | `renderToStaticMarkup` of `Diagram` (with a fake store) in edit and read-only mode: nodes, labels, edges, group captions and toolbar present or absent as expected, the validation notice for a bad value, the status line for `local` |
| `diagramComponent.test.ts` | the controller (a plain reducer, no React): load without writing; debounced save sends `[test(server), set(local)]`; only one save in flight; **edit during an in-flight save** (`ok` → `base = sent`, still dirty, the next save sends `test(sent)` and keeps the in-flight edit); **echo before the response** (the SSE value equal to `sent` confirms, the later `ok` changes nothing, no false remote change); an SSE update of another state key ignored; remote change while clean/dirty/dragging; a refused save → merge → retry; three refusals → error; `version: 2` and `readOnly` never save and refuse `setDoc`; `local` on the share link; the flush message carries `flush: true` |
| `pagesRuntime.test.ts` (extend) | `test` op cases, mirrored in Rust; `HostLink.patchState` request/answer/timeout/disabled; **caps from an older host** (no `state`, or a malformed one) → saving disabled with the reason, while uploads and speech stay as sent |
| `pageHost.test.ts` (extend) | `parsePageMessage` for `state.patch`: exact shape, op count, size, path length, `flush`; `caps` carries `state`; the host's handler answers `ok: false` with the route's error on 401/403/404 (a fake api) and uses keepalive only for flushes under 64 KB |
| `ui/e2e/diagram-dblclick.mjs` (not in `npm test`) | real Edge/Chrome through `playwright-core`: element under the caption bar is the group header, double-click on it opens the group editor and adds no node, the pencil opens it too (click and Enter), double-click on empty canvas adds a node, read-only has no pencil. Run: `cd ui; npm i --no-save playwright-core; npm run e2e:diagram` (`E2E_CHANNEL=chrome` for Chrome; no browser download). |
| `diagramView.test.ts` (also) | the `report` call for a bad value uses kind `diagram` and a key that includes the path (two diagrams on one page each report once) |
| Rust `forge-engine` `pages.rs` tests | the same `test` op cases, including `1` vs `1.0` and missing = `null`, and atomicity with a following `set` |

Manual check before finishing (recorded in the last step's summary, with a screenshot through `app_start` and
`screenshot`): on a demo page in Chrome or Edge and in Firefox, add, connect, group, resize and undo; reload, and the
diagram is still there; an agent `append`s a node while a node is being dragged, and both survive; PNG and SVG export;
the share link shows "Not saved"; and the step 0 sandbox facts below.

## Implementation steps (one commit each)

0. **Spike, no commit unless findings change the design**: in a test page on a local Forge (ports 7390–7399), confirm
   that `localStorage` throws in the sandbox, `<a download>` is blocked, right-click "Save image as" works on the
   export `<img>`, and `canvas.toBlob` after drawing a blob-URL SVG works (no tainting) in Chrome/Edge and Firefox. If
   PNG fails somewhere, the export panel shows "PNG export isn't available in this browser; use SVG" there.
1. `engine, ui: page state op test` (Rust + `patch.ts` + tests + `docs/pages.md` op table + tool description).
2. `ui: state.patch host message and patchForgeState` (`host.ts`, `pageHost.ts`, `usePageHost.ts`, `api` client, tests, docs).
3. `ui: forge.diagram format, legacy converter and text form` (`format.ts`, `parse.ts`, `legacy.ts`, `text.ts` + tests).
4. `ui: diagram kinds, layout and render model, SVG/PNG export` (+ tests). Also measure the layout on a synthetic
   40–60 node graph (with a few groups and a cycle): count crossings and overlaps and take a screenshot. Report it in
   the step summary, so that we can decide between our own layout and dagre (Open question 4) before step 6.
5. `ui: diagram edit operations, history and merge` (+ tests).
6. `ui: Diagram component and useDiagram` (`gesture.ts`, `view.ts`, `component.ts`, `runtime.tsx`, `page.html` styles +
   tests; bundle size measured).
7. `docs: diagrams in pages, Prime prompt and tool descriptions` (pages.md, prime_prompt.md, pages_api.rs descriptions,
   README, ARCHITECTURE).

## Non-goals

- Edge routing around nodes, waypoints, or orthogonal edges; edge label collision avoidance (the original editor has some of this;
  it can come later without a format change by adding an optional `points` field in v2).
- Nested groups (the format allows adding `parent` later), swimlanes, free shapes, images in nodes, rich text.
- Real-time co-editing between two users (the merge handles one user plus agents; two users editing at once also merge,
  but there's no presence or cursor display).
- Pinch-zoom and touch-specific gestures beyond what pointer events give (the toolbar's zoom buttons work on touch).
- Server-side validation or a Rust `diagramToText`: agents read JSON directly; the server stays format-agnostic.
- Saving from the share link (guests); a download button (see Open questions).
- Changing the original editor's pages (its Prime does that, see section 8).

## Open questions

Answered in review round 1:

1. **Guests on the share link can't save.** Decided: local-only on the share link is fine for v1.
2. **`patchForgeState` for every page.** Decided: keep it general. What this means is stated in section 7, "Trust": the
   page writes its own state with the operator's session without the operator acting on each write, within what the
   route allows that session.
3. **Download through the host** (a real "Download PNG" button with an SVG sanitizer). Deferred.

Still open:

4. **Layout quality.** Decided in step 4 from the 40–60 node measurement: keep our layered layout, or switch to
   `@dagrejs/dagre` (+17 KB gzipped).

## Implementation notes

What was built and where it departs from the text above.

- **Done as designed:** the `test` op (Rust and `patch.ts`), the `state.patch` / `state.patched` host messages and the `caps.state` field, the `forge.diagram`
  v1 format and validation, the legacy converter, the text form, kinds, layout, render model, SVG/PNG export, edit operations,
  history, merge, the gesture machine, the controller, the view, `<Diagram>`, `useDiagram`, `patchForgeState`.
- **Controller in its own file.** The save and merge logic is `diagram/controller.ts` (a class with injected timers), not part of
  `component.ts`, which only binds it to React. `component.ts` takes a `DiagramStore`, so a test passes a fake.
- **Arrowheads are paths, not SVG markers.** Both the view and the export draw each head as a small filled path, so there are no
  marker ids to make unique and nothing depends on `React.useId`.
- **A remote change supersedes a save in flight.** When the stored value changes to something that is not the doc being saved, the
  in-flight save is forgotten (its reply is ignored) and the next save tests against the new value. The design's "it will be refused by
  `test`" still holds on the server; the page just doesn't wait for the reply.
- **Tests run with `node --test`**, as the Testing section says. The `page.error` report of a bad stored value lives in the runtime and
  isn't covered by a test (the runtime needs a DOM); the issues it reports come from `validateDiagram`, which is.
- **Bundle size missed the budget.** Measured with `vite build -c vite.pages.config.ts`: `pages-runtime.js` goes from 448.5 KB / 122.6 KB
  gzipped to 519.0 KB / 146.2 KB (+70.5 KB / +23.6 KB), against an estimate of +36 KB / +12 KB and a budget of 45 KB / 15 KB. Most of it is
  the view, the edit operations and the text parser. Dagre (+17 KB gzipped) would make it worse, so this is the open point to
  decide: trim, or accept.
- **Layout (Open question 4).** The layered layout keeps 50 synthetic nodes (4 groups, cycles, 100 edges) free of overlaps; the edge
  crossings it leaves are printed by `ui/tests/diagramLayout.test.ts`. No screenshot was taken, so the choice against dagre rests on
  that count; edges are straight lines, with no routing around nodes.
- **Not verified in a browser:** pointer interaction, the label editor, the export panel, `canvas.toBlob` for PNG in Chrome, Edge and Firefox,
  the Forge-side `state.patch` handling against the real route, and step 0's sandbox facts (`localStorage`, `<a download>`, "Save image as").
