// Interactive pages runtime: boots inside the sandboxed page document served at
// /p/{project}/{page}/{secret}. Loads the page's TSX, compiles it with sucrase,
// provides the `forge` module and keeps state/source live over SSE.
// Built as a classic IIFE (pages-runtime.js): module scripts would need CORS from
// the opaque origin.
import * as React from "react";
import { createRoot } from "react-dom/client";
import { compilePage, loadPage } from "./compile";
import { getPath, type Json } from "./patch";
import { buildEmit } from "./validate";

// ---- store -------------------------------------------------------------------

let state: Json = {};
let allowedTargets: string[] = [];
let version = 0;
const listeners = new Set<() => void>();
const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => void listeners.delete(fn);
};
function setState(s: Json) {
  state = s;
  listeners.forEach((l) => l());
}

const base = (() => {
  const u = new URL(document.baseURI);
  u.search = "";
  u.hash = "";
  return u.href.replace(/\/+$/, "");
})();

// ---- notices -----------------------------------------------------------------

type Notice = { kind: "error" | "note"; text: string } | null;
let setNotice: (n: Notice) => void = () => {};
let noticeTimer: ReturnType<typeof setTimeout> | undefined;
function notify(kind: "error" | "note", text: string, ms = 6000) {
  setNotice({ kind, text });
  clearTimeout(noticeTimer);
  if (ms) noticeTimer = setTimeout(() => setNotice(null), ms);
}

// ---- forge module ------------------------------------------------------------

