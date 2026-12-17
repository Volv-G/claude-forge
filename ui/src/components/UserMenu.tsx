import { useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import { useAuth } from "../state/auth";
import { navigate } from "../util/nav";
import { Modal } from "./ui/Modal";
import { ApiTokensDialog } from "./ApiTokensDialog";
import { VscodeExtensionDialog } from "./VscodeExtensionDialog";
import { PauseAgentsDialog } from "./PauseAgentsDialog";
import { SpeechSettingsDialog } from "./SpeechSettingsDialog";

function ChangePassword({ onClose }: { onClose: () => void }) {
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [confirmPw, setConfirmPw] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [done, setDone] = useState(false);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (next !== confirmPw) return setErr("New passwords don't match.");
    if (next.length < 8) return setErr("Passwords must be at least 8 characters.");
    setBusy(true);
    setErr(null);
    try {
      await api.changePassword(current, next);
      setDone(true);
    } catch (e2) {
      setErr((e2 as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal title="Change password" onClose={onClose}>
      {done ? (
        <>
          <div className="callout ok">Password changed.</div>
          <button className="btn primary" onClick={onClose}>
            Close
          </button>
        </>
      ) : (
        <form className="form" onSubmit={(e) => void submit(e)}>
          <label className="field">
            <span className="field-label">current password</span>
            <input type="password" autoComplete="current-password" autoFocus value={current} onChange={(e) => setCurrent(e.target.value)} />
          </label>
          <label className="field">
            <span className="field-label">new password</span>
            <input type="password" autoComplete="new-password" value={next} onChange={(e) => setNext(e.target.value)} />
          </label>
          <label className="field">
            <span className="field-label">confirm new password</span>
            <input type="password" autoComplete="new-password" value={confirmPw} onChange={(e) => setConfirmPw(e.target.value)} />
          </label>
          {err && <div className="callout error">{err}</div>}
          <button className="btn primary" type="submit" disabled={busy || !current || !next}>
            {busy ? "Saving…" : "Change password"}
          </button>
        </form>
      )}
    </Modal>
  );
}

/** Current user, role, and the account menu (password, API tokens, VS Code extension, users, sign out). */
export function UserMenu({ extra, onUsageChanged }: { extra?: React.ReactNode; onUsageChanged?: () => void }) {
  const { me, logout, can, canManagePrime } = useAuth();
  const [open, setOpen] = useState(false);
  const [pwOpen, setPwOpen] = useState(false);
  const [tokensOpen, setTokensOpen] = useState(false);
  const [vscodeOpen, setVscodeOpen] = useState(false);
  const [pauseOpen, setPauseOpen] = useState(false);
  const [speechOpen, setSpeechOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", close);
    return () => document.removeEventListener("mousedown", close);
  }, [open]);

  const authOff = !!me && !me.auth_enabled;
  if (!me?.auth_enabled || !me.user) {
    if (!authOff) return null;
    // Phones: "auth off" collapses into a ⋯ button that opens the menu with the server badge.
    return (
      <div className="user-menu" ref={ref}>
        <span className="user-chip muted desk-only" title="No users are configured on the server; local access is unauthenticated.">
          auth off
        </span>
        <button className="user-chip mob-only" aria-label="Menu" onClick={() => setOpen((o) => !o)}>
          ⋯
        </button>
        {open && (
          <div className="menu mob-only">
            <div className="menu-info">auth off</div>
            {extra && <div className="menu-info">{extra}</div>}
          </div>
        )}
      </div>
    );
  }
  const { username, role } = me.user;
  return (
    <div className="user-menu" ref={ref}>
      <button className="user-chip" onClick={() => setOpen((o) => !o)}>
        <span className="user-name">{username}</span> <span className={`role-badge role-${role}`}>{role}</span> ▾
      </button>
      {open && (
        <div className="menu">
          {extra && <div className="menu-info mob-only">{extra}</div>}
          <button
            className="menu-item"
            onClick={() => {
              setOpen(false);
              navigate("#/knowledge");
            }}
          >
            Global knowledge
          </button>
          {can("operator") && (
            <button
              className="menu-item"
              onClick={() => {
                setOpen(false);
                navigate("#/grants");
              }}
            >
              Access grants
            </button>
          )}
          {can("admin") && (
            <button
              className="menu-item"
              onClick={() => {
                setOpen(false);
                navigate("#/users");
              }}
            >
              Users
            </button>
          )}
          <button
            className="menu-item"
            onClick={() => {
              setOpen(false);
              setPwOpen(true);
            }}
          >
            Change password
          </button>
          <button
            className="menu-item"
            onClick={() => {
              setOpen(false);
              setTokensOpen(true);
            }}
          >
            API tokens
          </button>
          <button
            className="menu-item"
            onClick={() => {
              setOpen(false);
              setVscodeOpen(true);
            }}
          >
            VS Code extension
          </button>
          {can("admin") && (
            <button
              className="menu-item"
              title="Local speech-to-text for page dictation: engine, model, threads"
              onClick={() => {
                setOpen(false);
                setSpeechOpen(true);
              }}
            >
              Dictation settings…
            </button>
          )}
          {canManagePrime && (
            <button
              className="menu-item"
              title="A Forge-wide pause: no new agent sessions until then (task nodes keep running)"
              onClick={() => {
                setOpen(false);
                setPauseOpen(true);
              }}
            >
              Pause agents until…
            </button>
          )}
          <button
            className="menu-item"
            onClick={() => {
              setOpen(false);
              void logout();
            }}
          >
            Sign out
          </button>
        </div>
      )}
      {pwOpen && <ChangePassword onClose={() => setPwOpen(false)} />}
      {speechOpen && <SpeechSettingsDialog onClose={() => setSpeechOpen(false)} />}
      {pauseOpen && <PauseAgentsDialog onClose={() => setPauseOpen(false)} onDone={() => onUsageChanged?.()} />}
      {tokensOpen && (
        <ApiTokensDialog
          onClose={() => setTokensOpen(false)}
          onOpenVscode={() => {
            setTokensOpen(false);
            setVscodeOpen(true);
          }}
        />
      )}
      {vscodeOpen && (
        <VscodeExtensionDialog
          onClose={() => setVscodeOpen(false)}
          onOpenTokens={() => {
            setVscodeOpen(false);
            setTokensOpen(true);
          }}
        />
      )}
    </div>
  );
}
