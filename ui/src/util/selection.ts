/**
 * Pure helpers for the chat selection menu: map a selection of rendered text
 * back to the markdown source, build quotes, and edit the composer draft.
 */

/** Characters that are markup (or whitespace) and so never compared. */
const IGNORED = /[\s*_~`[\]|\\]/;

/** The comparable form of rendered text: no whitespace, no inline markup characters. */
export function squashText(text: string): string {
  let out = "";
  for (const ch of text) if (!IGNORED.test(ch)) out += ch;
  return out;
}

export interface Squashed {
  text: string;
  /** `map[i]`: index in the source of the i-th char of `text`. */
  map: number[];
}

const PREFIX = /^(?:\s*>)*\s*(?:#{1,6}\s+|(?:[-*+]|\d+[.)])\s+(?:\[[ xX]\]\s+)?)?/;
const FENCE = /^\s*(```|~~~)/;
const HRULE = /^\s*([-*_])(\s*\1){2,}\s*$/;
const TABLE_SEP = /^\s*\|?[\s:|-]+\|?\s*$/;

/** The source reduced to what is visible once rendered, remembering where each char came from. */
export function squashMarkdown(src: string): Squashed {
  let text = "";
  const map: number[] = [];
  let inFence = false;
  let off = 0;
  for (const line of src.split("\n")) {
    const base = off;
    off += line.length + 1;
    if (FENCE.test(line)) {
      inFence = !inFence;
      continue;
    }
    let i = 0;
    if (!inFence) {
      if (HRULE.test(line) || (line.includes("|") && line.includes("-") && TABLE_SEP.test(line))) continue;
      i = PREFIX.exec(line)![0].length;
    }
    while (i < line.length) {
      const ch = line[i];
      if (!inFence) {
        const marker = /^\[image-\d+\]/.exec(line.slice(i));
        if (marker) {
          i += marker[0].length;
          continue;
        }
        if (ch === "]" && line[i + 1] === "(") {
          const close = line.indexOf(")", i + 2);
          if (close >= 0) {
            i = close + 1;
            continue;
          }
        }
      }
      if (!IGNORED.test(ch)) {
        text += ch;
        map.push(base + i);
      }
      i++;
    }
  }
  return { text, map };
}

export interface SourceSpan {
  start: number;
  end: number;
  /** The selection is the whole message. */
  whole: boolean;
}

const MARKS = new Set(["*", "_", "~", "`"]);

/**
 * Find the smallest span of `source` that renders to `selected`.
 * `hint` (squashed length of the rendered text before the selection) picks
 * between repeated occurrences. Null when there is no reliable match.
 */
export function findSourceSpan(source: string, selected: string, hint?: number): SourceSpan | null {
  const needle = squashText(selected);
  if (!needle) return null;
  const sq = squashMarkdown(source);
  if (needle === sq.text) return { start: 0, end: source.length, whole: true };
  let idx = -1;
  let best = Infinity;
  for (let at = sq.text.indexOf(needle); at >= 0; at = sq.text.indexOf(needle, at + 1)) {
    const dist = hint === undefined ? at : Math.abs(at - hint);
    if (dist < best) {
      best = dist;
      idx = at;
    }
    if (hint === undefined) break;
  }
  if (idx < 0) return null;
  let start = sq.map[idx];
  let end = sq.map[idx + needle.length - 1] + 1;
  // Take the formatting that wraps the span: **bold**, `code`, [text](url).
  for (;;) {
    if (start > 0 && end < source.length && MARKS.has(source[start - 1]) && source[start - 1] === source[end]) {
      start--;
      end++;
    } else if (source[start - 1] === "[" && source.startsWith("](", end) && source.indexOf(")", end) >= 0) {
      start--;
      end = source.indexOf(")", end) + 1;
    } else break;
  }
  // A span over several lines keeps the line's own markup (`- `, `> `, `## `).
  if (source.slice(start, end).includes("\n")) {
    const ls = source.lastIndexOf("\n", start - 1) + 1;
    const nl = source.indexOf("\n", ls);
    const line = source.slice(ls, nl < 0 ? source.length : nl);
    if (start === ls + PREFIX.exec(line)![0].length) start = ls;
  }
  return { start, end, whole: false };
}

/** The markdown for a selection: the matching source span, else the plain text. */
export function markdownForSelection(source: string, selected: string, hint?: number): string {
  const span = findSourceSpan(source, selected, hint);
  return span ? source.slice(span.start, span.end).replace(/^\n+|\s+$/g, "") : selected.trim();
}

/** Prefix every line with `> ` (blank lines with a bare `>`). */
export function toBlockquote(md: string): string {
  return md
    .replace(/\r\n?/g, "\n")
    .replace(/^\n+|\s+$/g, "")
    .split("\n")
    .map((l) => (l.trim() ? `> ${l}` : ">"))
    .join("\n");
}

/**
 * Insert a quote into the draft at the caret (replacing the selection): on its
 * own line, followed by a blank line; the caret goes after that blank line.
 */
export function insertQuote(value: string, start: number, end: number, md: string): { value: string; caret: number } {
  const s = Math.min(Math.max(start, 0), value.length);
  const e = Math.min(Math.max(end, s), value.length);
  const before = value.slice(0, s);
  const after = value.slice(e);
  const block = `${before === "" || before.endsWith("\n") ? "" : "\n"}${toBlockquote(md)}\n\n`;
  return { value: before + block + after, caret: before.length + block.length };
}

/** Remove every `[label]` marker from the draft (and one now-doubled space). */
export function removeImageMarker(text: string, label: string): string {
  const marker = `[${label}]`;
  let out = text;
  for (let at = out.indexOf(marker); at >= 0; at = out.indexOf(marker, at)) {
    const spaceBefore = at === 0 || out[at - 1] === " " || out[at - 1] === "\n";
    const drop = spaceBefore && out[at + marker.length] === " " ? 1 : 0;
    out = out.slice(0, at) + out.slice(at + marker.length + drop);
  }
  return out;
}

const MIN_PANEL = 280;
const MIN_CHAT = 360;

/** Bounds for the projects panel width in a page of `pageWidth` px. */
export function panelBounds(pageWidth: number): { min: number; max: number } {
  const max = Math.max(MIN_PANEL, Math.min(Math.floor(pageWidth * 0.6), pageWidth - MIN_CHAT));
  return { min: MIN_PANEL, max };
}

export function clampPanelWidth(width: number, pageWidth: number): number {
  const { min, max } = panelBounds(pageWidth);
  return Math.round(Math.min(max, Math.max(min, width)));
}

/** The width the panel has until the user resizes it. */
export function defaultPanelWidth(pageWidth: number): number {
  return clampPanelWidth(Math.max(320, pageWidth * 0.26), pageWidth);
}
