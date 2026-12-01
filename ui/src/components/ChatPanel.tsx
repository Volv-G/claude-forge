import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { api } from "../api/client";
import type { ChatStatus, ExecStatus, JsonValue, LogEntry, NoticeLevel, Project, RunSummary } from "../api/types";
import { hasRole } from "../api/types";
import type { ChatState } from "../state/chatState";
import { useAuth } from "../state/auth";
import { elapsed, fmtCost, fmtTime, navigate, useNow } from "../util/format";
import { StatusPill } from "./common";
import { Markdown } from "./Markdown";

type ToolUse = Extract<LogEntry, { kind: "tool_use" }>;
type ToolResult = Extract<LogEntry, { kind: "tool_result" }>;

/** Strip the MCP prefix: `mcp__forge__start_run` → `start_run`, `mcp__x__y` → `x.y`. */
function toolName(name: string): string {
  if (name.startsWith("mcp__forge__")) return name.slice("mcp__forge__".length);
  const m = name.match(/^mcp__([^_]+(?:_[^_]+)*)__(.+)$/);
  return m ? `${m[1]}.${m[2]}` : name;
}

/** The most telling input field of a tool call, for the collapsed row. */
function toolSummary(input: JsonValue): string {
  if (!input || typeof input !== "object" || Array.isArray(input)) return "";
  const o = input as Record<string, JsonValue>;
  for (const k of ["pipeline", "name", "run_id", "node_id", "worker", "file_path", "path", "pattern", "command", "query", "url", "text"]) {
    const v = o[k];
    if (typeof v === "string" && v.trim()) {
      const s = v.replace(/\s+/g, " ").trim();
      return s.length > 90 ? `${s.slice(0, 90)}…` : s;
    }
  }
  return "";
}

const NOTICE_ICON: Record<NoticeLevel, string> = { info: "ℹ", success: "✓", warning: "⚠", error: "✕" };
const COUNT_ORDER: ExecStatus[] = ["running", "succeeded", "failed", "pending", "skipped", "cancelled"];

function openRun(id: string) {
  navigate(`#/runs/${encodeURIComponent(id)}`);
}

const ToolRow = memo(function ToolRow({ use, result }: { use: ToolUse; result?: ToolResult }) {
  const [open, setOpen] = useState(false);
  const summary = toolSummary(use.input);
  const state = !result ? "pending" : result.is_error ? "error" : "ok";
  return (
    <div className={`chat-tool ${state}`}>
      <button className="chat-tool-head" onClick={() => setOpen(!open)}>
        <span className="caret">{open ? "▾" : "▸"}</span>
        <span className="chat-tool-icon">{state === "pending" ? "◐" : state === "error" ? "✕" : "✓"}</span>
        <span className="mono chat-tool-name">{toolName(use.name)}</span>
        {summary && <span className="chat-tool-sum muted">{summary}</span>}
      </button>
      {open && (
        <div className="chat-tool-body">
          <div className="muted tiny">input</div>
          <pre className="mono">{JSON.stringify(use.input, null, 2)}</pre>
          {result && (
            <>
              <div className="muted tiny">{result.is_error ? "error" : "result"}</div>
              <pre className="mono">{result.content || "(empty)"}</pre>
            </>
          )}
        </div>
      )}
    </div>
  );
});

function Thinking({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="chat-thinking">
      <button className="link small" onClick={() => setOpen(!open)}>
        {open ? "▾" : "▸"} thinking
      </button>
      {open && <div className="chat-thinking-body">{text}</div>}
    </div>
  );
}

function RunCard({ runId, pipeline, label, run }: { runId: string; pipeline: string; label?: string; run?: RunSummary }) {
  const now = useNow(run?.status === "running");
  return (
    <div className={`chat-run st-${run?.status ?? "pending"}`}>
      <div className="chat-run-top">
        <span className="chat-run-kind">▣ RUN</span>
        <span className="strong">{label || pipeline}</span>
        {label && <span className="muted small">{pipeline}</span>}
        <div className="spacer" />
        {run ? <StatusPill status={run.status} paused={run.paused} /> : <span className="muted small">starting…</span>}
      </div>
      <div className="chat-run-meta">
        {run && (
          <>
            <span className="counts">
              {COUNT_ORDER.filter((s) => run.counts[s]).map((s) => (
                <span key={s} className={`count st-${s}`} title={s}>
                  {run.counts[s]} {s}
                </span>
              ))}
            </span>
            <span className="muted small">⏱ {elapsed(run.created_at, run.ended_at, now)}</span>
            {run.cost_usd > 0 && <span className="muted small">{fmtCost(run.cost_usd)}</span>}
          </>
        )}
        <div className="spacer" />
        <span className="mono tiny muted">{runId}</span>
        <button className="btn small" onClick={() => openRun(runId)}>
          Open graph →
        </button>
      </div>
      {run?.error && <div className="err-line small" title={run.error}>{run.error}</div>}
    </div>
  );
}

