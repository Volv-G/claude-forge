import { useEffect, useState } from "react";
import { api } from "../api/client";
import type { SessionInfo, SessionList } from "../api/types";
import { fmtRelative } from "../util/format";
import { Modal } from "./ui/Modal";

function fmtSize(b: number): string {
  return b >= 1048576 ? `${(b / 1048576).toFixed(1)} MB` : `${Math.max(1, Math.round(b / 1024))} KB`;
}

/** Search the sessions the server can read and pick one. */
export function SessionPicker({ onPick, onClose }: { onPick: (s: SessionInfo) => void; onClose: () => void }) {
  const [q, setQ] = useState("");
  const [res, setRes] = useState<SessionList | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  useEffect(() => {
    let live = true;
    const t = setTimeout(() => {
      setLoading(true);
      api
        .listSessions(q.trim(), 30)
        .then((r) => live && (setRes(r), setErr(null)))
        .catch((e: Error) => live && setErr(e.message))
        .finally(() => live && setLoading(false));
    }, 250);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [q]);

  return (
    <Modal title="Find a Claude Code session" onClose={onClose}>
      <div className="form">
        <input autoFocus type="text" value={q} onChange={(e) => setQ(e.target.value)} placeholder="search workspace, title or first message" />
        {err && <div className="callout error">{err}</div>}
        {loading && !res && <div className="muted">Searching…</div>}
        {res && res.sessions.length === 0 && <div className="callout">{res.note ?? "No sessions found."}</div>}
        <div className="session-results" style={{ maxHeight: "50vh", overflow: "auto" }}>
          {res?.sessions.map((s) => (
            <button key={s.path} className="row-menu-item" style={{ display: "block", textAlign: "left", width: "100%" }} onClick={() => onPick(s)}>
              <div>
                <strong>{s.title || s.first_user_message || s.session_id}</strong>
              </div>
              {s.title && s.first_user_message && <div className="muted small">{s.first_user_message}</div>}
              <div className="muted tiny mono">{s.workspace}</div>
              <div className="muted tiny">
                {s.last_modified ? fmtRelative(s.last_modified) : "?"} · {fmtSize(s.size_bytes)} · {s.message_count} messages · {s.session_id}
              </div>
            </button>
          ))}
        </div>
        {res && res.total > res.sessions.length && <div className="muted tiny">Showing {res.sessions.length} of {res.total}; refine the search.</div>}
      </div>
    </Modal>
  );
}
