// The React view of the diagram: the SVG canvas, the toolbar, the label editor, the status line and the export
// panel. Written with `createElement` (no JSX) so node:test can load and render it with react-dom/server.
import * as React from "react";
import * as E from "./edit.ts";
import type { DiagramController, Snapshot } from "./controller.ts";
import { formatIssue, LIMITS } from "./format.ts";
import { fitView, initialUi, pruneSelection, step, zoomAt, selectionEmpty, type Ev, type Hit, type Ui, type View } from "./gesture.ts";
import { layoutDiagram } from "./layout.ts";
import { browserMeasure, GROUP_CAPTION, renderModel, textStartY, themeFor, type DiagramTheme } from "./model.ts";
import { LINE_HEIGHT, type KindRegistry, type Measure, type Point } from "./kinds.ts";
import { diagramToPng, diagramToSvg } from "./svg.ts";
import { shareData } from "./text.ts";

type Node = React.ReactNode;
// `createElement` with loose typing: the view builds many small elements.
const h = React.createElement as unknown as (type: unknown, props?: Record<string, unknown> | null, ...children: Node[]) => React.ReactElement;

export interface ToolbarOptions {
  kinds?: string[];
  layout?: boolean;
  fit?: boolean;
  undo?: boolean;
  group?: boolean;
  export?: boolean;
  share?: { event: string; label?: string; data?: Record<string, unknown> };
}

export interface ViewProps {
  ctl: DiagramController;
  snap: Snapshot;
  kinds: KindRegistry;
  toolbar: false | ToolbarOptions;
  theme: "auto" | "light" | "dark";
  height: number | string;
  fit: "contain" | "none";
  autoLayout: "missing" | "always" | "never";
  direction?: "LR" | "TB";
  path?: string;
  className?: string;
  style?: React.CSSProperties;
  onSelect?: (sel: { nodes: string[]; edges: string[]; groups: string[] }) => void;
  emit?: (type: string, data: unknown) => Promise<unknown>;
}

const noopSubscribe = () => () => {};

/** `prefers-color-scheme: dark`, live. */
export function usePrefersDark(): boolean {
  const mq = typeof window !== "undefined" && typeof window.matchMedia === "function" ? window.matchMedia("(prefers-color-scheme: dark)") : null;
  return React.useSyncExternalStore(
    mq ? (fn) => (mq.addEventListener("change", fn), () => mq.removeEventListener("change", fn)) : noopSubscribe,
    () => !!mq && mq.matches,
    () => false,
  );
}

export function parseHit(el: Element | null): Hit {
  const raw = el?.closest("[data-hit]")?.getAttribute("data-hit");
  if (!raw) return { type: "bg" };
  const [type, id, extra] = raw.split("|");
  if (type === "node" || type === "edge" || type === "group" || type === "gbody") return { type, id };
  if (type === "port") return { type, id, port: extra };
  if (type === "handle") return { type, id, anchor: extra as "nw" };
  return { type: "bg" };
}

const SCALE_HANDLES: { anchor: "nw" | "ne" | "sw" | "se"; fx: number; fy: number }[] = [
  { anchor: "nw", fx: 0, fy: 0 },
  { anchor: "ne", fx: 1, fy: 0 },
  { anchor: "sw", fx: 0, fy: 1 },
  { anchor: "se", fx: 1, fy: 1 },
];

