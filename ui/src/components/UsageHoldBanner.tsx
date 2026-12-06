import { useState } from "react";
import { api } from "../api/client";
import type { HoldView } from "../api/types";
import { useAuth } from "../state/auth";
import { bannerFor, canResume } from "../util/usageHold";

/** Under the top bar while a Claude usage hold exists (docs/design/usage-limits.md section 9). */
export function UsageHoldBanner({ view, reload }: { view: HoldView | null; reload: () => void }) {
  const { canManagePrime } = useAuth();
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const b = bannerFor(view);
  if (!b) return null;
  const resume = async () => {
    setBusy(true);
    setErr(null);
    try {
      await api.resumeUsage();
      reload();
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className={`usage-banner usage-${b.kind}`} role="status" title={b.title}>
      <span>{b.text}</span>
      {canResume(b, canManagePrime) && (
        <button className="btn small" disabled={busy} onClick={() => void resume()} title="Clear the hold now (e.g. after an upgrade); the next agent session checks whether the limit has reset">
          Resume now
        </button>
      )}
      {err && <span className="usage-banner-err">{err}</span>}
    </div>
  );
}
