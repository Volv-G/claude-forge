import { useEffect, useState } from "react";
import { onToast } from "../../util/toast";

/** Shows the latest toast for a few seconds (screen-reader friendly: a polite live region). */
export function ToastHost() {
  const [msg, setMsg] = useState<string | null>(null);
  useEffect(() => onToast(setMsg), []);
  useEffect(() => {
    if (!msg) return;
    const t = setTimeout(() => setMsg(null), 3500);
    return () => clearTimeout(t);
  }, [msg]);
  return (
    <div className="toast-host" role="status" aria-live="polite">
      {msg && <div className="toast">{msg}</div>}
    </div>
  );
}
