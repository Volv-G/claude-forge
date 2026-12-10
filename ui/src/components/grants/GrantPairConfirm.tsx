import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useAuth } from "../../state/auth";
import { useAction } from "../../state/useAction";
import { pairingCode, pairingSecret } from "../../util/grants";
import "./grants.css";

/**
 * `#/grants/pair?code=..&secret=..`: the page the grant helper opens in the browser. The signed-in admin checks that the
 * code matches the one in the helper's dialog and confirms; Forge then hands the helper its pairing key, sealed under the
 * secret in this link (the key never appears here). The secret is removed from the address bar and history as soon as the page loads.
 */
export function GrantPairConfirm({ code: linkCode, secret: linkSecret }: { code: string; secret: string }) {
  // The link's values are kept in state and the secret is removed from the address bar and history at once.
  const [link] = useState({ code: linkCode, secret: linkSecret });
  useEffect(() => {
    history.replaceState(null, "", "#/grants/pair");
  }, []);
  const { code, secret } = link;
  const { can } = useAuth();
  const [err, setErr] = useState<string | null>(null);
  const [done, setDone] = useState(false);
  const { working, run } = useAction(setErr);
  const c = pairingCode(code);
  const s = pairingSecret(secret);
  const confirm = () =>
    run(
      async () => {
        await api.confirmGrantPairing(c!.canonical, s!);
        setDone(true);
      },
      {},
    );
  return (
    <div className="page grant-pair-confirm">
      <h2>Pair the grant helper</h2>
      {!c || !s ? (
        <div className="callout error">This link is not a pairing link from the grant helper. Start the pairing in the helper again (tray icon, "Pair again…").</div>
      ) : !can("admin") ? (
        <div className="callout error">Only admins can pair the grant helper. Sign in as an admin and open the link again.</div>
      ) : done ? (
        <div className="callout">
          Done. The helper receives its key in a few seconds. <a href="#/grants">Back to Access grants</a>
        </div>
      ) : (
        <>
          <p>
            The grant helper on your computer asks to be paired with this Forge. Its dialog shows the code below. <strong>Confirm only if the codes are the same</strong>: pairing lets that helper decide who gets access to your files.
          </p>
          <pre className="grant-key" aria-label="Pairing code">
            {c.display}
          </pre>
          <div className="pv-row">
            <button className="btn primary" disabled={working} onClick={() => void confirm()}>
              The code matches: pair
            </button>
            <a className="btn" href="#/grants">
              Cancel
            </a>
          </div>
        </>
      )}
      {err && <div className="callout error small">{err}</div>}
    </div>
  );
}
