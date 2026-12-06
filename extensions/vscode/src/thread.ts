// The Prime chat as the panel shows it (pure): the transcript kept from the SSE stream, the
// items built from it, their HTML, and the questions per file for CodeLens.

import { escapeHtml, renderMarkdown } from "./markdown";
import type { ChatEvent, ChatSnapshot, ChatStatus, CodeContext, LogEntry } from "./types";

/** At most this many transcript entries are kept. */
export const MAX_ENTRIES = 300;

/** The transcript and status, fed from the chat event stream. */
export class ThreadStore {
  entries: LogEntry[] = [];
  status: ChatStatus = { busy: false, queued: 0 };

  /** A `snapshot` event (the first one, and after a resync): replaces everything. */
  snapshot(s: ChatSnapshot): void {
    this.entries = s.entries.slice(-MAX_ENTRIES);
    this.status = s.status ?? this.status;
  }

  /** An `event` event; returns whether anything the panel shows changed. */
  event(e: ChatEvent): boolean {
    if (e.type === "entry" && "entry" in e) {
      const entry = e.entry;
      const last = this.entries[this.entries.length - 1];
      if (last && entry.seq <= last.seq) {
        // Already have it (a reconnect overlap): replace in place.
        const i = this.entries.findIndex((x) => x.seq === entry.seq);
        if (i >= 0) this.entries[i] = entry;
        return i >= 0;
      }
      this.entries.push(entry);
      if (this.entries.length > MAX_ENTRIES) this.entries.splice(0, this.entries.length - MAX_ENTRIES);
      return true;
    }
    if (e.type === "status" && "status" in e) {
      this.status = e.status;
      return true;
    }
    return false;
  }
}

export type Item =
  | { type: "user"; seq: number; ts: string; author: string; text: string; context?: CodeContext }
  | { type: "prime"; seq: number; ts: string; text: string }
  | { type: "notice"; seq: number; ts: string; text: string; level: string };

function isVscode(e: LogEntry): boolean {
  return e.kind === "user_message" && e.context?.source === "vscode";
}

/**
 * The items the panel shows: user messages (with their code), Prime's texts and one-line
 * notices; tool calls and the rest are left out (the panel shows "Prime is working" instead).
 * `vscodeOnly`: only questions from VS Code and Prime's texts up to the next user message.
 */
export function buildItems(entries: LogEntry[], vscodeOnly: boolean): Item[] {
  const out: Item[] = [];
  let keep = !vscodeOnly;
  for (const e of entries) {
    if (e.kind === "user_message") {
      keep = !vscodeOnly || isVscode(e);
      if (keep) out.push({ type: "user", seq: e.seq, ts: e.ts, author: e.author ?? "user", text: e.text ?? "", context: e.context });
    } else if (e.kind === "agent_text") {
      if (keep && e.text?.trim()) out.push({ type: "prime", seq: e.seq, ts: e.ts, text: e.text });
    } else if (e.kind === "notice") {
      if (!vscodeOnly) out.push({ type: "notice", seq: e.seq, ts: e.ts, text: (e.text ?? "").split("\n")[0], level: e.level ?? "info" });
    }
  }
  return out;
}

function lines(start: number, end: number): string {
  return start === end ? `${start}` : `${start}-${end}`;
}

/** The quote cards of a question: one per range (the whole file: the path alone). */
export function quotesHtml(c: CodeContext): string {
  const ranges = c.ranges ?? [];
  const meta = [c.branch ? `${c.branch}${c.commit ? ` @ ${c.commit.slice(0, 7)}` : ""}` : c.commit?.slice(0, 7), c.dirty ? "uncommitted changes" : null]
    .filter(Boolean)
    .join(" · ");
  const head = (ref: string, line: number, end?: number) =>
    `<a class="ref quote-ref" href="#" data-path="${escapeHtml(c.path)}" data-line="${line}"${end ? ` data-end="${end}"` : ""}>${escapeHtml(ref)}</a>`;
  const cards =
    ranges.length === 0
      ? [`<div class="quote"><div class="quote-head">${head(c.path, 1)}</div></div>`]
      : ranges.map((r) => {
          const ref = `${c.path}:${lines(r.start_line, r.end_line)}`;
          const code = r.code != null ? `<pre><code>${escapeHtml(r.code.replace(/\n+$/, ""))}${r.truncated ? "\n… (truncated)" : ""}</code></pre>` : "";
          return `<div class="quote"><div class="quote-head">${head(ref, r.start_line, r.end_line > r.start_line ? r.end_line : undefined)}</div>${code}</div>`;
        });
  return cards.join("") + (meta ? `<div class="quote-meta">${escapeHtml(meta)}</div>` : "");
}

/** One item as HTML (everything escaped). `root`: the Forge root, for references. */
export function itemHtml(item: Item, root?: string): string {
  const open = `<a class="open-forge" href="#" data-seq="${item.seq}" title="Open in Forge">↗</a>`;
  switch (item.type) {
    case "user": {
      const badge = item.context ? `<span class="badge">VS Code</span>` : "";
      const quotes = item.context ? quotesHtml(item.context) : "";
      const text = item.text.trim() ? `<div class="md">${renderMarkdown(item.text, { root })}</div>` : "";
      return `<div class="msg user" data-seq="${item.seq}"><div class="meta">${escapeHtml(item.author)} ${badge}${open}</div>${quotes}${text}</div>`;
    }
    case "prime":
      return `<div class="msg prime" data-seq="${item.seq}"><div class="meta">Prime ${open}</div><div class="md">${renderMarkdown(item.text, { root })}</div></div>`;
    case "notice":
      return `<div class="notice ${escapeHtml(item.level)}" data-seq="${item.seq}">${escapeHtml(item.text)}</div>`;
  }
}

/**
 * Questions about one file (its path relative to the Forge root), grouped by the line their
 * range starts on: `line -> seqs` (newest last), for CodeLens.
 */
export function questionsByLine(entries: LogEntry[], path: string): Map<number, number[]> {
  const out = new Map<number, number[]>();
  for (const e of entries) {
    if (!isVscode(e) || e.context!.path !== path) continue;
    const ranges = e.context!.ranges ?? [];
    const starts = ranges.length ? [...new Set(ranges.map((r) => r.start_line))] : [1];
    for (const line of starts) out.set(line, [...(out.get(line) ?? []), e.seq]);
  }
  return out;
}
