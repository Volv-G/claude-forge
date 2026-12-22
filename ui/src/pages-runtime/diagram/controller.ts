// The model behind `<Diagram path>` and `useDiagram`: the loaded doc, the user's edits with history, the debounced
// compare-and-set save and the three-way merge when the agent changes the state meanwhile
// (docs/design/page-diagrams.md, section 7). A plain class with injected timers and I/O, so it is tested without React.
import { jsonEq, type StateOp } from "../patch.ts";
import { LIMITS, type DiagramDoc, type Issue } from "./format.ts";
import { newHistory, pushHistory, redo as redoH, undo as undoH, type History } from "./edit.ts";
import { layoutDiagram } from "./layout.ts";
import { mergeDiagrams, rebaseHistory } from "./merge.ts";
import { parseDiagram } from "./parse.ts";
import type { KindRegistry, Measure } from "./kinds.ts";
import { estimateMeasure, resolveKinds } from "./kinds.ts";

export type SaveStatus = "saved" | "saving" | "unsaved" | "local" | "error";

export interface Snapshot {
  doc: DiagramDoc;
  status: SaveStatus;
  reason?: string;
  /** Errors and warnings of the stored value. */
  issues: { errors: Issue[]; warnings: Issue[] };
  readOnly: boolean;
  canUndo: boolean;
  canRedo: boolean;
  /** A short message for the status line (cleared after a few seconds). */
  notice?: string;
  /** Bumps on every change; the view uses it to know when to re-measure. */
  rev: number;
}

export interface ControllerOptions {
  /** The raw value stored at the path, or the controlled/default value. */
  initial: unknown;
  /** Shared state at `path`: saves are on. Without a path nothing is ever written. */
  path?: string;
  readOnly?: boolean;
  kinds?: KindRegistry;
  measure?: Measure;
  /** Send a patch to the page's state (the host); rejects with the server's error. */
  send?: (ops: StateOp[], flush: boolean) => Promise<void>;
  /** Whether saving works here (false on the share link). */
  caps?: () => { enabled: boolean; reason?: string };
  /** Read the stored value again (used after a refused save when no update arrives). */
  refetch?: () => Promise<unknown>;
  /** Names the caller in save errors, e.g. `<Diagram id="x">` or `useDiagram("x")`. */
  source?: string;
  /** Report a failed save to the agents (a `page.error` of kind diagram). */
  report?: (message: string) => void;
  changeDelay?: number;
  maxWait?: number;
  timers?: { set(fn: () => void, ms: number): unknown; clear(h: unknown): void; now(): number };
}

const defaultTimers = { set: (fn: () => void, ms: number) => setTimeout(fn, ms), clear: (h: unknown) => clearTimeout(h as ReturnType<typeof setTimeout>), now: () => Date.now() };
export const REFUSAL_LIMIT = 3;
export const REFETCH_AFTER_MS = 2000;
export const READ_ONLY_MESSAGE = "This diagram is read-only";

export class DiagramController {
  private o: ControllerOptions;
  private kinds: KindRegistry;
  private measure: Measure;
  private t: NonNullable<ControllerOptions["timers"]>;
  private listeners = new Set<() => void>();
  private server: unknown;
  private base: DiagramDoc;
  private local: DiagramDoc;
  private hist: History;
  private sent: DiagramDoc | null = null;
  private saveId = 0;
  private refusals = 0;
  private gesture = false;
  private pending: { raw: unknown } | null = null;
  private awaitingRemote = false;
  private timer: unknown;
  private firstDirty = 0;
  private refetchTimer: unknown;
  private noticeTimer: unknown;
  private notice?: string;
  private errorReason?: string;
  private issues: Snapshot["issues"] = { errors: [], warnings: [] };
  private newer = false;
  private rev = 0;
  private snap!: Snapshot;
  /** The raw values the issues were last reported for (the component reports each distinct set once). */
  lastIssueKey = "";

  constructor(o: ControllerOptions) {
    this.o = o;
    this.kinds = o.kinds ?? resolveKinds();
    this.measure = o.measure ?? estimateMeasure;
    this.t = o.timers ?? defaultTimers;
    this.server = o.initial;
    this.base = this.local = this.load(o.initial);
    this.hist = newHistory(this.local);
    this.refresh();
  }

  private load(raw: unknown): DiagramDoc {
    const r = parseDiagram(raw, { kinds: Object.keys(this.kinds) });
    this.issues = { errors: r.errors, warnings: r.warnings };
    this.newer = r.newer;
    return layoutDiagram(r.doc, { mode: "missing", kinds: this.kinds, measure: this.measure });
  }