function Entry({
  entry,
  results,
  runs,
}: {
  entry: LogEntry;
  results: Map<string, ToolResult>;
  runs: Record<string, RunSummary>;
}) {
  switch (entry.kind) {
    case "user_message":
      return (
        <div className="chat-user">
          <div className="chat-user-meta muted tiny">
            {entry.author ?? "you"} · {fmtTime(entry.ts)}
          </div>
          <div className="chat-bubble">{entry.text}</div>
        </div>
      );
    case "agent_text":
      return (
        <div className="chat-prime">
          <Markdown text={entry.text} />
        </div>
      );
    case "agent_thinking":
      return <Thinking text={entry.text} />;
    case "tool_use":
      return <ToolRow use={entry} result={results.get(entry.id)} />;
    case "tool_result":
      // Shown with its tool_use; an orphan result (use not loaded) still renders.
      return null;
    case "notice":
      return (
        <div className={`chat-notice lvl-${entry.level}`}>
          <span className="chat-notice-icon">{NOTICE_ICON[entry.level] ?? "ℹ"}</span>
          <span className="chat-notice-text">{entry.text}</span>
          {entry.run_id && (
            <button className="link small" onClick={() => openRun(entry.run_id!)}>
              open run
            </button>
          )}
          <span className="muted tiny chat-notice-time">{fmtTime(entry.ts)}</span>
        </div>
      );
    case "run_started":
      return <RunCard runId={entry.run_id} pipeline={entry.pipeline} label={entry.label} run={runs[entry.run_id]} />;
    case "agent_result":
      return (
        <div className={`chat-turn ${entry.is_error ? "error" : ""}`}>
          {entry.is_error ? `turn ended: ${entry.subtype}` : "turn"} · {entry.num_turns} steps · {fmtCost(entry.cost_usd)}
          {entry.is_error && entry.result && <div className="err-line">{entry.result}</div>}
        </div>
      );
    case "system":
    case "stderr":
    case "stdout":
      return <div className={`chat-sys mono ${entry.kind}`}>{entry.text}</div>;
    case "agent_init":
      return null;
  }
}

function hasOrphan(entry: LogEntry, uses: Set<string>): boolean {
  return entry.kind === "tool_result" && !uses.has(entry.tool_use_id);
}

function Composer({
  projectId,
  status,
  canChat,
  roleNeeded,
  archived,
}: {
  projectId: string;
  status: ChatStatus | null;
  canChat: boolean;
  roleNeeded: string;
  archived: boolean;
}) {
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const ref = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    setText("");
    setErr(null);
  }, [projectId]);

  const send = async () => {
    const t = text.trim();
    if (!t || sending) return;
    setSending(true);
    setErr(null);
    try {
      await api.sendChat(projectId, t);
      setText("");
      ref.current?.focus();
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setSending(false);
    }
  };

  if (archived) {
    return (
      <div className="chat-composer disabled">
        <span className="muted small">This project is archived (read-only). Restore it in the project panel to chat with Prime.</span>
      </div>
    );
  }
  if (!canChat) {
    return (
      <div className="chat-composer disabled">
        <span className="muted small">Read-only: chatting with Prime requires the {roleNeeded} role (Prime can run arbitrary pipelines).</span>
      </div>
    );
  }
  return (
    <div className="chat-composer">
      {err && <div className="callout error">{err}</div>}
      <div className="chat-composer-row">
        <textarea
          ref={ref}
          rows={Math.min(8, Math.max(2, text.split("\n").length))}
          value={text}
          placeholder={status?.busy ? "Prime is working — your message will be queued for its next turn…" : "Message Prime…  (Enter to send, Shift+Enter for a new line)"}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              void send();
            }
          }}
        />
        <button className="btn primary" disabled={!text.trim() || sending} onClick={() => void send()}>
          {sending ? "…" : status?.busy ? "Queue" : "Send"}
        </button>
      </div>
    </div>
  );
}