function Toolbar(p: { v: ViewProps; ui: Ui; act: (fn: () => E.Edit, now?: boolean) => void; onUi: (u: Ui) => void; fitNow: () => void; exportOpen: boolean; toggleExport: () => void; share: () => void; zoom: (f: number) => void }): Node {
  const { v, ui, act } = p;
  const t = v.toolbar as ToolbarOptions;
  const ro = v.snap.readOnly;
  const on = (k: keyof ToolbarOptions) => t[k] !== false;
  const doc = v.snap.doc;
  const kindIds = (t.kinds ?? Object.values(v.kinds).filter((k) => k.inToolbar).map((k) => k.id)).filter((id) => v.kinds[id]);
  const ectx = { kinds: v.kinds };
  const btn = (label: string, onClick: () => void, opts: { disabled?: boolean; title?: string; key?: string } = {}) =>
    h("button", { key: opts.key ?? label, type: "button", className: "forge-btn ghost forge-diagram-btn", onClick, disabled: opts.disabled, title: opts.title ?? label }, label);
  const items: Node[] = [];
  if (!ro) {
    for (const id of kindIds) items.push(btn(`+ ${v.kinds[id].label}`, () => act(() => E.addNode(doc, id, undefined, undefined, ectx), false), { key: `add-${id}`, title: `Add a ${v.kinds[id].label.toLowerCase()}` }));
    if (on("undo")) {
      items.push(btn("Undo", () => v.ctl.undo(), { disabled: !v.snap.canUndo, title: "Undo (Ctrl+Z)" }));
      items.push(btn("Redo", () => v.ctl.redo(), { disabled: !v.snap.canRedo, title: "Redo (Ctrl+Y)" }));
    }
    if (on("group")) {
      items.push(btn("Group", () => act(() => E.group(doc, ui.sel.nodes)), { disabled: !ui.sel.nodes.length, title: "Group the selected nodes (Ctrl+G)" }));
      items.push(btn("Ungroup", () => act(() => (ui.sel.groups[0] ? E.ungroup(doc, ui.sel.groups[0]) : E.removeFromGroup(doc, ui.sel.nodes))), { disabled: !ui.sel.groups.length && !ui.sel.nodes.length, title: "Ungroup or remove from a group" }));
    }
    items.push(btn("Delete", () => act(() => E.deleteItems(doc, ui.sel)), { disabled: selectionEmpty(ui.sel), title: "Delete the selection (Delete)" }));
    if (on("layout")) items.push(btn("Auto layout", () => v.ctl.commit(layoutDiagram(doc, { mode: "all", kinds: v.kinds, ...(v.direction ? { direction: v.direction } : {}) }), true), { title: "Arrange all nodes" }));
  }
  items.push(btn("−", () => p.zoom(1 / 1.2), { key: "zoom-out", title: "Zoom out" }), btn("+", () => p.zoom(1.2), { key: "zoom-in", title: "Zoom in" }));
  if (on("fit")) items.push(btn("Fit", p.fitNow, { title: "Fit the diagram in the view" }));
  if (on("export")) items.push(btn("Export", p.toggleExport, { title: "Export as SVG or PNG" }));
  if (t.share) items.push(btn(t.share.label ?? "Share", p.share, { key: "share", title: "Send the diagram to the agent" }));
  return h("div", { className: "forge-diagram-bar" }, ...items);
}

function SelectionBar(p: { v: ViewProps; ui: Ui; act: (fn: () => E.Edit, now?: boolean) => void }): Node {
  const { v, ui, act } = p;
  if (v.snap.readOnly) return null;
  const doc = v.snap.doc;
  if (ui.sel.edges.length === 1 && !ui.sel.nodes.length) {
    const e = doc.edges.find((x) => x.id === ui.sel.edges[0]);
    if (!e) return null;
    return h(
      "div",
      { className: "forge-diagram-selbar" },
      h("span", null, `Edge ${e.from} → ${e.to}`),
      h("select", { value: e.kind ?? "flow", onChange: (ev: React.ChangeEvent<HTMLSelectElement>) => act(() => E.setEdgeKind(doc, e.id, ev.target.value as "flow")) }, ...E_EDGE_KINDS.map((k) => h("option", { key: k, value: k }, k))),
      h("button", { type: "button", className: "forge-btn ghost forge-diagram-btn", onClick: () => act(() => E.reverseEdge(doc, e.id)) }, "Reverse"),
    );
  }
  if (ui.sel.nodes.length) {
    const kinds = ui.sel.nodes.map((id) => doc.nodes.find((n) => n.id === id)?.kind);
    const same = kinds.every((k) => k === kinds[0]) ? kinds[0] : "";
    return h(
      "div",
      { className: "forge-diagram-selbar" },
      h("span", null, `${ui.sel.nodes.length} selected`),
      h(
        "select",
        { value: same ?? "", onChange: (ev: React.ChangeEvent<HTMLSelectElement>) => act(() => E.setKind(doc, ui.sel.nodes, ev.target.value)) },
        same ? null : h("option", { value: "", disabled: true }, "mixed"),
        ...Object.values(v.kinds).map((k) => h("option", { key: k.id, value: k.id }, k.label)),
      ),
    );
  }
  return null;
}
const E_EDGE_KINDS = ["flow", "async", "both", "line"] as const;

