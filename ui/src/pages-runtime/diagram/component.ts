// `<Diagram>` and `useDiagram()`: the binding of the controller to page state and the view
// (docs/design/page-diagrams.md, section 3). The store is injected so tests can pass a fake.
import * as React from "react";
import type { StateOp } from "../patch.ts";
import { DiagramController, type SaveStatus, type Snapshot } from "./controller.ts";
import type { DiagramDoc, Issue } from "./format.ts";
import { resolveKinds, type NodeKindDef } from "./kinds.ts";
import { DiagramView, type ToolbarOptions } from "./view.ts";

/** What the diagram needs from the page runtime. */
export interface DiagramStore {
  /** Hook: the value at a dotted path of the shared state (undefined while missing). */
  useValue(path: string): unknown;
  /** Hook: whether the page may save through the host, and why not. */
  useCaps(): { enabled: boolean; reason?: string };
  patch(ops: StateOp[], flush: boolean): Promise<void>;
  /** The stored value now (a refetch of /state). */
  fetchValue?(path: string): Promise<unknown>;
  emit?(type: string, data: unknown): Promise<unknown>;
  /** Report a problem in the stored value to the agents (`page.error`). */
  report?(kind: "diagram", path: string, message: string): void;
}

export type DiagramInput = DiagramDoc | Record<string, unknown> | string | null;

export interface DiagramProps {
  path?: string;
  value?: DiagramInput;
  defaultValue?: DiagramInput;
  onChange?: (doc: DiagramDoc) => void;
  changeDelay?: number;
  readOnly?: boolean;
  kinds?: Record<string, NodeKindDef>;
  toolbar?: boolean | ToolbarOptions;
  theme?: "auto" | "light" | "dark";
  height?: number | string;
  fit?: "contain" | "none";
  autoLayout?: "missing" | "always" | "never";
  direction?: "LR" | "TB";
  onSelect?: (sel: { nodes: string[]; edges: string[]; groups: string[] }) => void;
  className?: string;
  style?: React.CSSProperties;
}

export interface UseDiagram {
  doc: DiagramDoc;
  setDoc(next: DiagramDoc | ((d: DiagramDoc) => DiagramDoc)): void;
  issues: { errors: Issue[]; warnings: Issue[] };
  status: SaveStatus;
  reason?: string;
  flush(): Promise<void>;
}

const MAX_WAIT = 3000;

/** The controller of one diagram, kept for the life of the component. */
function useController(store: DiagramStore, source: string, p: { path?: string; value?: DiagramInput; defaultValue?: DiagramInput; readOnly?: boolean; kinds?: Record<string, NodeKindDef>; changeDelay?: number }): { ctl: DiagramController; snap: Snapshot } {
  const raw = p.path ? store.useValue(p.path) : p.value;
  const caps = store.useCaps();
  const kinds = React.useMemo(() => resolveKinds(p.kinds), [p.kinds]);
  const capsRef = React.useRef(caps);
  capsRef.current = caps;
  const storeRef = React.useRef(store);
  storeRef.current = store;
  const ref = React.useRef<DiagramController | null>(null);
  if (!ref.current) {
    const path = p.path;
    ref.current = new DiagramController({
      initial: path ? raw : (p.value ?? p.defaultValue ?? null),
      ...(path ? { path } : {}),
      readOnly: !!p.readOnly,
      kinds,
      changeDelay: p.changeDelay ?? 600,
      maxWait: MAX_WAIT,
      source,
      ...(path ? { report: (m: string) => storeRef.current.report?.("diagram", path, m) } : {}),
      send: (ops, flush) => storeRef.current.patch(ops, flush),
      caps: () => capsRef.current,
      ...(path ? { refetch: () => storeRef.current.fetchValue?.(path) ?? Promise.resolve(undefined) } : {}),
    });
  }
  const ctl = ref.current;
  // The readOnly prop may change.
  ctl.setReadOnly(!!p.readOnly);
  // Changes of the stored value (or the controlled value) after the first render.
  const first = React.useRef(true);
  React.useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    if (p.path || p.value !== undefined) ctl.setServer(raw);
  }, [raw, ctl, p.path, p.value]);
  React.useEffect(() => ctl.capsChanged(), [caps.enabled, caps.reason, ctl]);
  // Leaving the page: a best-effort save.
  React.useEffect(() => {
    const leave = () => void ctl.flush(true);
    const vis = () => document.visibilityState === "hidden" && leave();
    window.addEventListener("pagehide", leave);
    document.addEventListener("visibilitychange", vis);
    return () => {
      window.removeEventListener("pagehide", leave);
      document.removeEventListener("visibilitychange", vis);
    };
  }, [ctl]);
  React.useEffect(() => () => ctl.dispose(), [ctl]);
  const snap = React.useSyncExternalStore(ctl.subscribe, ctl.getSnapshot, ctl.getSnapshot);
  // Tell the agents when the stored value has problems, once per distinct set.
  const key = snap.issues.errors.map((i) => `${i.path}:${i.message}`).join("|");
  React.useEffect(() => {
    if (!p.path || !key || ctl.lastIssueKey === key) return;
    ctl.lastIssueKey = key;
    const n = snap.issues.errors.length;
    const msg = `${n} problem${n === 1 ? "" : "s"} in the diagram at \`${p.path}\`: ${snap.issues.errors.slice(0, 3).map((i) => `${i.path ? i.path + ": " : ""}${i.message}`).join("; ")}`;
    storeRef.current.report?.("diagram", p.path, msg);
  }, [key, p.path, ctl, snap.issues.errors]);
  return { ctl, snap };
}