  // ---- state for the view --------------------------------------------------------------------

  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => void this.listeners.delete(fn);
  };
  getSnapshot = (): Snapshot => this.snap;
  /** The doc being shown (also what a save would write). */
  get doc(): DiagramDoc {
    return this.local;
  }
  get readOnly(): boolean {
    return !!this.o.readOnly || this.newer;
  }
  private get persist(): boolean {
    return !!this.o.path && !!this.o.send;
  }
  private dirty(): boolean {
    return !jsonEq(this.local, this.base);
  }

  private status(): { status: SaveStatus; reason?: string } {
    if (this.errorReason) return { status: "error", reason: this.errorReason };
    if (!this.persist) return { status: "saved" };
    const caps = this.o.caps?.() ?? { enabled: true };
    if (!caps.enabled) return { status: "local", ...(caps.reason ? { reason: caps.reason } : {}) };
    if (this.sent) return { status: "saving" };
    return { status: this.dirty() ? "unsaved" : "saved" };
  }

  private refresh() {
    const { status, reason } = this.status();
    this.snap = {
      doc: this.local,
      status,
      ...(reason ? { reason } : {}),
      issues: this.issues,
      readOnly: this.readOnly,
      canUndo: this.hist.past.length > 0,
      canRedo: this.hist.future.length > 0,
      ...(this.notice ? { notice: this.notice } : {}),
      rev: ++this.rev,
    };
    this.listeners.forEach((l) => l());
  }

  private say(message: string, ms = 4000) {
    this.notice = message;
    if (this.noticeTimer !== undefined) this.t.clear(this.noticeTimer);
    this.noticeTimer = this.t.set(() => {
      this.notice = undefined;
      this.refresh();
    }, ms);
  }

  /** The `readOnly` prop may change between renders. */
  setReadOnly(ro: boolean) {
    this.o.readOnly = ro;
  }

  /** Capabilities may change (the host answers `hello` late): re-read the status. */
  capsChanged() {
    this.refresh();
    if (this.dirty()) this.schedule();
  }

  // ---- edits -----------------------------------------------------------------------------------

  /** A live change during a gesture (drag, resize): shown, not in history, not saved. */
  preview(doc: DiagramDoc): boolean {
    if (this.readOnly) return false;
    this.gesture = true;
    this.local = doc;
    this.refresh();
    return true;
  }

  /** A finished edit: one history step, and a save is scheduled (`now`: at once, after a drag; else debounced). Returns false when refused. */
  commit(doc: DiagramDoc, now = false): boolean {
    if (this.readOnly) {
      this.say(READ_ONLY_MESSAGE, 3000);
      this.refresh();
      return false;
    }
    this.local = doc;
    this.hist = pushHistory(this.hist, doc);
    this.endGesture(false);
    this.afterEdit(now);
    return true;
  }

  /** Abandon a preview (Esc during a drag). */
  cancelPreview() {
    this.local = this.hist.present;
    this.endGesture(true);
    this.refresh();
  }

  /** A label editor or a drag holds incoming changes until it ends. */
  beginGesture() {
    this.gesture = true;
  }

  private endGesture(refresh: boolean) {
    this.gesture = false;
    if (this.pending) {
      const { raw } = this.pending;
      this.pending = null;
      this.remote(raw);
      return;
    }
    if (refresh) this.refresh();
  }

  endHold() {
    this.endGesture(true);
  }

  undo(): boolean {
    const h = this.readOnly ? null : undoH(this.hist);
    if (!h) return false;
    this.hist = h;
    this.local = h.present;
    this.afterEdit();
    return true;
  }

  redo(): boolean {
    const h = this.readOnly ? null : redoH(this.hist);
    if (!h) return false;
    this.hist = h;
    this.local = h.present;
    this.afterEdit();
    return true;
  }

  /** `setDoc` of `useDiagram`: validate the size, then the same path as any edit. */
  setDoc(next: DiagramDoc): boolean {
    if (this.readOnly) {
      this.say(READ_ONLY_MESSAGE, 3000);
      this.refresh();
      return false;
    }
    const r = parseDiagram(next, { kinds: Object.keys(this.kinds) });
    if (!r.ok) {
      this.say(r.errors[0] ? `${r.errors[0].path}: ${r.errors[0].message}` : "Invalid diagram", 6000);
      this.refresh();
      return false;
    }
    return this.commit(layoutDiagram(r.doc, { mode: "missing", kinds: this.kinds, measure: this.measure }));
  }

  private afterEdit(now = false) {
    this.errorReason = undefined;
    this.refusals = 0;
    this.refresh();
    if (this.dirty()) this.schedule(now ? 0 : undefined);
  }

  // ---- saving ----------------------------------------------------------------------------------

  /** Debounce a save: `delay` ms after the last edit, at most `maxWait` after the first. */
  private schedule(delay = this.o.changeDelay ?? 600) {
    if (!this.persist || this.readOnly || this.sent) return;
    if (this.timer !== undefined) this.t.clear(this.timer);
    const now = this.t.now();
    if (!this.firstDirty) this.firstDirty = now;
    const wait = Math.max(0, Math.min(delay, this.firstDirty + (this.o.maxWait ?? 3000) - now));
    this.timer = this.t.set(() => {
      this.timer = undefined;
      this.save(false);
    }, wait);
  }

  /** Save now (also before the page goes away: `flush`). */
  flush(leaving = false): Promise<void> {
    if (this.timer !== undefined) this.t.clear(this.timer);
    this.timer = undefined;
    return this.save(leaving);
  }

  private async save(flush: boolean): Promise<void> {
    if (!this.persist || this.readOnly || this.sent || !this.dirty() || this.gesture) return;
    const caps = this.o.caps?.() ?? { enabled: true };
    if (!caps.enabled) return this.refresh();
    const path = this.o.path!;
    const doc = this.local;
    if (JSON.stringify(doc).length > LIMITS.bytes) {
      this.errorReason = `The diagram is too large to save (max ${LIMITS.bytes / 1024} KB)`;
      return this.refresh();
    }
    this.firstDirty = 0;
    const id = ++this.saveId;
    this.sent = doc;
    this.errorReason = undefined;
    this.refresh();
    try {
      await this.o.send!([{ op: "test", path, value: (this.server ?? null) as never }, { op: "set", path, value: doc as never }], flush);
      if (this.saveId === id && this.sent === doc) this.confirm(doc);
    } catch (e) {
      if (this.saveId !== id || this.sent !== doc) return;
      this.sent = null;
      const msg = (e as Error).message || "Could not save";
      if (/changed/.test(msg) && /^op \d+ \(`test`/.test(msg)) this.refused();
      else {
        this.errorReason = `diagram save from ${this.o.source ?? `<Diagram path="${path}">`}: ${msg}`;
        this.refresh();
        this.o.report?.(this.errorReason);
      }
    }
  }

  private confirm(doc: DiagramDoc) {
    this.server = doc;
    this.base = doc;
    this.sent = null;
    this.refusals = 0;
    this.errorReason = undefined;
    this.refresh();
    if (this.dirty()) this.schedule(0);
  }

  /** The `test` failed: an agent changed the value first. Wait for its value, merge, retry. */
  private refused() {
    this.refusals++;
    if (this.refusals >= REFUSAL_LIMIT) {
      this.errorReason = "The agent keeps changing this diagram. Your edits are kept here; try saving again.";
      return this.refresh();
    }
    this.awaitingRemote = true;
    if (this.refetchTimer !== undefined) this.t.clear(this.refetchTimer);
    this.refetchTimer = this.t.set(() => {
      this.refetchTimer = undefined;
      if (!this.awaitingRemote) return;
      const r = this.o.refetch?.();
      if (r) void r.then((raw) => this.setServer(raw)).catch(() => {});
      else {
        this.awaitingRemote = false;
        this.schedule(0);
      }
    }, REFETCH_AFTER_MS);
    this.refresh();
  }

  /** Retry after an error status (the Retry button). */
  retry() {
    this.errorReason = undefined;
    this.refusals = 0;
    this.refresh();
    void this.flush();
  }

  // ---- changes from the store -------------------------------------------------------------------

  /** The stored value at the path changed (an SSE state, a refetch, or a new `value` prop). */
  setServer(raw: unknown) {
    if (jsonEq(raw, this.server)) {
      if (this.awaitingRemote) {
        // The refetch found the same value: nothing new to merge, so try again.
        this.awaitingRemote = false;
        this.schedule(0);
      }
      return;
    }
    if (this.sent && jsonEq(raw, this.sent)) {
      this.saveId++; // the echo came first: the reply that follows is ignored
      this.confirm(this.sent);
      return;
    }
    if (this.gesture) {
      this.pending = { raw };
      return;
    }
    this.remote(raw);
  }

  private remote(raw: unknown) {
    const old = this.base;
    const theirs = this.load(raw);
    this.server = raw;
    const wasAwaiting = this.awaitingRemote;
    this.awaitingRemote = false;
    if (this.sent) {
      // A save in flight is superseded: its reply is ignored and the next save tests against this value.
      this.saveId++;
      this.sent = null;
    }
    if (this.refetchTimer !== undefined) this.t.clear(this.refetchTimer);
    const dirty = this.dirty();
    let merged = theirs;
    let conflicts = 0;
    if (dirty) {
      const m = mergeDiagrams(old, this.local, theirs);
      merged = m.doc;
      conflicts = m.conflicts;
    }
    this.hist = rebaseHistory(this.hist, old, theirs, merged);
    this.base = theirs;
    this.local = merged;
    if (conflicts) this.say(`The agent changed ${conflicts} item${conflicts === 1 ? "" : "s"} you were editing; your version was kept.`);
    this.refresh();
    if (this.dirty()) this.schedule(wasAwaiting ? 0 : undefined);
  }

  /** Stop timers (unmount). */
  dispose() {
    for (const h of [this.timer, this.refetchTimer, this.noticeTimer]) if (h !== undefined) this.t.clear(h);
    this.timer = this.refetchTimer = this.noticeTimer = undefined;
    this.listeners.clear();
  }
}
