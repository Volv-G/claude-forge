import { activeProjectsLabel } from "../util/activity";

/** Small count next to "Projects": how many projects are working right now; nothing when none is. */
export function ActiveProjectsBadge({ count }: { count: number }) {
  if (count <= 0) return null;
  const label = activeProjectsLabel(count);
  return (
    <span className="tag st-running nav-badge" title={label}>
      <span aria-hidden="true">{count}</span>
      <span className="sr-only">{label}</span>
    </span>
  );
}
