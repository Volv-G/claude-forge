import "./grants.css";
import type { Grant } from "../../api/types";
import { indicatorFor } from "../../util/grants";

/** The header indicator: "🛡 2 grants active" (or "1 cleanup incomplete"), linking to the Active grants page. */
export function GrantsIndicator({ grants }: { grants: Grant[] | null | undefined }) {
  const ind = indicatorFor(grants);
  if (!ind) return null;
  return (
    <a className={`grants-indicator grants-${ind.tone}`} href="#/grants" title={ind.title}>
      {ind.text}
    </a>
  );
}
