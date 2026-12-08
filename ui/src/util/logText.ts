/** Text helpers of the task log: ANSI colour codes, the compact script line, the render cap. */

/** Entries of a plain (command) log rendered at once; earlier ones load on request. */
export const LOG_WINDOW = 2000;

// eslint-disable-next-line no-control-regex
const CSI = /\u001b\[([0-9;]*)([A-Za-z])/g;
// Other escape sequences (OSC titles, charset selects) are dropped entirely.
// eslint-disable-next-line no-control-regex
const OTHER_ESC = /\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)|\u001b[()][A-Za-z0-9]|\u001b[=>]/g;

export function stripAnsi(text: string): string {
  return text.replace(OTHER_ESC, "").replace(CSI, "");
}

export interface AnsiSpan {
  text: string;
  /** CSS class for the foreground colour (`ansi-red`, `ansi-bright-green`, ...), if any. */
  cls?: string;
  bold?: boolean;
}

const COLOURS = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];

/** Split a line into spans, applying SGR (colour/bold) codes; every other escape code is dropped. */
export function parseAnsi(text: string): AnsiSpan[] {
  const clean = text.replace(OTHER_ESC, "");
  const out: AnsiSpan[] = [];
  let cls: string | undefined;
  let bold = false;
  let last = 0;
  const push = (s: string) => {
    if (s) out.push({ text: s, ...(cls ? { cls } : {}), ...(bold ? { bold } : {}) });
  };
  for (const m of clean.matchAll(CSI)) {
    push(clean.slice(last, m.index));
    last = m.index! + m[0].length;
    if (m[2] !== "m") continue;
    const codes = (m[1] === "" ? "0" : m[1]).split(";").map((c) => Number(c || 0));
    for (let i = 0; i < codes.length; i++) {
      const c = codes[i];
      if (c === 0) {
        cls = undefined;
        bold = false;
      } else if (c === 1) bold = true;
      else if (c === 22) bold = false;
      else if (c >= 30 && c <= 37) cls = `ansi-${COLOURS[c - 30]}`;
      else if (c >= 90 && c <= 97) cls = `ansi-bright-${COLOURS[c - 90]}`;
      else if (c === 39) cls = undefined;
      else if (c === 38 || c === 48) i += codes[i + 1] === 5 ? 2 : codes[i + 1] === 2 ? 4 : 0; // extended colours: skipped
    }
  }
  push(clean.slice(last));
  return out;
}

/** A logged command line (`$ bash -c "…"`) shortened to its first line; `full` is set when more follows. */
export function compactScript(text: string, max = 160): { head: string; full?: string } {
  const lines = text.split("\n");
  let head = lines[0];
  let more = lines.length > 1;
  if (head.length > max) {
    head = head.slice(0, max);
    more = true;
  }
  return more ? { head: `${head} …`, full: text } : { head };
}
