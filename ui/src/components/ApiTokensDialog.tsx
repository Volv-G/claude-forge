import { useEffect, useReducer, useState } from "react";
import { api } from "../api/client";
import { copyToClipboard } from "../util/codeCopy";
import { fmtRelative, fmtTime } from "../util/format";
import {
  DEFAULT_EXPIRY_DAYS,
  EXPIRY_CHOICES,
  expiryLabel,
  initialTokensState,
  isExpired,
  tokensReducer,
  validTokenName,
} from "../util/apiTokens";
import { Modal } from "./ui/Modal";

/**
 * Personal API tokens of the signed-in user (for the VS Code extension and scripts): list,
 * create (the token is shown once), revoke.
 */
export function ApiTokensDialog({ onClose, onOpenVscode }: { onClose: () => void; onOpenVscode?: () => void }) {
  const [s, dispatch] = useReducer(tokensReducer, initialTokensState);
  const [name, setName] = useState("");
  const [days, setDays] = useState<number | null>(DEFAULT_EXPIRY_DAYS);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    api
      .listTokens()
      .then((r) => dispatch({ type: "loaded", tokens: r.tokens }))
      .catch((e: Error) => dispatch({ type: "error", message: e.message }));
  }, []);

  const create = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!validTokenName(name)) return;
    setBusy(true);
    try {
      const created = await api.createToken(name.trim(), days);
      dispatch({ type: "created", created });
      setName("");
      setCopied(false);
    } catch (e2) {
      dispatch({ type: "error", message: (e2 as Error).message });
    } finally {
      setBusy(false);
    }
  };

  const revoke = async (id: string, label: string) => {
    if (!confirm(`Revoke the token "${label}"? Clients using it lose access at once.`)) return;
    try {
      await api.revokeToken(id);
      dispatch({ type: "revoked", id });
    } catch (e) {
      dispatch({ type: "error", message: (e as Error).message });
    }
  };

  return (
    <Modal title="API tokens" onClose={onClose} className="api-tokens">
      <p className="muted small">
        A token lets a client such as the VS Code extension act as you, with your role. Send it as{" "}
        <code>Authorization: Bearer …</code>.
        {onOpenVscode && (
          <>
            {" "}
            <button className="link small" onClick={onOpenVscode}>
              Get the VS Code extension
            </button>
          </>
        )}
      </p>
      {s.error && <div className="callout error">{s.error}</div>}
      {s.created && (
        <div className="callout ok token-created">
          <div>
            New token <span className="strong">{s.created.info.name}</span>. Copy it now: it won't be shown again.
          </div>
          <div className="token-value">
            <code>{s.created.token}</code>
            <button
              className="btn small"
              onClick={() => void copyToClipboard(s.created!.token).then((ok) => setCopied(ok))}
            >
              {copied ? "Copied" : "Copy"}
            </button>
            <button className="btn small ghost" onClick={() => dispatch({ type: "dismissCreated" })}>
              Done
            </button>
          </div>
        </div>
      )}
      {s.tokens === null && !s.error && <div className="muted pad">Loading…</div>}
      {s.tokens && s.tokens.length === 0 && <div className="muted pad">No tokens yet.</div>}
      {s.tokens && s.tokens.length > 0 && (
        <table className="table tokens-table">
          <thead>
            <tr>
              <th>Name</th>
              <th>Token</th>
              <th>Created</th>
              <th>Expires</th>
              <th>Last used</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {s.tokens.map((t) => (
              <tr key={t.id} className={isExpired(t) ? "row-disabled" : ""}>
                <td className="strong">{t.name}</td>
                <td>
                  <code>{t.prefix}…</code>
                </td>
                <td title={fmtTime(t.created_at)}>{fmtRelative(t.created_at)}</td>
                <td title={t.expires_at ? fmtTime(t.expires_at) : undefined}>{expiryLabel(t.expires_at)}</td>
                <td title={t.last_used_at ? fmtTime(t.last_used_at) : undefined}>
                  {t.last_used_at ? fmtRelative(t.last_used_at) : <span className="muted">never</span>}
                </td>
                <td className="row-actions">
                  <button className="btn small danger" onClick={() => void revoke(t.id, t.name)}>
                    Revoke
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      <form className="form token-form" onSubmit={(e) => void create(e)}>
        <label className="field">
          <span className="field-label">name</span>
          <input placeholder="VS Code on my laptop" maxLength={64} value={name} onChange={(e) => setName(e.target.value)} />
        </label>
        <label className="field">
          <span className="field-label">expires after</span>
          <select value={days === null ? "never" : String(days)} onChange={(e) => setDays(e.target.value === "never" ? null : Number(e.target.value))}>
            {EXPIRY_CHOICES.map((c) => (
              <option key={c.label} value={c.days === null ? "never" : String(c.days)}>
                {c.label}
              </option>
            ))}
          </select>
        </label>
        <button className="btn primary" type="submit" disabled={busy || !validTokenName(name)}>
          {busy ? "Creating…" : "Create token"}
        </button>
      </form>
    </Modal>
  );
}
