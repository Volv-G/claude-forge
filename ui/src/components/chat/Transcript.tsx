import { Icon } from "../Icon";
import { memo, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { TurnChip } from "../TurnChip";
import type { ExecStatus, JsonValue, LogEntry, NoticeLevel, RunSummary } from "../../api/types";
import { elapsed, fmtCost, fmtShortTime, fmtTime, useNow } from "../../util/format";
import { navigate } from "../../util/nav";
import { runHref } from "../../util/routes";
import { useIsMobile } from "../../util/mobile";
import { groupNotices, worstLevel } from "../../util/notices";
import type { ChatItem, NoticeEntry } from "../../util/notices";
import type { ChatTarget } from "../../util/chatTarget";
import { CHAT_WINDOW, CHAT_WINDOW_STEP, windowStart } from "../../util/chatWindow";
import { countRender } from "../../util/renderCount";
import { StatusPill } from "../common";
import { Stamp, ToolTime } from "../Stamp";
import { Markdown } from "../Markdown";
import { QuestionEntry } from "../QuestionEntry";
import { UserText } from "../UserText";
import { SentFileChips } from "../AttachmentChips";
import { ChatPinsContext, PinMark } from "./ChatPins";
import { CodeQuote } from "./CodeQuote";
import { ScreenshotEntry } from "../ScreenshotEntry";

type ToolUse = Extract<LogEntry, { kind: "tool_use" }>;
type ToolResult = Extract<LogEntry, { kind: "tool_result" }>;

/** Strip the MCP prefix: `mcp__forge__start_run` → `start_run`, `mcp__x__y` → `x.y`. */
function toolName(name: string): string {
  if (name.startsWith("mcp__forge__")) return name.slice("mcp__forge__".length);
  if (name.startsWith("mcp__overseer__")) return name.slice("mcp__overseer__".length);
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
  navigate(runHref(id));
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
        <ToolTime use={use} result={result} />
        <Stamp ts={use.ts} />
      </button>
      {open && (
        <div className="chat-tool-body">
          <div className="muted tiny">input</div>
          <pre className="mono">{JSON.stringify(use.input, null, 2)}</pre>
          {result && (
            <>
              <div className="muted tiny">
                {result.is_error ? "error" : "result"} <Stamp ts={result.ts} />
              </div>
              <pre className="mono">{result.content || "(empty)"}</pre>
            </>
          )}
        </div>
      )}
    </div>
  );
});