function statusText(s: Snapshot): string {
  switch (s.status) {
    case "saving":
      return "Saving…";
    case "unsaved":
      return "Unsaved changes";
    case "local":
      return `Not saved: ${s.reason ?? "open this page in Forge while signed in to save"}`;
    case "error":
      return s.reason ?? "Could not save";
    default:
      return "Saved";
  }
}

/** The canvas, toolbar and panels. */
export function DiagramView(v: ViewProps): React.ReactElement {
  const { ctl, snap } = v;
  const prefersDark = usePrefersDark();
  const theme: DiagramTheme = themeFor(v.theme === "auto" ? (prefersDark ? "dark" : "light") : v.theme);
  const measure: Measure = React.useMemo(() => browserMeasure(), []);
  const ro = snap.readOnly;
  // Re-layout when asked to always (agent-generated docs that should never keep stored positions).
  const doc = React.useMemo(() => (v.autoLayout === "always" ? layoutDiagram(snap.doc, { mode: "all", kinds: v.kinds, measure, ...(v.direction ? { direction: v.direction } : {}) }) : snap.doc), [snap.doc, v.autoLayout, v.kinds, v.direction, measure]);
  const model = React.useMemo(() => renderModel(doc, v.kinds, theme, measure), [doc, v.kinds, theme, measure]);

  const heightPx = typeof v.height === "number" ? v.height : 420;
  const [ui, setUiState] = React.useState<Ui>(() => ({ ...initialUi(), view: v.fit === "contain" ? fitView(model.bounds, { w: 800, h: heightPx }) : { x: 24, y: 24, k: 1 } }));
  const uiRef = React.useRef(ui);
  const setUi = (u: Ui) => {
    uiRef.current = u;
    setUiState(u);
  };
  const [local, setLocal] = React.useState<{ error?: string; exportOpen: boolean; png?: string; pngError?: string }>({ exportOpen: false });
  const wrapRef = React.useRef<HTMLDivElement | null>(null);
  const svgRef = React.useRef<SVGSVGElement | null>(null);
  const touched = React.useRef(false);
  const modelRef = React.useRef(model);
  modelRef.current = model;

  const sizeOf = () => {
    const r = svgRef.current?.getBoundingClientRect();
    return { w: r && r.width ? r.width : 800, h: r && r.height ? r.height : heightPx };
  };
  const fitNow = () => setUi({ ...uiRef.current, view: fitView(modelRef.current.bounds, sizeOf()) });
  // Fit once the canvas has a size (and when the first doc arrives), until the user pans or zooms.
  const didFit = React.useRef(false);
  React.useEffect(() => {
    if (v.fit !== "contain" || touched.current || didFit.current || !model.nodes.length) return;
    didFit.current = true;
    fitNow();
  });

  const selection = pruneSelection(ui.sel, doc);
  React.useEffect(() => {
    if (selection !== ui.sel) setUi({ ...uiRef.current, sel: selection });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selection]);
  const lastSel = React.useRef("");
  React.useEffect(() => {
    const key = JSON.stringify(selection);
    if (key !== lastSel.current) {
      lastSel.current = key;
      v.onSelect?.(selection);
    }
  });

  const ctxOf = () => ({ doc, kinds: v.kinds, measure, readOnly: ro });
  const dispatch = (ev: Ev) => {
    const out = step(uiRef.current, ev, ctxOf());
    const prevEditing = uiRef.current.editing;
    setUi(out.ui);
    if (out.cancel) ctl.cancelPreview();
    if (out.preview) ctl.preview(out.preview);
    if (out.commit) ctl.commit(out.commit, out.now);
    if (out.undo) ctl.undo();
    if (out.redo) ctl.redo();
    if (out.ui.editing && !prevEditing) ctl.beginGesture();
    setLocal((l) => (out.error ? { ...l, error: out.error } : l.error ? { ...l, error: undefined } : l));
    return out;
  };
  // A message from an operation shows for a few seconds.
  React.useEffect(() => {
    if (!local.error) return;
    const t = setTimeout(() => setLocal((l) => ({ ...l, error: undefined })), 3000);
    return () => clearTimeout(t);
  }, [local.error]);

  const act = (fn: () => E.Edit, now = false) => {
    const r = fn();
    if ("error" in r) return setLocal((l) => ({ ...l, error: r.error }));
    ctl.commit(r.doc, now);
    if (r.ids?.length) {
      const id = r.ids[0];
      if (r.doc.nodes.some((n) => n.id === id)) setUi({ ...uiRef.current, sel: { nodes: r.ids, edges: [], groups: [] }, lastKind: r.doc.nodes.find((n) => n.id === id)!.kind });
      else if (r.doc.groups.some((g) => g.id === id)) setUi({ ...uiRef.current, sel: { nodes: [], edges: [], groups: [id] } });
    }
  };

  const toWorld = (cx: number, cy: number): { world: Point; screen: Point } => {
    const r = svgRef.current?.getBoundingClientRect();
    const screen = { x: cx - (r?.left ?? 0), y: cy - (r?.top ?? 0) };
    const view = uiRef.current.view;
    return { screen, world: { x: (screen.x - view.x) / view.k, y: (screen.y - view.y) / view.k } };
  };
  const pointer = (e: React.PointerEvent | React.MouseEvent, hit?: Hit) => {
    const { world, screen } = toWorld(e.clientX, e.clientY);
    return { world, screen, hit: hit ?? parseHit(e.target as Element), shift: e.shiftKey, ctrl: e.ctrlKey || e.metaKey, alt: e.altKey };
  };

  const onPointerDown = (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    (e.currentTarget as Element).setPointerCapture?.(e.pointerId);
    // preventScroll: focusing a canvas taller than the visible part of the page would scroll the page under the
    // pointer, so the second click of a double-click would land on something else (e.g. add a node instead of renaming).
    wrapRef.current?.querySelector<SVGSVGElement>("svg")?.focus({ preventScroll: true });
    touched.current = true;
    dispatch({ type: "down", ...pointer(e) });
  };
  const onPointerMove = (e: React.PointerEvent) => {
    if (!uiRef.current.drag) return;
    dispatch({ type: "move", ...pointer(e) });
  };
  const onPointerUp = (e: React.PointerEvent) => {
    if (!uiRef.current.drag) return;
    const under = typeof document !== "undefined" ? document.elementFromPoint(e.clientX, e.clientY) : null;
    dispatch({ type: "up", ...pointer(e, parseHit(under)) });
    (e.currentTarget as Element).releasePointerCapture?.(e.pointerId);
  };
  // The pointer is captured by the canvas on pointer down, and browsers then retarget the click and double-click to
  // the captured element (the <svg>): `e.target` would always be the background. Resolve the hit from the point.
  const onDoubleClick = (e: React.MouseEvent) => {
    const under = typeof document !== "undefined" ? document.elementFromPoint(e.clientX, e.clientY) : null;
    const inside = under && svgRef.current?.contains(under) ? under : (e.target as Element);
    dispatch({ type: "dblclick", ...pointer(e, parseHit(inside)) });
  };
  // The rename button of a group header: opens the same editor as a double-click on the caption.
  const renameGroup = (id: string) => dispatch({ type: "dblclick", world: { x: 0, y: 0 }, screen: { x: 0, y: 0 }, hit: { type: "group", id }, shift: false, ctrl: false, alt: false });
  const onKeyDown = (e: React.KeyboardEvent) => {
    const k = e.key;
    const handled = ["Delete", "Backspace", "Escape", "Tab", "Enter", "F2", "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(k) || ((e.ctrlKey || e.metaKey) && ["a", "z", "y", "d", "g", "Z", "G"].includes(k));
    if (!handled) return;
    const before = uiRef.current;
    const out = dispatch({ type: "key", key: k, shift: e.shiftKey, ctrl: e.ctrlKey || e.metaKey, alt: e.altKey });
    // Let Tab leave the canvas when it does nothing.
    if (k === "Tab" && out.ui === before) return;
    e.preventDefault();
  };
  const onWheel = (e: React.WheelEvent) => {
    if (!(e.ctrlKey || e.metaKey)) return;
    e.preventDefault();
    touched.current = true;
    const { screen } = toWorld(e.clientX, e.clientY);
    setUi({ ...uiRef.current, view: zoomAt(uiRef.current.view, e.deltaY < 0 ? 1.1 : 1 / 1.1, screen) });
  };
  const zoom = (f: number) => {
    touched.current = true;
    const s = sizeOf();
    setUi({ ...uiRef.current, view: zoomAt(uiRef.current.view, f, { x: s.w / 2, y: s.h / 2 }) });
  };

  // ---- label editor ----------------------------------------------------------------------------
  const editing = ui.editing;
  const closeEditor = (text: string | null) => {
    const t = uiRef.current.editing;
    setUi({ ...uiRef.current, editing: null });
    if (t && text !== null) {
      const r = E.setLabel(ctl.doc, t, text);
      if ("doc" in r) {
        if (JSON.stringify(r.doc) !== JSON.stringify(ctl.doc)) ctl.commit(r.doc, true);
      }
      else setLocal((l) => ({ ...l, error: r.error }));
    }
    ctl.endHold();
  };
  let editor: Node = null;
  if (editing) {
    const view = ui.view;
    let text = "";
    let box = { x: 0, y: 0, w: 140 };
    if (editing.type === "node") {
      const n = model.nodes.find((x) => x.id === editing.id);
      if (n) {
        text = doc.nodes.find((x) => x.id === n.id)?.label ?? "";
        box = { x: (n.box.x - n.box.w / 2) * view.k + view.x, y: (n.box.y - 10) * view.k + view.y - 6, w: Math.max(120, n.box.w * view.k) };
      }
    } else if (editing.type === "group") {
      const g = model.groups.find((x) => x.id === editing.id);
      if (g) {
        text = g.label;
        box = { x: g.x * view.k + view.x, y: g.y * view.k + view.y, w: Math.max(120, g.w * view.k) };
      }
    } else {
      const e = model.edges.find((x) => x.id === editing.id);
      if (e) {
        text = doc.edges.find((x) => x.id === e.id)?.label ?? "";
        box = { x: e.mid.x * view.k + view.x - 60, y: e.mid.y * view.k + view.y - 12, w: 120 };
      }
    }
    editor = h("textarea", {
      className: "forge-diagram-editor",
      autoFocus: true,
      defaultValue: text,
      rows: editing.type === "node" ? 2 : 1,
      maxLength: editing.type === "group" ? LIMITS.groupLabel : editing.type === "edge" ? LIMITS.edgeLabel : LIMITS.nodeLabel,
      "aria-label": `Rename ${editing.type}`,
      style: { left: box.x, top: box.y, width: box.w },
      onKeyDown: (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
        if (e.key === "Enter" && !e.shiftKey) {
          e.preventDefault();
          closeEditor(e.currentTarget.value);
        } else if (e.key === "Escape") {
          e.preventDefault();
          closeEditor(null);
        }
        e.stopPropagation();
      },
      onBlur: (e: React.FocusEvent<HTMLTextAreaElement>) => uiRef.current.editing && closeEditor(e.currentTarget.value),
    });
  }

  // ---- the canvas ------------------------------------------------------------------------------
  const sel = selection;
  const selNodes = new Set(sel.nodes);
  const kids: Node[] = [];
  for (const g of model.groups) {
    const on = sel.groups.includes(g.id);
    kids.push(
      h("g", { key: `g-${g.id}` },
        h("rect", { x: g.x, y: g.y, width: g.w, height: g.h, rx: 8, fill: theme.groupFill, stroke: on ? theme.accent : theme.groupStroke, strokeDasharray: "6 4", strokeWidth: on ? 2 : 1, pointerEvents: "all", "data-hit": `gbody|${g.id}` }),
        h("rect", { x: g.x, y: g.y, width: g.w, height: GROUP_CAPTION, fill: "transparent", "data-hit": `group|${g.id}`, style: { cursor: ro ? "default" : "move" } }),
        h("text", { x: g.x + 10, y: g.y + GROUP_CAPTION / 2 + 1, dominantBaseline: "central", fontSize: 12, fill: theme.muted, "data-hit": `group|${g.id}`, style: { cursor: ro ? "default" : "move", userSelect: "none" } }, g.label),
        ro
          ? null
          : h("g", {
              className: "forge-diagram-rename",
              role: "button",
              tabIndex: 0,
              "aria-label": `Rename group ${g.label}`.trim(),
              "data-hit": `group|${g.id}`,
              transform: `translate(${g.x + g.w - 24} ${g.y + 2})`,
              style: { cursor: "pointer" },
              onPointerDown: (e: React.PointerEvent) => e.stopPropagation(),
              onClick: () => renameGroup(g.id),
              onKeyDown: (e: React.KeyboardEvent) => {
                if (e.key === "Enter" || e.key === " " || e.key === "F2") {
                  e.preventDefault();
                  renameGroup(g.id);
                }
                e.stopPropagation();
              },
            },
              h("title", null, "Rename group"),
              h("rect", { width: 20, height: 16, rx: 3, fill: "transparent" }),
              h("text", { x: 10, y: 8, textAnchor: "middle", dominantBaseline: "central", fontSize: 12, fill: theme.muted, pointerEvents: "none", style: { userSelect: "none" } }, "✎"),
            ),
      ),
    );
  }
  for (const e of model.edges) {
    const on = sel.edges.includes(e.id);
    kids.push(
      h("g", { key: `e-${e.id}` },
        h("path", { d: e.d, fill: "none", stroke: on ? theme.accent : theme.edge, strokeWidth: on ? 2.5 : 1.5, strokeDasharray: e.dashed ? "6 4" : undefined, pointerEvents: "none" }),
        ...e.heads.map((d, i) => h("path", { key: i, d, fill: on ? theme.accent : theme.edge, pointerEvents: "none" })),
        h("path", { d: e.d, fill: "none", stroke: "transparent", strokeWidth: 12, "data-hit": `edge|${e.id}`, style: { cursor: "pointer" } }),
        e.label
          ? h("g", { "data-hit": `edge|${e.id}`, style: { cursor: "pointer" } },
              h("rect", { x: e.label.x - e.label.w / 2, y: e.label.y - e.label.h / 2, width: e.label.w, height: e.label.h, rx: 4, fill: theme.labelBg, fillOpacity: 0.9 }),
              h("text", { x: e.label.x, y: e.label.y, textAnchor: "middle", dominantBaseline: "central", fontSize: 12, fill: theme.text, pointerEvents: "none" }, e.label.text),
            )
          : null,
      ),
    );
  }
  for (const n of model.nodes) {
    const on = selNodes.has(n.id);
    const { box } = n;
    const y0 = textStartY(box.h, n.lines.length);
    const custom = n.kind.render ? (n.kind.render as (p: unknown) => Node)({ node: doc.nodes.find((x) => x.id === n.id), w: box.w, h: box.h, theme, selected: on }) : null;
    kids.push(
      h("g", { key: `n-${n.id}`, transform: `translate(${box.x - box.w / 2} ${box.y - box.h / 2})`, "data-node": n.id },
        h("path", { d: n.outline.d, fill: n.fill, stroke: on ? theme.accent : n.stroke, strokeWidth: on ? 2.5 : 1.5, strokeDasharray: n.dash, "data-hit": `node|${n.id}`, style: { cursor: ro ? "default" : "move" } }),
        ...n.outline.extra.map((d, i) => h("path", { key: i, d, fill: "none", stroke: n.stroke, strokeWidth: 1.5, pointerEvents: "none" })),
        custom ??
          h("text", { textAnchor: "middle", dominantBaseline: "central", fill: n.textColor, fontSize: 13, pointerEvents: "none" },
            ...n.lines.map((ln, i) => h("tspan", { key: i, x: box.w / 2, y: y0 + i * LINE_HEIGHT }, ln)),
          ),
      ),
    );
  }
  // Ports and resize handles of a single selected node.
  if (!ro && sel.nodes.length === 1 && !ui.drag?.type.startsWith("pan")) {
    const n = model.nodes.find((x) => x.id === sel.nodes[0]);
    if (n) {
      const { box } = n;
      for (const p of n.kind.ports)
        kids.push(h("circle", { key: `p-${p.id}`, cx: box.x - box.w / 2 + p.x * box.w, cy: box.y - box.h / 2 + p.y * box.h, r: 5, fill: theme.canvas, stroke: theme.accent, strokeWidth: 1.5, "data-hit": `port|${n.id}|${p.id}`, style: { cursor: "crosshair" } }));
      for (const hd of SCALE_HANDLES)
        kids.push(h("rect", { key: `h-${hd.anchor}`, x: box.x - box.w / 2 + hd.fx * box.w - 4, y: box.y - box.h / 2 + hd.fy * box.h - 4, width: 8, height: 8, fill: theme.accent, "data-hit": `handle|${n.id}|${hd.anchor}`, style: { cursor: hd.anchor === "nw" || hd.anchor === "se" ? "nwse-resize" : "nesw-resize" } }));
    }
  }
  const d = ui.drag;
  if (d?.type === "marquee") kids.push(h("rect", { key: "marquee", x: Math.min(d.from.x, d.to.x), y: Math.min(d.from.y, d.to.y), width: Math.abs(d.to.x - d.from.x), height: Math.abs(d.to.y - d.from.y), fill: `${theme.accent}22`, stroke: theme.accent, strokeDasharray: "4 3", pointerEvents: "none" }));
  if (d?.type === "connect") {
    const n = model.nodes.find((x) => x.id === d.node);
    const p = n?.kind.ports.find((q) => q.id === d.port);
    if (n && p) kids.push(h("line", { key: "connect", x1: n.box.x - n.box.w / 2 + p.x * n.box.w, y1: n.box.y - n.box.h / 2 + p.y * n.box.h, x2: d.to.x, y2: d.to.y, stroke: theme.accent, strokeWidth: 1.5, strokeDasharray: "4 3", pointerEvents: "none" }));
  }
  const view: View = ui.view;
  const svg = h(
    "svg",
    {
      ref: svgRef,
      className: "forge-diagram-canvas",
      width: "100%",
      height: "100%",
      tabIndex: 0,
      role: "application",
      "aria-label": "Diagram editor",
      style: { display: "block", background: theme.canvas, touchAction: "none", outline: "none", cursor: ui.drag?.type === "pan" ? "grabbing" : "default" },
      onPointerDown,
      onPointerMove,
      onPointerUp,
      onPointerCancel: onPointerUp,
      onDoubleClick,
      onKeyDown,
      onWheel,
    },
    h("g", { transform: `translate(${view.x} ${view.y}) scale(${view.k})` }, ...kids),
  );

  // ---- panels ----------------------------------------------------------------------------------
  const t = v.toolbar;
  const issues = snap.issues;
  const problems = issues.errors.length;
  const svgText = local.exportOpen ? diagramToSvg(doc, { theme: v.theme === "auto" ? (prefersDark ? "dark" : "light") : v.theme, kinds: v.kinds, measure }) : "";
  const makePng = () => {
    setLocal((l) => ({ ...l, pngError: undefined }));
    diagramToPng(doc, { theme: v.theme === "auto" ? (prefersDark ? "dark" : "light") : v.theme, kinds: v.kinds, measure })
      .then((b) => setLocal((l) => ({ ...l, png: URL.createObjectURL(b) })))
      .catch((e: Error) => setLocal((l) => ({ ...l, pngError: e.message })));
  };
  const exportPanel = local.exportOpen
    ? h(
        "div",
        { className: "forge-diagram-export" },
        h("div", { className: "forge-diagram-hint" }, "Right-click an image and choose “Save image as…”. The SVG source below can be copied."),
        h("div", { className: "forge-diagram-export-row" },
          h("img", { alt: "Diagram as SVG", src: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svgText)}`, className: "forge-diagram-export-img" }),
          local.png ? h("img", { alt: "Diagram as PNG", src: local.png, className: "forge-diagram-export-img" }) : h("button", { type: "button", className: "forge-btn ghost forge-diagram-btn", onClick: makePng }, "Make PNG"),
        ),
        local.pngError ? h("div", { className: "forge-diagram-error" }, local.pngError) : null,
        h("textarea", { readOnly: true, className: "forge-diagram-svg", value: svgText, rows: 4, onFocus: (e: React.FocusEvent<HTMLTextAreaElement>) => e.currentTarget.select() }),
        h("button", { type: "button", className: "forge-btn ghost forge-diagram-btn", onClick: () => setLocal((l) => ({ ...l, exportOpen: false })) }, "Close"),
      )
    : null;
  const share = () => {
    const s = t && (t as ToolbarOptions).share;
    if (!s || !v.emit) return;
    const r = shareData(ctl.doc, v.path ?? "", s.data ?? {});
    if ("error" in r) return setLocal((l) => ({ ...l, error: r.error }));
    void v.emit(s.event, r.data).catch(() => {});
  };

  return h(
    "div",
    { className: `forge-diagram ${v.className ?? ""}`.trim(), style: v.style, ref: wrapRef },
    t ? h(Toolbar, { v: { ...v, theme: v.theme }, ui, act, onUi: setUi, fitNow, exportOpen: local.exportOpen, toggleExport: () => setLocal((l) => ({ ...l, exportOpen: !l.exportOpen })), share, zoom }) : null,
    t ? h(SelectionBar, { v, ui, act }) : null,
    h("div", { className: "forge-diagram-stage", style: { height: v.height, position: "relative" } }, svg, editor),
    exportPanel,
    h("div", { className: "forge-diagram-status" },
      h("span", { className: `forge-diagram-state ${snap.status}` }, ro && snap.status === "saved" ? "Read-only" : statusText(snap)),
      snap.status === "error" ? h("button", { type: "button", className: "forge-btn ghost forge-diagram-btn", onClick: () => ctl.retry() }, "Retry") : null,
      local.error || snap.notice ? h("span", { className: "forge-diagram-notice" }, local.error ?? snap.notice) : null,
    ),
    problems || issues.warnings.length
      ? h("details", { className: "forge-diagram-issues" },
          h("summary", null, `${problems || issues.warnings.length} ${problems ? "problem" : "warning"}${(problems || issues.warnings.length) === 1 ? "" : "s"} in the diagram`),
          ...(problems ? issues.errors : issues.warnings).slice(0, 10).map((i, n) => h("div", { key: n }, formatIssue(i))),
        )
      : null,
  );
}
