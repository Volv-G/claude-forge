import type { Grant, HelperStatus } from "../../api/types";
import { useAuth } from "../../state/auth";
import { isPending } from "../../util/grants";
import { GrantRequestCard } from "./GrantRequestCard";

/** The pending requests as cards, in the "waiting for you" area of the project panel and the overseer's panel. Nothing when none. */
export function PendingGrants({ grants, helper, onChanged }: { grants: Grant[]; helper: HelperStatus | null; onChanged: () => void }) {
  const { can } = useAuth();
  const pending = grants.filter(isPending);
  if (!pending.length) return null;
  return (
    <div className="pdetail-section grant-pending">
      <div className="pdetail-h">🛡 Access requests waiting for you</div>
      {pending.map((g) => (
        <GrantRequestCard key={g.id} grant={g} helper={helper} canDeny={can("admin")} onChanged={onChanged} />
      ))}
    </div>
  );
}
