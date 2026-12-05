import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { Backlog, BacklogLogLine } from "../../api/types";
import { STATUS_LABEL, ledgerRows, statusTone } from "../../util/backlog";
import { fmtRelative } from "../../util/format";

/** What finished items reported (and the notes workers left), and the audit log of who changed what, newest first. */
export function BacklogLedger({ backlog }: { backlog: Backlog }) {
  const [log, setLog] = useState<BacklogLogLine[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  // The log is read when the tab opens and again whenever the backlog changes.
  useEffect(() => {
    api
      .backlogLog(backlog.project, backlog.id, 200)
      .then((l) => (setLog([...l].reverse()), setError(null)))
      .catch((e: Error) => setError(e.message));
  }, [backlog.project, backlog.id, backlog.rev]);
  const rows = ledgerRows(backlog);
  return (
    <div className="bl-ledger">
      <h2 className="bl-group-h">
        Ledger <span className="muted">{rows.length}</span>
      </h2>
      {rows.length === 0 && <div className="muted small">Nothing has finished yet. Each finished item leaves a line here, and later items see the newest ones.</div>}
      {rows.map((r) => (
        <div className="bl-ledger-row" key={r.key}>
          <span className={`pill ${r.kind === "note" || r.kind === "entry" ? "st-pending" : statusTone(r.kind)}`}>{r.kind === "note" ? "note" : r.kind === "entry" ? "entry" : STATUS_LABEL[r.kind]}</span>
          <span className="strong">#{r.item}</span> <span className="muted small">{r.title}</span>
          <span className="muted tiny"> {fmtRelative(r.at)}</span>
          {r.text && <div className="small bl-ledger-text">{r.text}</div>}
        </div>
      ))}
      <h2 className="bl-group-h">
        Audit log <span className="muted">{log?.length ?? 0}</span>
      </h2>
      {error && <div className="callout error small">{error}</div>}
      {log?.map((l, n) => (
        <div className="bl-log-row small" key={`${l.rev}-${n}`}>
          <span className="muted tiny">{fmtRelative(l.ts)}</span> <span className="strong">{l.op}</span>
          {l.item && <> #{l.item}</>} <span className="muted">by {l.actor}</span>
          {l.detail && <span className="muted"> · {l.detail}</span>}
        </div>
      ))}
    </div>
  );
}
