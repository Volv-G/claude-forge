/** Pure helpers of the quote cards shown for chat messages about code (from VS Code). */
import type { CodeContext } from "../api/types";

export interface QuoteCard {
  /** `src/a.rs:12-20`, or the path alone for the whole file. */
  ref: string;
  /** The code to show; null when the client didn't include it. */
  code: string | null;
  truncated: boolean;
}

const SOURCE_LABEL: Record<CodeContext["source"], string> = { vscode: "VS Code" };

export function sourceLabel(c: CodeContext): string {
  return SOURCE_LABEL[c.source] ?? c.source;
}

/** One card per range (the whole file: one card without code). */
export function quoteCards(c: CodeContext): QuoteCard[] {
  const ranges = c.ranges ?? [];
  if (ranges.length === 0) return [{ ref: c.path, code: null, truncated: false }];
  return ranges.map((r) => ({
    ref: `${c.path}:${r.start_line === r.end_line ? r.start_line : `${r.start_line}-${r.end_line}`}`,
    code: r.code == null ? null : r.code.replace(/\r\n/g, "\n").replace(/\n+$/, ""),
    truncated: !!r.truncated,
  }));
}

/** "branch main @ 1a2b3c4 · worktree coder/x · uncommitted changes" (empty when nothing is known). */
export function contextLine(c: CodeContext): string {
  const parts: string[] = [];
  const sha = c.commit ? c.commit.slice(0, 7) : null;
  if (c.branch) parts.push(sha ? `branch ${c.branch} @ ${sha}` : `branch ${c.branch}`);
  else if (sha) parts.push(`commit ${sha}`);
  if (c.worktree) parts.push(`worktree ${c.worktree}`);
  if (c.dirty) parts.push("uncommitted changes");
  return parts.join(" · ");
}
