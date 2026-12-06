/** Pure helpers of the API tokens dialog (user menu → API tokens). */
import type { ApiTokenInfo, CreatedApiToken } from "../api/types";

/** Expiry choices of a new token, in days (null = never). The default is 90. */
export const EXPIRY_CHOICES: { days: number | null; label: string }[] = [
  { days: 30, label: "30 days" },
  { days: 90, label: "90 days" },
  { days: 365, label: "1 year" },
  { days: null, label: "never" },
];
export const DEFAULT_EXPIRY_DAYS = 90;

/** The dialog's state: the list (null while loading), the token just created (shown once), an error. */
export interface TokensState {
  tokens: ApiTokenInfo[] | null;
  created: CreatedApiToken | null;
  error: string | null;
}

export type TokensAction =
  | { type: "loaded"; tokens: ApiTokenInfo[] }
  | { type: "created"; created: CreatedApiToken }
  | { type: "revoked"; id: string }
  | { type: "dismissCreated" }
  | { type: "error"; message: string };

export const initialTokensState: TokensState = { tokens: null, created: null, error: null };

export function tokensReducer(s: TokensState, a: TokensAction): TokensState {
  switch (a.type) {
    case "loaded":
      return { ...s, tokens: a.tokens, error: null };
    case "created":
      return { tokens: [...(s.tokens ?? []), a.created.info], created: a.created, error: null };
    case "revoked":
      return {
        tokens: (s.tokens ?? []).filter((t) => t.id !== a.id),
        // Revoking the token on display hides it.
        created: s.created?.info.id === a.id ? null : s.created,
        error: null,
      };
    case "dismissCreated":
      return { ...s, created: null };
    case "error":
      return { ...s, error: a.message };
  }
}

/** "never", "expired", "in 5 days", "today" for a token's expiry. */
export function expiryLabel(expiresAt: string | null, now: number = Date.now()): string {
  if (!expiresAt) return "never";
  const ms = Date.parse(expiresAt) - now;
  if (ms <= 0) return "expired";
  const days = Math.floor(ms / 86_400_000);
  if (days === 0) return "today";
  return days === 1 ? "in 1 day" : `in ${days} days`;
}

export function isExpired(t: ApiTokenInfo, now: number = Date.now()): boolean {
  return !!t.expires_at && Date.parse(t.expires_at) <= now;
}

/** A name is 1-64 characters after trimming (the server's rule). */
export function validTokenName(name: string): boolean {
  const n = name.trim();
  return n.length > 0 && [...n].length <= 64;
}
