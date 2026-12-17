import { useState } from "react";
import { api } from "../../api/client";
import type { HelperStatus } from "../../api/types";
import { useAction } from "../../state/useAction";
import { copyText, fmtRelative } from "../../util/format";
import { helperView } from "../../util/grants";
import { HelperInstall } from "./HelperInstall";
import { Modal } from "../ui/Modal";

/**
 * The helper pairing (design 9.3): the helper pairs itself with a code that is confirmed on the pairing page (`GrantPairConfirm`);
 * "Use a pairing key instead" creates the key, shown once, to paste into the helper's setup (the fallback); "Unpair" removes it (active grants are revoked first). Admin only: the server also requires a browser
 * session for the key.
 */
export function HelperPairing({ helper, canManage, activeCount, onChanged }: { helper: HelperStatus | null; canManage: boolean; activeCount: number; onChanged: () => void }) {
  const [err, setErr] = useState<string | null>(null);
  const [key, setKey] = useState<string | null>(null);
  const { working, run } = useAction(setErr);
  const view = helperView(helper);
  const paired = !!helper?.paired;
  const pair = () =>
    run(async () => setKey((await api.pairGrantHelper()).key), {
      confirmText: "Create a new pairing key?\n\nThis replaces the current key and disconnects a running helper until it is given the new key; its access stays as it is. The normal way is the helper's tray item \"Pair again…\", which pairs with a code and doesn't need this.",
      after: onChanged,
    });
  const unpair = () =>
    run(() => api.unpairGrantHelper(), {
      confirmText: `Unpair the grant helper?\n\nAgents lose the access tools${activeCount ? `, and the ${activeCount} active grant${activeCount === 1 ? " is" : "s are"} revoked first` : ""}. Pending requests are withdrawn.`,
      after: onChanged,
    });
  return (
    <div className="grant-pairing">
      <div className="grant-pair-line">
        <span className={`grant-dot grant-${view.kind}`} aria-hidden="true" />
        <span>{view.text}</span>
        {helper?.last_poll_at && (
          <span className="muted small" title={helper.last_poll_at}>
            last poll {fmtRelative(helper.last_poll_at)}
          </span>
        )}
        <div className="spacer" />
        {canManage && (
          <>
            {(paired || helper?.retiring) && (
              <button className="btn small danger" disabled={working} onClick={() => void unpair()}>
                Unpair
              </button>
            )}
          </>
        )}
      </div>
      {canManage && !paired && !key && (
        <details className="grant-install-details" open>
          <summary>Connect the grant helper</summary>
          <HelperInstall />
        </details>
      )}
      {canManage && (
        <details className="grant-install-details">
          <summary>Advanced: pair with a key</summary>
          <p className="muted small">The helper pairs itself with a code. Use a key only if the code flow doesn't work. A new key disconnects a running helper.</p>
          <button className="btn small" disabled={working} onClick={() => void pair()}>
            Create pairing key…
          </button>
        </details>
      )}
      {!canManage && <div className="muted small">Only admins can pair or unpair the helper.</div>}
      {err && <div className="callout error small">{err}</div>}
      {key && (
        <Modal title="Install and pair the grant helper" onClose={() => setKey(null)}>
          <HelperInstall pairingKey={key} />
          <div className="pv-row">
            <button className="btn small" onClick={() => copyText(key)}>
              Copy key
            </button>
            <button className="btn small primary" onClick={() => setKey(null)}>
              I pasted it
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}
