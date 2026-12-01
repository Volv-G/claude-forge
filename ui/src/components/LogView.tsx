import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Execution, LogEntry } from "../api/types";
import { JsonView } from "./common";
import { fmtCost } from "../util/format";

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
        <span className="tr-tool-state">{pending ? "…" : result!.is_error ? "error" : "ok"}</span>
      </div>
      {open && (
        <div className="tr-tool-body">
          <div className="tr-label">input</div>
          <JsonView value={use.input} />
          {result && (
            <>
              <div className="tr-label">result</div>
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
              <div key={e.seq} className="tr-msg user">
                <div className="tr-role">user</div>
                <MarkdownLite text={e.text} />
              </div>
            );
          case "agent_text":
            return (
              <div key={e.seq} className="tr-msg assistant">
                <div className="tr-role">agent</div>
                <MarkdownLite text={e.text} />
              </div>
            );
          case "agent_thinking":
            return <Thinking key={e.seq} text={e.text} />;
          case "tool_use":
            return <ToolCall key={e.seq} use={e} result={results.get(e.id)} />;
          case "tool_result":
            // Rendered with its tool_use; show orphans only.
            return used.has(e.tool_use_id) ? null : (
              <div key={e.seq} className={`tr-orphan ${e.is_error ? "error" : ""}`}>
                <pre>{e.content}</pre>
              </div>
            );
          case "agent_init":
            return (
              <div key={e.seq} className="tr-sys">
                session <span className="mono">{e.session_id}</span>
                {e.model ? ` · ${e.model}` : ""}
                {e.cwd ? ` · ${e.cwd}` : ""}
              </div>
            );
          case "agent_result":
            return (
              <div key={e.seq} className={`tr-result-card ${e.is_error ? "error" : ""}`}>
                <div className="tr-result-head">
                  <strong>{e.is_error ? "✕" : "✓"} {e.subtype}</strong>
                  <span>
                    {e.num_turns} turns · {fmtCost(e.cost_usd)}
                  </span>
                </div>
                {e.structured_output !== null && e.structured_output !== undefined ? (
                  <JsonView value={e.structured_output} />
                ) : e.result ? (
                  <MarkdownLite text={e.result} />
                ) : null}
              </div>
            );
          case "stderr":
          case "stdout":
          case "system":
            return (
              <div key={e.seq} className={`log-line ${e.kind}`}>
                {e.text}
              </div>
            );
        }
      })}
    </div>
  );
}

function PlainLog({ entries }: { entries: LogEntry[] }) {
  return (
    <div className="plain-log">
      {entries.map((e) => (
        <Fragment key={e.seq}>
          {"text" in e ? (
            <div className={`log-line ${e.kind}`}>{e.text}</div>
          ) : (
            <div className="log-line system">{JSON.stringify(e)}</div>
          )}
        </Fragment>
      ))}
    </div>
  );
}

export function LogView({ exec, entries, loaded }: { exec: Execution; entries: LogEntry[]; loaded: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  const [follow, setFollow] = useState(true);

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
      <div className="logview-body" ref={ref}>
        {!loaded && entries.length === 0 ? (
          <div className="muted pad">loading…</div>
        ) : entries.length === 0 ? (
          <div className="muted pad">{exec.status === "pending" ? "Not started yet." : "No output."}</div>
        ) : isAgent ? (
          <AgentTranscript entries={entries} />
        ) : (
          <PlainLog entries={entries} />
        )}
      </div>
    </div>
  );
}