function Thinking({ text, ts }: { text: string; ts: string }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="chat-thinking">
      <button className="link small" onClick={() => setOpen(!open)}>
        {open ? "▾" : "▸"} thinking
      </button>{" "}
      <Stamp ts={ts} />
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

/** Compact time on phones (full date in the tooltip), the full stamp on desktop. */
function Time({ ts, className }: { ts: string; className?: string }) {
  const mobile = useIsMobile();
  return (
    <span className={className} title={fmtTime(ts)}>
      {mobile ? fmtShortTime(ts) : fmtTime(ts)}
    </span>
  );
}

function Notice({ entry }: { entry: NoticeEntry }) {
  // One line on phones; tap the text for the rest (errors and warnings always show up to 3 lines).
  const [open, setOpen] = useState(false);
  return (
    <div className={`chat-notice lvl-${entry.level}${open ? " expanded" : ""}`} data-msg={entry.seq}>
      <span className="chat-notice-icon">{NOTICE_ICON[entry.level] ?? "ℹ"}</span>
      <span className="chat-notice-text" onClick={() => setOpen((o) => !o)}>
        {entry.text}
      </span>
      {entry.steer && <span className="muted tiny" title="Delivered into the running turn">delivered mid-turn</span>}
      {entry.run_id && (
        <button className="link small chat-notice-open" onClick={() => openRun(entry.run_id!)}>
          open run
        </button>
      )}
      <Time ts={entry.ts} className="muted tiny chat-notice-time" />
      <PinMark seq={entry.seq} />
    </div>
  );
}

/** Consecutive progress notices of one run as one expandable row: the latest status stays visible. */
const NoticeGroup = memo(
  function NoticeGroup({ runId, notices, run }: { runId: string; notices: NoticeEntry[]; run?: RunSummary }) {
  countRender("NoticeGroup");
  const [open, setOpen] = useState(false);
  const { focus } = useContext(ChatPinsContext);
  // A link to one of its notices opens the group first.
  useEffect(() => {
    if (focus !== null && notices.some((n) => n.seq === focus)) setOpen(true);
  }, [focus, notices]);
  const latest = notices[notices.length - 1];
  const level = worstLevel(notices);
  const problems = notices.filter((n) => n.level === "error" || n.level === "warning").length;
  const name = run?.label || run?.pipeline_name || runId;
  return (
    <div className={`chat-notice-group lvl-${level}`}>
      <div className={`chat-notice lvl-${level} group-head`}>
        <button className="chat-group-toggle" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
          <span className="chat-notice-icon">{NOTICE_ICON[level]}</span>
          <span className="chat-group-title">
            Run {name}: {notices.length} updates{problems > 0 ? ` · ${level === "error" ? "✕" : "⚠"}${problems}` : ""}
          </span>
          <span className="caret">{open ? "▾" : "▸"}</span>
        </button>
        <button className="link small chat-notice-open" onClick={() => openRun(runId)}>
          open run
        </button>
        <Time ts={latest.ts} className="muted tiny chat-notice-time" />
      </div>
      {!open && (
        <div className={`chat-group-latest lvl-${latest.level}`} title={latest.text}>
          {latest.text}
        </div>
      )}
      {open && (
        <div className="chat-group-body">
          {notices.map((n) => (
            <Notice key={n.seq} entry={n} />
          ))}
        </div>
      )}
    </div>
  );
  },
  // The groups are rebuilt on every render; the same notices (and run) are the same row.
  (a, b) => a.runId === b.runId && a.run === b.run && a.notices.length === b.notices.length && a.notices.every((n, i) => n === b.notices[i]),
);

/** One transcript row. Memoized on its own entry (and its tool result or run): another row's change does not render it. */
const Entry = memo(function Entry({
  entry,
  result,
  run,
  chatId,
  kind,
}: {
  chatId: string;
  kind: ChatTarget["kind"];
  entry: LogEntry;
  result?: ToolResult;
  run?: RunSummary;
}) {
  countRender("Entry");
  const target = { id: chatId, kind };
  switch (entry.kind) {
    case "user_message":
      return (
        <div className="chat-user">
          <div className="chat-user-meta muted tiny">
            {entry.author ?? "you"} · <Time ts={entry.ts} />
            {entry.steer && (
              <span className="chat-steer-tag" title="Delivered into the turn that was already running"> · steered</span>
            )}
          </div>
          <div className="chat-bubble" data-msg={entry.seq}>
            <PinMark seq={entry.seq} />
            {entry.context && <CodeQuote context={entry.context} />}
            <UserText text={entry.text} images={entry.images ?? NO_IMAGES} chatId={chatId} />
            <SentFileChips chatId={chatId} files={entry.files ?? NO_FILES} />
          </div>
        </div>
      );
    case "agent_text":
      return (
        <div className="chat-prime" data-msg={entry.seq}>
          <PinMark seq={entry.seq} />
          <Icon name={target.kind === "overseer" ? "overseer" : "prime"} size={24} />
          <div className="chat-prime-body">
            <Stamp ts={entry.ts} className="muted tiny chat-prime-time" />
            <Markdown text={entry.text} />
          </div>
        </div>
      );
    case "agent_thinking":
      return <Thinking text={entry.text} ts={entry.ts} />;
    case "tool_use":
      return <ToolRow use={entry} result={result} />;
    case "tool_result":
      // Shown with its tool_use; an orphan result (use not loaded) still renders.
      return null;
    case "notice":
      return <Notice entry={entry} />;
    case "question":
      return <QuestionEntry entry={entry} chatId={chatId} />;
    case "screenshot":
      return <ScreenshotEntry seq={entry.seq} ts={entry.ts} shot={entry.shot} url={entry.url} />;
    case "run_started":
      return <RunCard runId={entry.run_id} pipeline={entry.pipeline} label={entry.label} run={run} />;
    case "agent_result":
      return (
        <div className={`chat-turn ${entry.is_error ? "error" : ""}`}>
          {entry.is_error ? `turn ended: ${entry.subtype}` : "turn"} · {entry.num_turns} steps · {fmtCost(entry.cost_usd)} <TurnChip turn={entry.turn} /> <Stamp ts={entry.ts} />
          {entry.is_error && entry.result && <div className="err-line">{entry.result}</div>}
        </div>
      );
    case "system":
    case "stderr":
    case "stdout":
      return (
        <div className={`chat-sys mono ${entry.kind}`}>
          <Stamp ts={entry.ts} /> {entry.text}
        </div>
      );
    case "agent_init":
      return null;
  }
});

const NO_IMAGES: never[] = [];
const NO_FILES: never[] = [];

function hasOrphan(entry: LogEntry, uses: Set<string>): boolean {
  return entry.kind === "tool_result" && !uses.has(entry.tool_use_id);
}

/** The latest entries of a chat (the older ones behind "Load earlier"): tool calls paired with their results, notices grouped per run on phones. */
export const Transcript = memo(function Transcript({
  entries,
  runs,
  target,
  focusSeq = null,
}: {
  entries: LogEntry[];
  runs: Record<string, RunSummary>;
  target: ChatTarget;
  /** The `?msg=` message: shown even when it is older than the window. */
  focusSeq?: number | null;
}) {
  countRender("Transcript");
  const mobile = useIsMobile();
  const [limit, setLimit] = useState(CHAT_WINDOW);
  const { results, uses } = useMemo(() => {
    const results = new Map<string, ToolResult>();
    const uses = new Set<string>();
    for (const e of entries) {
      if (e.kind === "tool_result") results.set(e.tool_use_id, e);
      else if (e.kind === "tool_use") uses.add(e.id);
    }
    return { results, uses };
  }, [entries]);
  const start = windowStart(entries, limit, focusSeq);
  const shown = useMemo(() => (start > 0 ? entries.slice(start) : entries), [entries, start]);
  const items = useMemo(() => (mobile ? groupNotices(shown) : shown.map((entry): ChatItem => ({ type: "entry", entry }))), [mobile, shown]);

  // "Load earlier" keeps what the user looks at where it is (unless the browser's scroll anchoring already did).
  const anchor = useRef<{ el: Element; height: number; top: number } | null>(null);
  useLayoutEffect(() => {
    const a = anchor.current;
    anchor.current = null;
    if (a && Math.abs(a.el.scrollTop - a.top) < 1) a.el.scrollTop = a.top + (a.el.scrollHeight - a.height);
  }, [start]);
  const loadEarlier = (e: React.MouseEvent<HTMLButtonElement>) => {
    const el = e.currentTarget.closest(".chat-scroll");
    if (el) anchor.current = { el, height: el.scrollHeight, top: el.scrollTop };
    setLimit(entries.length - start + CHAT_WINDOW_STEP);
  };

  const renderEntry = (e: LogEntry) =>
    hasOrphan(e, uses) && e.kind === "tool_result" ? (
      <div key={e.seq} className={`chat-sys mono ${e.is_error ? "stderr" : ""}`}>
        <Stamp ts={e.ts} /> {e.content}
      </div>
    ) : (
      <Entry
        key={e.seq}
        entry={e}
        result={e.kind === "tool_use" ? results.get(e.id) : undefined}
        run={e.kind === "run_started" ? runs[e.run_id] : undefined}
        chatId={target.id}
        kind={target.kind}
      />
    );

  return (
    <>
      {start > 0 && (
        <button className="btn small chat-load-earlier" onClick={loadEarlier}>
          Load earlier ({start} more)
        </button>
      )}
      {items.map((it) =>
        it.type === "group" ? (
          <NoticeGroup key={`g${it.notices[0].seq}`} runId={it.runId} notices={it.notices} run={runs[it.runId]} />
        ) : (
          renderEntry(it.entry)
        ),
      )}
    </>
  );
}, (a, b) => a.entries === b.entries && a.runs === b.runs && a.focusSeq === b.focusSeq && a.target.id === b.target.id && a.target.kind === b.target.kind);