/** The `<Diagram>` and `useDiagram` of the `forge` module, bound to a store. */
export function makeDiagram(store: DiagramStore): { Diagram: (props: DiagramProps) => React.ReactElement; useDiagram: (path: string, opts?: { changeDelay?: number }) => UseDiagram } {
  function Diagram(props: DiagramProps): React.ReactElement {
    const { ctl, snap } = useController(store, `<Diagram path="${props.path ?? ""}">`, props);
    const kinds = React.useMemo(() => resolveKinds(props.kinds), [props.kinds]);
    // onChange, debounced (changeDelay after the last edit, at most 3 s).
    const onChange = React.useRef(props.onChange);
    onChange.current = props.onChange;
    const firstDoc = React.useRef(snap.doc);
    const timer = React.useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
    const since = React.useRef(0);
    React.useEffect(() => {
      if (snap.doc === firstDoc.current || !onChange.current) return;
      const now = Date.now();
      if (!since.current) since.current = now;
      clearTimeout(timer.current);
      timer.current = setTimeout(() => {
        since.current = 0;
        onChange.current?.(snap.doc);
      }, Math.max(0, Math.min(props.changeDelay ?? 600, since.current + MAX_WAIT - now)));
    }, [snap.doc, props.changeDelay]);
    React.useEffect(() => () => clearTimeout(timer.current), []);
    const tb = props.toolbar === false ? false : props.toolbar === true || props.toolbar === undefined ? {} : props.toolbar;
    return React.createElement(DiagramView, {
      ctl,
      snap,
      kinds,
      toolbar: tb,
      theme: props.theme ?? "auto",
      height: props.height ?? 420,
      fit: props.fit ?? "contain",
      autoLayout: props.autoLayout ?? "missing",
      ...(props.direction ? { direction: props.direction } : {}),
      ...(props.path ? { path: props.path } : {}),
      ...(props.className ? { className: props.className } : {}),
      ...(props.style ? { style: props.style } : {}),
      ...(props.onSelect ? { onSelect: props.onSelect } : {}),
      ...(store.emit ? { emit: store.emit } : {}),
    });
  }

  function useDiagram(path: string, opts: { changeDelay?: number } = {}): UseDiagram {
    const { ctl, snap } = useController(store, `useDiagram("${path}")`, { path, ...opts });
    return {
      doc: snap.doc,
      setDoc: (next) => void ctl.setDoc(typeof next === "function" ? next(ctl.doc) : next),
      issues: snap.issues,
      status: snap.status,
      ...(snap.reason ? { reason: snap.reason } : {}),
      flush: () => ctl.flush(),
    };
  }
  return { Diagram, useDiagram };
}
