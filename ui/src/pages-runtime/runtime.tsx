// Interactive pages runtime: boots inside the sandboxed page document served at
// /p/{project}/{page}/{secret}. Loads the page's TSX, compiles it with sucrase,
// provides the `forge` module and keeps state/source live over SSE.
// Built as a classic IIFE (pages-runtime.js): module scripts would need CORS from
// the opaque origin.
import * as React from "react";
import { createRoot } from "react-dom/client";
import { compilePage, loadPage } from "./compile";
import { getPath, type Json } from "./patch";
import { buildEmit, sendEvent } from "./validate";
import { agentName, agentText, ago, anyWorking, applyActivity, emptyActivity, eventRows, isActive, noteSent, phase, type Activity } from "./activity";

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

// ---- activity (target agents and delivery of this page's events) -------------

let activity: Activity = emptyActivity;
const activityListeners = new Set<() => void>();
function setActivity(a: Activity) {
  activity = a;
  activityListeners.forEach((l) => l());
}
const subscribeActivity = (fn: () => void) => {
  activityListeners.add(fn);
  return () => void activityListeners.delete(fn);
};
function useActivity(): Activity {
  return React.useSyncExternalStore(
    subscribeActivity,
    () => activity,
    () => emptyActivity,
  );
}
function useNow(ms = 1000): number {
  const [now, setNow] = React.useState(Date.now());
  React.useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(t);
  }, [ms]);
  return now;
}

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

/** Resolves to the event id, or `false` after showing the error. */
async function post(body: { type: string; data?: unknown; targets?: string[] }): Promise<string | false> {
  const r = await sendEvent(fetch, `${base}/events`, body);
  if ("id" in r) {
    setActivity(noteSent(activity, r.id, body.type));
    return r.id;
  }
  notify("error", r.status === 429 ? `Slow down: ${r.error}` : `Could not send: ${r.error}`);
  return false;
}

/** Send an event to the page's target agents. `page.` is prefixed to the type when missing.
 *  Resolves to the event id (truthy) or `false` when it could not be sent. */
export async function emit(type: string, data?: unknown, opts?: { targets?: string[] }): Promise<string | false> {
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
  // undefined: nothing sent; null: sending; string: the event id
  const [id, setId] = React.useState<string | null | undefined>(undefined);
  const act = useActivity();
  const ph = id === undefined ? null : phase(act, id);
  // Show the status while it is in flight and briefly after it ended.
  const [shown, setShown] = React.useState(false);
  React.useEffect(() => {
    if (!ph) return;
    if (isActive(ph.status)) return setShown(true);
    const t = setTimeout(() => setShown(false), 4000);
    return () => clearTimeout(t);
  }, [ph?.status, ph?.text]);
  return (
    <span className="forge-btn-wrap">
      <button
        className={props.className ?? "forge-btn"}
        disabled={busy || props.disabled}
        onClick={() => {
          setBusy(true);
          setId(null);
          emit(props.event, props.data, props.targets ? { targets: props.targets } : undefined)
            .catch(() => false as const)
            .then((r) => setId(r || undefined))
            .finally(() => setBusy(false));
        }}
      >
        {props.children ?? props.event}
      </button>
      {ph && shown && <span className={`forge-status ${ph.status}`}>{ph.text}</span>}
    </span>
  );
}

