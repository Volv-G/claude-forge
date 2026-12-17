// (Plain helpers, no runtime imports: unit-tested with node's type stripping.)

/** How many of the latest entries a chat shows before "Load earlier". */
export const CHAT_WINDOW = 200;
/** How many more entries one "Load earlier" adds. */
export const CHAT_WINDOW_STEP = 200;

/**
 * Index of the first entry to render: the latest `limit` entries, extended back to `focusSeq`
 * (a `?msg=` link) when that message is older, so the link still lands on it.
 */
export function windowStart(entries: { seq: number }[], limit: number, focusSeq: number | null = null): number {
  let start = Math.max(0, entries.length - limit);
  if (focusSeq !== null && start > 0) {
    const i = entries.findIndex((e) => e.seq === focusSeq);
    if (i >= 0 && i < start) start = i;
  }
  return start;
}
