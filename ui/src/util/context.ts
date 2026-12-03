/** Approximate context sizes of the agent behind a chat (tokens), for the Compact button. */

/** `1.2k`, `85k`, `1.1M` tokens. */
export function fmtTokens(n: number): string {
  if (n < 1000) return `${n}`;
  if (n < 100_000) return `${(n / 1000).toFixed(n < 10_000 ? 1 : 0).replace(/\.0$/, "")}k`;
  if (n < 1_000_000) return `${Math.round(n / 1000)}k`;
  return `${(n / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
}

/** Above this many tokens compacting is worth suggesting. */
export const COMPACT_HINT_TOKENS = 150_000;

/** Text for the chat header, or null when the size is unknown. */
export function contextLabel(tokens: number | undefined | null): { text: string; hint: boolean } | null {
  if (!tokens || tokens <= 0) return null;
  return { text: `≈${fmtTokens(tokens)} ctx`, hint: tokens >= COMPACT_HINT_TOKENS };
}
