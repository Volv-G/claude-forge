// Building the `context` of a question from editor selections (pure: no `vscode` import).

import type { CodeContext, CodeRange } from "./types";

/** 1-based inclusive line range. */
export interface LineRange {
  start: number;
  end: number;
}

/** A selection as VS Code reports it (0-based lines and characters). */
export interface SelectionLike {
  start: { line: number; character: number };
  end: { line: number; character: number };
  isEmpty: boolean;
}

/** The lines a selection covers; one that ends at the start of a line leaves that line out. */
export function selectionToRange(sel: SelectionLike): LineRange {
  let end = sel.end.line;
  if (!sel.isEmpty && sel.end.character === 0 && end > sel.start.line) end -= 1;
  return { start: sel.start.line + 1, end: end + 1 };
}

/** Sorted, with overlapping or touching ranges merged. */
export function mergeRanges(ranges: LineRange[]): LineRange[] {
  const sorted = ranges.map((r) => ({ start: Math.min(r.start, r.end), end: Math.max(r.start, r.end) })).sort((a, b) => a.start - b.start);
  const out: LineRange[] = [];
  for (const r of sorted) {
    const last = out[out.length - 1];
    if (last && r.start <= last.end + 1) last.end = Math.max(last.end, r.end);
    else out.push({ ...r });
  }
  return out;
}

/** The ranges of a question from the editor's selections: every non-empty selection, or the
 *  cursor line when nothing is selected. */
export function rangesFromSelections(sels: readonly SelectionLike[]): LineRange[] {
  const nonEmpty = sels.filter((s) => !s.isEmpty);
  const picked = nonEmpty.length > 0 ? nonEmpty : sels.slice(0, 1);
  return mergeRanges(picked.map(selectionToRange));
}

/** A relative path with `/` separators and no leading `./` or `/`. */
export function normalizeRelPath(p: string): string {
  return p.replace(/\\/g, "/").replace(/^(\.\/)+/, "").replace(/^\/+/, "");
}

/** The path relative to the Forge root: the opened folder's `subdir` below it, then the file. */
export function forgePath(subdir: string, rel: string): string {
  const s = normalizeRelPath(subdir).replace(/\/+$/, "");
  const r = normalizeRelPath(rel);
  return s ? `${s}/${r}` : r;
}

const encoder = new TextEncoder();

export function utf8Bytes(s: string): number {
  return encoder.encode(s).length;
}

/** The longest prefix of whole lines within `budget` bytes. When not even the first line fits,
 *  a budget of at least 200 bytes still takes part of it (cut at a character boundary). */
export function truncateToBytes(text: string, budget: number): { text: string; truncated: boolean } {
  if (utf8Bytes(text) <= budget) return { text, truncated: false };
  if (budget <= 0) return { text: "", truncated: true };
  const lines = text.split("\n");
  let out = "";
  let used = 0;
  for (const line of lines) {
    const piece = out ? `\n${line}` : line;
    const n = utf8Bytes(piece);
    if (used + n > budget) break;
    out += piece;
    used += n;
  }
  if (out === "" && budget >= 200) {
    // Not even one line fits (a minified file?): as many characters as fit.
    for (const ch of lines[0]) {
      const n = utf8Bytes(ch);
      if (used + n > budget) break;
      out += ch;
      used += n;
    }
  }
  return { text: out, truncated: true };
}

export interface ContextInput {
  /** The file relative to the opened folder (any separators). */
  relPath: string;
  /** The opened folder below the Forge root (from the resolve result). */
  subdir: string;
  /** null: the whole file. */
  ranges: LineRange[] | null;
  lineCount: number;
  /** The text of lines `start..=end` (1-based), joined with `\n`. */
  getText: (start: number, end: number) => string;
  maxBytes: number;
  language?: string;
  branch?: string;
  commit?: string;
  dirty?: boolean;
  worktree?: string;
}

export const MAX_RANGES = 20;

/** The `context` of a question. Code goes in range by range until `maxBytes` is used; the rest
 *  is cut (whole lines) or left out, marked `truncated`. A whole-file question is one range over
 *  all lines. */
export function buildContext(input: ContextInput): CodeContext {
  const ranges = (input.ranges ?? [{ start: 1, end: Math.max(1, input.lineCount) }])
    .map((r) => ({ start: Math.max(1, r.start), end: Math.min(Math.max(1, input.lineCount), r.end) }))
    .filter((r) => r.end >= r.start)
    .slice(0, MAX_RANGES);
  let budget = Math.max(0, input.maxBytes);
  const out: CodeRange[] = [];
  for (const r of ranges) {
    const range: CodeRange = { start_line: r.start, end_line: r.end };
    const full = input.getText(r.start, r.end).replace(/\r\n/g, "\n");
    if (budget > 0) {
      const { text, truncated } = truncateToBytes(full, budget);
      if (text) {
        range.code = text;
        budget -= utf8Bytes(text);
      }
      if (truncated) range.truncated = true;
    } else if (full) {
      range.truncated = true;
    }
    out.push(range);
  }
  const ctx: CodeContext = { source: "vscode", path: forgePath(input.subdir, input.relPath), ranges: out };
  if (input.language && /^[A-Za-z0-9_+.-]{1,64}$/.test(input.language)) ctx.language = input.language;
  if (input.branch) ctx.branch = input.branch.slice(0, 200);
  if (input.commit) ctx.commit = input.commit.slice(0, 200);
  if (input.dirty) ctx.dirty = true;
  if (input.worktree) ctx.worktree = input.worktree;
  return ctx;
}

/** `src/a.rs:12-20`, `src/a.rs:12-20 (+2 more)`, for prompts and titles. */
export function describeRef(ctx: CodeContext): string {
  const ranges = ctx.ranges ?? [];
  if (ranges.length === 0) return ctx.path;
  const first = ranges[0];
  const lines = first.start_line === first.end_line ? `${first.start_line}` : `${first.start_line}-${first.end_line}`;
  const more = ranges.length > 1 ? ` (+${ranges.length - 1} more)` : "";
  return `${ctx.path}:${lines}${more}`;
}
