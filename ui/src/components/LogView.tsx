import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Execution, LogEntry } from "../api/types";
import { JsonView } from "./common";
import { Stamp, ToolTime } from "./Stamp";
import { fmtCost } from "../util/format";
import { ScreenshotEntry } from "./ScreenshotEntry";
import { ChatPinsContext, MessageActions, PinMark, focusMessage } from "./chat/ChatPins";
import type { ChatPins } from "./chat/ChatPins";
import { useContext } from "react";
import { LOG_WINDOW, compactScript, parseAnsi } from "../util/logText";

type ToolUse = Extract<LogEntry, { kind: "tool_use" }>;
type ToolResult = Extract<LogEntry, { kind: "tool_result" }>;

/** Minimal markdown: ``` fences, `inline code`, **bold**. Everything else is pre-wrapped text. */
function MarkdownLite({ text }: { text: string }) {
  const parts = text.split(/```/);
  return (
    <div className="md">
      {parts.map((part, i) => {
        if (i % 2 === 1) {
          const nl = part.indexOf("\n");
          const body = nl >= 0 && /^[\w+-]*$/.test(part.slice(0, nl).trim()) ? part.slice(nl + 1) : part;
          return (
            <pre key={i} className="md-code">
              {body.replace(/\n$/, "")}
            </pre>
          );
        }
        return <span key={i}>{inline(part)}</span>;
      })}
    </div>
  );
}

function inline(text: string): ReactNode[] {
  const out: ReactNode[] = [];
  const re = /(`[^`\n]+`|\*\*[^*\n]+\*\*)/g;
  let last = 0;
  let m: RegExpExecArray | null;
  let k = 0;
  while ((m = re.exec(text))) {
    if (m.index > last) out.push(text.slice(last, m.index));
    const tok = m[0];
    if (tok.startsWith("`")) out.push(<code key={k++}>{tok.slice(1, -1)}</code>);
    else out.push(<strong key={k++}>{tok.slice(2, -2)}</strong>);
    last = m.index + tok.length;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

function toolSummary(t: ToolUse): string {
  const inp = t.input;
  if (inp && typeof inp === "object" && !Array.isArray(inp)) {
    const o = inp as Record<string, unknown>;
    for (const key of ["command", "file_path", "path", "pattern", "url", "query", "description", "prompt"]) {
      const v = o[key];
      if (typeof v === "string" && v) return v.length > 140 ? v.slice(0, 140) + "…" : v;
    }
  }
  return "";
}

function ToolCall({ use, result }: { use: ToolUse; result?: ToolResult }) {
  const [open, setOpen] = useState(false);
  const summary = toolSummary(use);
  const pending = !result;
  return (
    <div className={`tr-tool ${result?.is_error ? "error" : ""} ${pending ? "pending" : ""}`}>
      <div className="tr-tool-head" onClick={() => setOpen(!open)}>
        <span className="caret">{open ? "▾" : "▸"}</span>
        <span className="tr-tool-name">{use.name}</span>
        <span className="tr-tool-summary mono">{summary}</span>
        <ToolTime use={use} result={result} />
        <span className="tr-tool-state">{pending ? "…" : result!.is_error ? "error" : "ok"}</span>
        <Stamp ts={use.ts} />
      </div>
      {open && (
        <div className="tr-tool-body">
          <div className="tr-label">input</div>
          <JsonView value={use.input} />
          {result && (
            <>
              <div className="tr-label">
                result <Stamp ts={result.ts} />
              </div>
              <pre className="tr-result">{result.content || "(empty)"}</pre>
            </>
          )}
        </div>
      )}
    </div>
  );
}

function Thinking({ text }: { text: string }) {
  return (
    <details className="tr-thinking">
      <summary>thinking</summary>
      <MarkdownLite text={text} />
    </details>
  );
}

function AgentTranscript({ entries }: { entries: LogEntry[] }) {
  const results = useMemo(() => {
    const m = new Map<string, ToolResult>();
    for (const e of entries) if (e.kind === "tool_result") m.set(e.tool_use_id, e);
    return m;
  }, [entries]);
  const used = useMemo(() => new Set(entries.filter((e) => e.kind === "tool_use").map((e) => (e as ToolUse).id)), [entries]);

  return (
    <div className="transcript">
      {entries.map((e) => {
        switch (e.kind) {
          case "user_message":
            return (
              <div key={e.seq} className="tr-msg user" data-msg={e.seq} data-pinnable>
                <PinMark seq={e.seq} />
                <div className="tr-role">user <Stamp ts={e.ts} /></div>
                <MarkdownLite text={e.text} />
              </div>
            );
          case "agent_text":
            return (
              <div key={e.seq} className="tr-msg assistant" data-msg={e.seq} data-pinnable>
                <PinMark seq={e.seq} />
                <div className="tr-role">agent <Stamp ts={e.ts} /></div>
                <MarkdownLite text={e.text} />
              </div>
            );
          case "agent_thinking":
            return (
              <div key={e.seq} data-msg={e.seq}>
                <Stamp ts={e.ts} />
                <Thinking text={e.text} />
              </div>
            );
          case "tool_use":
            return (
              <div key={e.seq} data-msg={e.seq}>
                <ToolCall use={e} result={results.get(e.id)} />
              </div>
            );
          case "tool_result":
            // Rendered with its tool_use; show orphans only.
            return used.has(e.tool_use_id) ? null : (
              <div key={e.seq} data-msg={e.seq} className={`tr-orphan ${e.is_error ? "error" : ""}`}>
                <Stamp ts={e.ts} />
                <pre>{e.content}</pre>
              </div>
            );
          case "agent_init":
            return (
              <div key={e.seq} className="tr-sys" data-msg={e.seq}>
                <Stamp ts={e.ts} /> session <span className="mono">{e.session_id}</span>
                {e.model ? ` · ${e.model}` : ""}
                {e.cwd ? ` · ${e.cwd}` : ""}
              </div>
            );
          case "agent_result":
            return (
              <div key={e.seq} data-msg={e.seq} className={`tr-result-card ${e.is_error ? "error" : ""}`}>
                <div className="tr-result-head">
                  <strong>{e.is_error ? "✕" : "✓"} {e.subtype}</strong>
                  <span>
                    <Stamp ts={e.ts} /> {e.num_turns} turns · {fmtCost(e.cost_usd)}
                  </span>
                </div>
                {e.structured_output !== null && e.structured_output !== undefined ? (
                  <JsonView value={e.structured_output} />
                ) : e.result ? (
                  <MarkdownLite text={e.result} />
                ) : null}
              </div>
            );
          case "screenshot":
            return <ScreenshotEntry key={e.seq} seq={e.seq} ts={e.ts} shot={e.shot} url={e.url} />;
          case "stderr":
          case "stdout":
          case "system":
            return (
              <div key={e.seq} data-msg={e.seq} className={`log-line ${e.kind}`}>
                <Stamp ts={e.ts} /> <LogText text={e.text} system={e.kind === "system"} />
              </div>
            );
        }
      })}
    </div>
  );
}

/** A log line's text: ANSI colours rendered; a multi-line logged command (`$ bash -c "…"`) shown as its first line with the full script expandable. */
export function LogText({ text, system }: { text: string; system?: boolean }) {
  if (system && text.startsWith("$ ")) {
    const { head, full } = compactScript(text);
    if (full) {
      return (
        <details className="log-script">
          <summary>{head}</summary>
          <pre>{full}</pre>
        </details>
      );
    }
  }
  return (
    <>
      {parseAnsi(text).map((sp, i) => (
        <span key={i} className={[sp.cls, sp.bold ? "ansi-bold" : ""].filter(Boolean).join(" ") || undefined}>
          {sp.text}
        </span>
      ))}
    </>
  );
}

function PlainLog({ entries }: { entries: LogEntry[] }) {
  const [shown, setShown] = useState(LOG_WINDOW);
  const hidden = Math.max(0, entries.length - shown);
  const visible = hidden > 0 ? entries.slice(hidden) : entries;
  return (
    <div className="plain-log">
      {hidden > 0 && (
        <button className="btn small log-more" onClick={() => setShown(shown + LOG_WINDOW)}>
          {hidden} earlier entries hidden: show {Math.min(hidden, LOG_WINDOW)} more
        </button>
      )}
      {visible.map((e) => (
        <Fragment key={e.seq}>
          {e.kind === "screenshot" ? (
            <ScreenshotEntry seq={e.seq} ts={e.ts} shot={e.shot} url={e.url} />
          ) : "text" in e ? (
            <div className={`log-line ${e.kind}`} data-msg={e.seq}>
              <Stamp ts={e.ts} /> <LogText text={e.text} system={e.kind === "system"} />
            </div>
          ) : (
            <div className="log-line system" data-msg={e.seq}>
              <Stamp ts={e.ts} /> {JSON.stringify(e)}
            </div>
          )}
        </Fragment>
      ))}
    </div>
  );
}

export function LogView({
  exec,
  entries,
  loaded,
  pins,
  focusSeq = null,
}: {
  exec: Execution;
  entries: LogEntry[];
  loaded: boolean;
  /** Pin actions on the agent's and the user's messages (a run's execution; absent: none). */
  pins?: ChatPins;
  /** `&msg=<seq>` of the link that opened this log: scroll to the entry and flash it. */
  focusSeq?: number | null;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [follow, setFollow] = useState(true);
  const [missing, setMissing] = useState<number | null>(null);
  const inherited = useContext(ChatPinsContext);
  const ctx = pins ?? inherited;
  // A link to an entry: stop following the tail, scroll to it and flash it.
  useEffect(() => {
    if (focusSeq === null || !loaded) return;
    if (!entries.some((e) => e.seq === focusSeq)) {
      setMissing(focusSeq);
      return;
    }
    setMissing(null);
    setFollow(false);
    return focusMessage(ref.current, focusSeq);
    // New entries must not pull the view back: only a new link or execution re-focuses.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focusSeq, loaded, exec.id]);

  useLayoutEffect(() => {
    if (follow && ref.current) ref.current.scrollTop = ref.current.scrollHeight;
  }, [entries.length, follow, exec.id]);

  // Stop following when the user scrolls up; resume when they reach the bottom.
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const on = () => {
      const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
      setFollow(atBottom);
    };
    el.addEventListener("scroll", on, { passive: true });
    return () => el.removeEventListener("scroll", on);
  }, [exec.id]);

  const isAgent = exec.kind === "agent";
  return (
    <div className="logview">
      <div className="logview-bar">
        <span>{isAgent ? "Transcript" : "Logs"}</span>
        <span className="muted">{entries.length} entries</span>
        <label className="follow">
          <input type="checkbox" checked={follow} onChange={(e) => setFollow(e.target.checked)} /> follow
        </label>
      </div>
      {missing !== null && (
        <div className="callout small" role="status">
          Entry #{missing} not found in this log.
        </div>
      )}
      <div className="logview-body" ref={ref}>
        {!loaded && entries.length === 0 ? (
          <div className="muted pad">loading…</div>
        ) : entries.length === 0 ? (
          <div className="muted pad">{exec.status === "pending" ? "Not started yet." : "No output."}</div>
        ) : (
          <ChatPinsContext.Provider value={ctx}>{isAgent ? <AgentTranscript entries={entries} /> : <PlainLog entries={entries} />}</ChatPinsContext.Provider>
        )}
      </div>
      {pins && <MessageActions ctx={pins} pinnable={(el) => el.hasAttribute("data-pinnable")} />}
    </div>
  );
}