export function ChatPanel({ project, chat }: { project: Project; chat: ChatState }) {
  const { me } = useAuth();
  const roleNeeded = me?.policy?.prime_role ?? "admin";
  const canChat = !me?.auth_enabled || hasRole(me?.user?.role, roleNeeded);
  const status = chat.status;
  const archived = !!project.archived_at;
  const scroller = useRef<HTMLDivElement>(null);
  const atBottom = useRef(true);
  const [actionErr, setActionErr] = useState<string | null>(null);

  const { results, uses } = useMemo(() => {
    const results = new Map<string, ToolResult>();
    const uses = new Set<string>();
    for (const e of chat.entries) {
      if (e.kind === "tool_result") results.set(e.tool_use_id, e);
      else if (e.kind === "tool_use") uses.add(e.id);
    }
    return { results, uses };
  }, [chat.entries]);

  // Stick to the bottom while the user hasn't scrolled up.
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && atBottom.current) el.scrollTop = el.scrollHeight;
  }, [chat.entries, status?.busy]);
  useEffect(() => {
    atBottom.current = true;
  }, [project.id]);

  const act = async (fn: () => Promise<unknown>, confirmText?: string) => {
    if (confirmText && !confirm(confirmText)) return;
    setActionErr(null);
    try {
      await fn();
    } catch (e) {
      setActionErr((e as Error).message);
    }
  };

  return (
    <div className="chat">
      <div className="chat-head">
        <span className="chat-title">
          <span className="prime-mark">✦</span> Prime
          <span className="muted"> · {project.name}</span>
        </span>
        {archived && <span className="tag">archived</span>}
        <span className={`conn ${chat.connected ? "on" : "off"}`} title={chat.connected ? "Live" : "Disconnected — retrying"}>
          ●
        </span>
        {status && status.total_cost_usd > 0 && (
          <span className="muted small" title="Prime's own cost (all turns)">
            {fmtCost(status.total_cost_usd)}
          </span>
        )}
        <div className="spacer" />
        {canChat && status?.busy && (
          <button className="btn danger small" onClick={() => act(() => api.stopChat(project.id))}>
            ■ Stop
          </button>
        )}
        {canChat && !archived && (
          <button
            className="btn ghost small"
            disabled={!!status?.busy}
            title={status?.busy ? "Stop Prime first" : "Start a new Prime conversation (history stays visible)"}
            onClick={() => act(() => api.resetChat(project.id), "Start a new conversation with Prime? It will forget this conversation (workers keep their memory).")}
          >
            New conversation
          </button>
        )}
      </div>
      {actionErr && <div className="callout error chat-callout">{actionErr}</div>}
      {status?.last_error && !status.busy && <div className="callout error chat-callout">{status.last_error}</div>}

      <div
        className="chat-scroll"
        ref={scroller}
        onScroll={(e) => {
          const el = e.currentTarget;
          atBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
        }}
      >
        <div className="chat-log">
          {!chat.loaded && <div className="muted pad">Connecting…</div>}
          {chat.loaded && chat.entries.length === 0 && (
            <div className="chat-empty">
              <div className="chat-empty-title">Talk to Prime</div>
              <p className="muted">
                Prime runs this project. Describe what you want and it designs a workflow, runs it with ephemeral or permanent
                worker agents, and reports progress here.
              </p>
              <ul className="muted small">
                <li>“Build a coder → reviewer → tester loop that implements the TODOs in src/, until review and tests are green.”</li>
                <li>“Run the test suite nightly-style and summarize failures.”</li>
                <li>“What workflows and workers does this project have?”</li>
              </ul>
            </div>
          )}
          {chat.entries.map((e) =>
            hasOrphan(e, uses) && e.kind === "tool_result" ? (
              <div key={e.seq} className={`chat-sys mono ${e.is_error ? "stderr" : ""}`}>
                {e.content}
              </div>
            ) : (
              <Entry key={e.seq} entry={e} results={results} runs={chat.runs} />
            ),
          )}
          {status?.busy && (
            <div className="chat-working">
              <span className="dots">
                <i />
                <i />
                <i />
              </span>
              Prime is working…
              {status.queued > 0 && <span className="muted small"> · {status.queued} queued</span>}
            </div>
          )}
          {!status?.busy && status && status.queued > 0 && <div className="chat-working muted">{status.queued} message(s) queued</div>}
        </div>
      </div>
      <Composer projectId={project.id} status={status} canChat={canChat} roleNeeded={roleNeeded} archived={archived} />
    </div>
  );
}
