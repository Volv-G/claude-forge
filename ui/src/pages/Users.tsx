import { useCallback, useEffect, useState } from "react";
import { api } from "../api/client";
import type { Role, UserInfo } from "../api/types";
import { Modal } from "../components/ui/Modal";
import { useAuth } from "../state/auth";
import { fmtRelative, fmtTime } from "../util/format";
import { navigate } from "../util/nav";

const ROLES: Role[] = ["viewer", "operator", "admin"];
const ROLE_HELP: Record<Role, string> = {
  viewer: "watch runs and logs",
  operator: "start runs from the library and control runs (pause, cancel, message agents)",
  admin: "everything, incl. users, pasted pipelines and any workspace",
};

function ResetPassword({ user, onClose, onDone }: { user: string; onClose: () => void; onDone: (msg: string) => void }) {
  const [pw, setPw] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setErr(null);
    try {
      await api.updateUser(user, { password: pw });
      onDone(`Password reset for ${user}; their sessions were signed out.`);
      onClose();
    } catch (e2) {
      setErr((e2 as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Modal title={`Reset password · ${user}`} onClose={onClose}>
      <form className="form" onSubmit={(e) => void submit(e)}>
        <label className="field">
          <span className="field-label">new password</span>
          <input type="password" autoComplete="new-password" autoFocus value={pw} onChange={(e) => setPw(e.target.value)} />
          <span className="field-desc">At least 8 characters.</span>
        </label>
        {err && <div className="callout error">{err}</div>}
        <button className="btn primary" type="submit" disabled={busy || pw.length < 8}>
          {busy ? "Saving…" : "Reset password"}
        </button>
      </form>
    </Modal>
  );
}

export function Users() {
  const { me, can } = useAuth();
  const [users, setUsers] = useState<UserInfo[] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [resetFor, setResetFor] = useState<string | null>(null);

  const [newName, setNewName] = useState("");
  const [newPw, setNewPw] = useState("");
  const [newRole, setNewRole] = useState<Role>("operator");
  const [adding, setAdding] = useState(false);

  const load = useCallback(async () => {
    try {
      setUsers(await api.users());
    } catch (e) {
      setErr((e as Error).message);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  if (!can("admin")) {
    return (
      <div className="page">
        <div className="callout error">Only admins can manage users.</div>
      </div>
    );
  }

  const act = async (fn: () => Promise<unknown>, msg?: string) => {
    setErr(null);
    setNotice(null);
    try {
      await fn();
      if (msg) setNotice(msg);
    } catch (e) {
      setErr((e as Error).message);
    }
    await load();
  };

  const add = async (e: React.FormEvent) => {
    e.preventDefault();
    setAdding(true);
    await act(async () => {
      await api.addUser(newName.trim(), newPw, newRole);
      setNewName("");
      setNewPw("");
    }, `Added ${newName.trim()} (${newRole}).`);
    setAdding(false);
  };

  const self = me?.user?.username;

  return (
    <div className="page">
      <div className="page-head">
        <button className="btn ghost" onClick={() => navigate("#/runs")}>
          ← Runs
        </button>
        <h1>Users</h1>
      </div>
      {err && <div className="callout error">{err}</div>}
      {notice && <div className="callout ok">{notice}</div>}

      {users === null && !err && <div className="muted pad">Loading…</div>}
      {users && (
        <table className="table users-table">
          <thead>
            <tr>
              <th>User</th>
              <th>Role</th>
              <th>Status</th>
              <th>Created</th>
              <th>Last login</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {users.map((u) => {
              const isSelf = u.username.toLowerCase() === self?.toLowerCase();
              return (
                <tr key={u.username} className={u.disabled ? "row-disabled" : ""}>
                  <td className="strong">
                    {u.username}
                    {isSelf && <span className="muted small"> (you)</span>}
                  </td>
                  <td>
                    <select
                      value={u.role}
                      onChange={(e) =>
                        void act(() => api.updateUser(u.username, { role: e.target.value as Role }), `${u.username} is now ${e.target.value}.`)
                      }
                    >
                      {ROLES.map((r) => (
                        <option key={r} value={r}>
                          {r}
                        </option>
                      ))}
                    </select>
                  </td>
                  <td>{u.disabled ? <span className="warn">disabled</span> : <span className="ok">active</span>}</td>
                  <td title={fmtTime(u.created_at)}>{fmtRelative(u.created_at)}</td>
                  <td title={fmtTime(u.last_login)}>{u.last_login ? fmtRelative(u.last_login) : <span className="muted">never</span>}</td>
                  <td className="row-actions">
                    <button className="btn small" onClick={() => setResetFor(u.username)}>
                      Reset password
                    </button>
                    {!isSelf && (
                      <button
                        className="btn small"
                        onClick={() =>
                          void act(
                            () => api.updateUser(u.username, { disabled: !u.disabled }),
                            `${u.username} ${u.disabled ? "enabled" : "disabled"}.`,
                          )
                        }
                      >
                        {u.disabled ? "Enable" : "Disable"}
                      </button>
                    )}
                    {!isSelf && (
                      <button
                        className="btn small danger"
                        onClick={() => {
                          if (confirm(`Delete user ${u.username}? This cannot be undone.`))
                            void act(() => api.deleteUser(u.username), `Deleted ${u.username}.`);
                        }}
                      >
                        Delete
                      </button>
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}

      <h2>Add user</h2>
      <form className="add-user" onSubmit={(e) => void add(e)}>
        <label className="field">
          <span className="field-label">username</span>
          <input type="text" autoComplete="off" value={newName} onChange={(e) => setNewName(e.target.value)} />
        </label>
        <label className="field">
          <span className="field-label">password</span>
          <input type="password" autoComplete="new-password" value={newPw} onChange={(e) => setNewPw(e.target.value)} />
        </label>
        <label className="field">
          <span className="field-label">role</span>
          <select value={newRole} onChange={(e) => setNewRole(e.target.value as Role)}>
            {ROLES.map((r) => (
              <option key={r} value={r}>
                {r}
              </option>
            ))}
          </select>
        </label>
        <button className="btn primary" type="submit" disabled={adding || !newName.trim() || newPw.length < 8}>
          Add
        </button>
      </form>
      <ul className="role-help muted small">
        {ROLES.map((r) => (
          <li key={r}>
            <span className={`role-badge role-${r}`}>{r}</span> {ROLE_HELP[r]}
          </li>
        ))}
      </ul>

      {resetFor && <ResetPassword user={resetFor} onClose={() => setResetFor(null)} onDone={setNotice} />}
    </div>
  );
}