async function post(body: unknown): Promise<boolean> {
  try {
    const res = await fetch(`${base}/events`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    if (res.ok) return true;
    const msg = (await res.json().catch(() => ({})))?.error ?? res.statusText;
    notify("error", res.status === 429 ? `Slow down: ${msg}` : `Could not send: ${msg}`);
  } catch (e) {
    notify("error", `Could not send: ${(e as Error).message}`);
  }
  return false;
}

/** Send an event to the page's target agents. `page.` is prefixed to the type when missing. */
export async function emit(type: string, data?: unknown, opts?: { targets?: string[] }): Promise<boolean> {
  let body;
  try {
    body = buildEmit(type, data, opts, allowedTargets);
  } catch (e) {
    notify("error", (e as Error).message);
    throw e;
  }
  return post(body);
}

/** The shared state value at a dotted path (`""` = the whole state); re-renders on change. */
export function useForgeState<T = any>(path?: string, fallback?: T): T {
  const v = React.useSyncExternalStore(
    subscribe,
    () => getPath(state, path),
    () => undefined,
  );
  return (v === undefined ? fallback : v) as T;
}

export function Button(props: { event: string; data?: unknown; targets?: string[]; children?: React.ReactNode; className?: string; disabled?: boolean }) {
  const [busy, setBusy] = React.useState(false);
  return (
    <button
      className={props.className ?? "forge-btn"}
      disabled={busy || props.disabled}
      onClick={() => {
        setBusy(true);
        emit(props.event, props.data, props.targets ? { targets: props.targets } : undefined)
          .catch(() => false)
          .finally(() => setBusy(false));
      }}
    >
      {props.children ?? props.event}
    </button>
  );
}

/** A question box: emits `page.question` {id, text}; shows `state.answers[id]` once an agent fills it. */
export function Ask(props: { id: string; prompt?: string; placeholder?: string; multiline?: boolean; targets?: string[] }) {
  const answer = useForgeState<unknown>(`answers.${props.id}`);
  const [text, setText] = React.useState("");
  const [sent, setSent] = React.useState<string | null>(null);
  const send = async () => {
    const t = text.trim();
    if (!t) return;
    if (await emit("page.question", { id: props.id, text: t }, props.targets ? { targets: props.targets } : undefined).catch(() => false)) {
      setSent(t);
      setText("");
    }
  };
  const has = answer !== undefined && answer !== null && answer !== "";
  return (
    <div className="forge-ask">
      {props.prompt && <div className="forge-ask-prompt">{props.prompt}</div>}
      <div className="forge-ask-row">
        {props.multiline ? (
          <textarea value={text} rows={3} placeholder={props.placeholder ?? "Type here…"} onChange={(e) => setText(e.target.value)} />
        ) : (
          <input value={text} placeholder={props.placeholder ?? "Type here…"} onChange={(e) => setText(e.target.value)} onKeyDown={(e) => e.key === "Enter" && void send()} />
        )}
        <button className="forge-btn" disabled={!text.trim()} onClick={() => void send()}>
          Send
        </button>
      </div>
      {sent && !has && <div className="forge-pending">Asked: “{sent}” — waiting for an answer…</div>}
      {has && <div className="forge-answer">{typeof answer === "string" ? answer : JSON.stringify(answer, null, 2)}</div>}
    </div>
  );
}

const forgeModule = { useForgeState, emit, Button, Ask };

// ---- error reporting -----------------------------------------------------------

const reported = new Set<string>();
function report(kind: "compile" | "runtime", err: unknown) {
  const e = err as Error;
  const message = String(e?.message ?? err).slice(0, 2000);
  const key = `${kind}:${version}:${message}`;
  notify("error", `${kind === "compile" ? "Compile error" : "Error"}: ${message}`, 0);
  if (reported.has(key) || reported.size > 20) return;
  reported.add(key);
  void post({ type: "page.error", data: { kind, message, version, stack: String(e?.stack ?? "").slice(0, 2000) } });
}

class Boundary extends React.Component<{ children: React.ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  componentDidCatch(error: Error) {
    report("runtime", error);
  }
  render() {
    return this.state.failed ? null : this.props.children;
  }
}

window.addEventListener("error", (ev) => report("runtime", ev.error ?? ev.message));
window.addEventListener("unhandledrejection", (ev) => report("runtime", ev.reason));

// ---- app -------------------------------------------------------------------

async function getJson(path: string) {
  const res = await fetch(`${base}${path}`, { headers: { accept: "application/json" } });
  if (!res.ok) throw Object.assign(new Error(res.statusText), { status: res.status });
  return res.json();
}

function App() {
  const [Page, setPage] = React.useState<{ C: React.ComponentType; v: number } | null>(null);
  const [gone, setGone] = React.useState<string | null>(null);
  const [notice, setN] = React.useState<Notice>(null);
  setNotice = setN;

  React.useEffect(() => {
    let closed = false;
    let es: EventSource | undefined;

    const loadSource = async () => {
      try {
        const src = await getJson("/source");
        if (src.version === version) return;
        version = src.version;
        allowedTargets = (src.targets ?? []).map((t: unknown) => (typeof t === "string" ? t : `worker:${(t as any).worker}${(t as any).worktree ? "@" + (t as any).worktree : ""}`));
        if (src.title) document.title = src.title;
        try {
          const C = loadPage(compilePage(src.source), { react: React, forge: forgeModule }, React) as React.ComponentType;
          if (!closed) {
            setPage({ C, v: src.version });
            setN((n) => (n?.kind === "error" ? null : n));
          }
        } catch (e) {
          report("compile", e);
        }
      } catch (e) {
        if ((e as { status?: number }).status === 404) setGone("This link is no longer valid.");
        else notify("error", `Could not load the page: ${(e as Error).message}`);
      }
    };
    const loadState = async () => {
      try {
        setState(await getJson("/state"));
      } catch {
        /* the stream reports revocation */
      }
    };

    const connect = () => {
      es = new EventSource(`${base}/stream`);
      es.addEventListener("hello", () => void Promise.all([loadSource(), loadState()]));
      es.addEventListener("state", (e) => setState(JSON.parse((e as MessageEvent).data)));
      es.addEventListener("source", () => void loadSource());
      es.addEventListener("revoked", () => {
        es?.close();
        setGone("This page was removed or its link was changed.");
      });
    };
    void loadSource().then(loadState).then(connect);
    return () => {
      closed = true;
      es?.close();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  if (gone) return <div className="forge-gone">{gone}</div>;
  return (
    <>
      {Page && (
        <Boundary key={Page.v}>
          <Page.C />
        </Boundary>
      )}
      {notice && <div className={notice.kind === "error" ? "forge-banner" : "forge-note"}>{notice.text}</div>}
    </>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
