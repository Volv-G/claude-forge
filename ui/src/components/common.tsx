import { useState, type ReactNode } from "react";
import type { Diagnostic, ExecStatus, JsonValue, RunStatus } from "../api/types";
import { STATUS_ICON, copyText } from "../util/format";

export function StatusPill({ status, paused, waiting }: { status: ExecStatus | RunStatus; paused?: boolean; waiting?: boolean }) {
  if (waiting && status === "running") {
    return (
      <span className="pill st-paused">
        <span className="pill-icon">?</span>
        waiting for you
      </span>
    );
  }
  const label = paused && status === "running" ? "paused" : status;
  return (
    <span className={`pill st-${paused && status === "running" ? "paused" : status}`}>
      <span className="pill-icon">{paused && status === "running" ? "❚❚" : STATUS_ICON[status]}</span>
      {label}
    </span>
  );
}

export function JsonView({ value, collapsedLines = 24 }: { value: JsonValue | undefined; collapsedLines?: number }) {
  const text = value === undefined || value === null ? "null" : JSON.stringify(value, null, 2);
  const lines = text.split("\n");
  const [open, setOpen] = useState(lines.length <= collapsedLines);
  const shown = open ? text : lines.slice(0, collapsedLines).join("\n");
  return (
    <div className="json">
      <pre>{shown}</pre>
      {lines.length > collapsedLines && (
        <button className="link" onClick={() => setOpen(!open)}>
          {open ? "collapse" : `show all ${lines.length} lines`}
        </button>
      )}
    </div>
  );
}

export function Section({
  title,
  children,
  defaultOpen = true,
  right,
}: {
  title: ReactNode;
  children: ReactNode;
  defaultOpen?: boolean;
  right?: ReactNode;
}) {
  const [open, setOpen] = useState(defaultOpen);
  return (
    <section className={`section ${open ? "open" : ""}`}>
      <header onClick={() => setOpen(!open)}>
        <span className="caret">{open ? "▾" : "▸"}</span>
        <span className="section-title">{title}</span>
        {right && (
          <span className="section-right" onClick={(e) => e.stopPropagation()}>
            {right}
          </span>
        )}
      </header>
      {open && <div className="section-body">{children}</div>}
    </section>
  );
}

export function Copyable({ text, display }: { text: string; display?: string }) {
  const [done, setDone] = useState(false);
  return (
    <span
      className="copyable mono"
      title="Click to copy"
      onClick={() => {
        copyText(text);
        setDone(true);
        setTimeout(() => setDone(false), 1200);
      }}
    >
      {display ?? text}
      <span className="copy-hint">{done ? "copied" : "⧉"}</span>
    </span>
  );
}

export function Diagnostics({ items }: { items: Diagnostic[] }) {
  if (!items.length) return null;
  return (
    <ul className="diagnostics">
      {items.map((d, i) => (
        <li key={i}>
          <span className="mono diag-path">{d.path}</span> {d.message}
        </li>
      ))}
    </ul>
  );
}

export function KV({ rows }: { rows: [string, ReactNode][] }) {
  const visible = rows.filter(([, v]) => v !== undefined && v !== null && v !== "");
  if (!visible.length) return null;
  return (
    <dl className="kv">
      {visible.map(([k, v]) => (
        <div key={k} className="kv-row">
          <dt>{k}</dt>
          <dd>{v}</dd>
        </div>
      ))}
    </dl>
  );
}