/** A question box: emits `page.question` {id, text}; shows `state.answers[id]` once an agent fills it. */
export function Ask(props: { id: string; prompt?: string; placeholder?: string; multiline?: boolean; targets?: string[] }) {
  const answer = useForgeState<unknown>(`answers.${props.id}`);
  const [text, setText] = React.useState("");
  const [sent, setSent] = React.useState<string | null>(null);
  const [eventId, setEventId] = React.useState<string | null | undefined>(undefined);
  const act = useActivity();
  const ph = eventId === undefined ? null : phase(act, eventId);
  const who = act.deliveries.find((d) => d.id === eventId && d.status === "working");
  const send = async () => {
    const t = text.trim();
    if (!t) return;
    setEventId(null);
    const r = await emit("page.question", { id: props.id, text: t }, props.targets ? { targets: props.targets } : undefined).catch(() => false as const);
    if (r) {
      setSent(t);
      setEventId(r);
      setText("");
    } else setEventId(undefined);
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
      {sent && !has && (
        <div className="forge-pending">
          Asked: “{sent}” —{" "}
          {ph?.status === "working" && who
            ? `${agentName(who.target)} is thinking…`
            : ph?.status === "failed"
              ? `${ph.text}; try again`
              : ph?.status === "done"
                ? "the agent finished without an answer yet…"
                : ph && ph.status !== "sending"
                  ? `${ph.text}, waiting for an answer…`
                  : "waiting for an answer…"}
        </div>
      )}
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
      } catch (e) {
        if ((e as { status?: number }).status === 404) setGone("This page was removed or its link was changed.");
        /* otherwise the stream reports revocation */
      }
    };

    const connect = () => {
      es = new EventSource(`${base}/stream`);
      // EventSource hides the status of a failed (re)connect: probe /state to tell a revoked link (404) from a network blip.
      es.onerror = () => {
        void getJson("/state").catch((e) => {
          if ((e as { status?: number }).status === 404) {
            es?.close();
            setGone("This page was removed or its link was changed.");
          }
        });
      };
      es.addEventListener("hello", () => void Promise.all([loadSource(), loadState()]));
      es.addEventListener("state", (e) => {
        setState(JSON.parse((e as MessageEvent).data));
        setActivity(applyActivity(activity, "state", null));
      });
      es.addEventListener("source", () => {
        setActivity(applyActivity(activity, "source", null));
        void loadSource();
      });
      for (const name of ["activity", "agents", "delivery"]) {
        es.addEventListener(name, (e) => {
          try {
            setActivity(applyActivity(activity, name, JSON.parse((e as MessageEvent).data)));
          } catch {
            /* ignore a bad payload */
          }
        });
      }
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

// ---- slim header (standalone view only; Forge embeds the page without it) --------

/** Where the page lives inside the Forge app: `<prefix>/#/projects/<project>/pages/<page>`. */
function forgeUrl(href: string): string | null {
  const u = new URL(href);
  const m = u.pathname.match(/^(.*)\/p\/([^/]+)\/([^/]+)\/[^/]+\/?$/);
  return m ? `${u.origin}${m[1]}/#/projects/${m[2]}/pages/${m[3]}` : null;
}

function SlimBar() {
  const act = useActivity();
  const now = useNow();
  const [open, setOpen] = React.useState(false);
  const [title, setTitle] = React.useState(document.title);
  React.useEffect(() => {
    const obs = new MutationObserver(() => setTitle(document.title));
    obs.observe(document.querySelector("title")!, { childList: true });
    return () => obs.disconnect();
  }, []);
  const rows = eventRows(act, 10);
  const inflight = rows.filter((r) => isActive(r.status)).length;
  const url = forgeUrl(window.location.href);
  const working = anyWorking(act.agents);
  return (
    <div className="forge-bar">
      <span className="forge-bar-brand">◆ Forge</span>
      <span className="forge-bar-title">{title}</span>
      <span className="forge-bar-grow" />
      {act.agents.map((a) => (
        <span key={a.target} className={`forge-bar-agent ${a.state}`} title={agentText(a)}>
          <span className={`forge-dot${a.state === "working" ? " pulse" : ""}`} />
          {agentText(a)}
        </span>
      ))}
      {act.lastUpdate != null && <span className="forge-bar-dim">updated {ago(act.lastUpdate, now)}</span>}
      <button className={`forge-bar-btn${working || inflight ? " live" : ""}`} onClick={() => setOpen((v) => !v)} aria-expanded={open}>
        Activity{inflight ? ` (${inflight})` : ""}
      </button>
      {url && (
        <a className="forge-bar-btn" href={url} target="_top">
          Open in Forge
        </a>
      )}
      {open && (
        <div className="forge-pop">
          {rows.length === 0 && <div className="forge-bar-dim">No events sent yet.</div>}
          {rows.map((r) => (
            <div key={r.id} className="forge-pop-row">
              <span className="forge-pop-type">{r.type}</span>
              <span className={`forge-status ${r.status}`}>{r.text}</span>
              <span className="forge-bar-dim">{ago(r.at, now)}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
// Top-level (not inside Forge's iframe): Forge's own slim header with activity indicators.
const barEl = document.getElementById("forge-bar");
if (barEl && window.self === window.top) createRoot(barEl).render(<SlimBar />);
