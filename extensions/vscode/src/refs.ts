// Code references in Prime's answers (`src/a.rs:12`, `src/a.rs:12-20`, `src/a.rs#L12-L20`,
// absolute paths under the Forge root), so the panel can turn them into links (pure).

export interface CodeRef {
  /** Offset and length of the reference in the text. */
  index: number;
  length: number;
  /** Relative to the Forge root, `/` separators. */
  path: string;
  line: number;
  endLine?: number;
}

const PATH = String.raw`(?:[A-Za-z]:[\\/]|/)?(?:[\w.@+-]+[\\/])*[\w.@+-]*[\w-]\.[A-Za-z][A-Za-z0-9]{0,9}`;
const LINES = String.raw`(?::(\d{1,6})(?:-(\d{1,6}))?(?::\d{1,4})?|#L(\d{1,6})(?:-L?(\d{1,6}))?)`;
const REF = new RegExp(String.raw`(?<![\w/\\.:@+-])(${PATH})${LINES}(?![\w])`, "g");

/** Host names that look like `file.ext:port`. */
const HOST_ENDINGS = new Set(["com", "org", "net", "io", "dev", "local", "localhost", "internal", "lan"]);

function isWindowsPath(p: string): boolean {
  return /^[A-Za-z]:\//.test(p) || p.startsWith("//");
}

function normalize(p: string): string {
  return p.replace(/\\/g, "/").replace(/\/+$/, "");
}

/** A path relative to the Forge root: relative paths as they are, absolute ones only when they
 *  are under `root` (case-insensitive for Windows paths); otherwise null. */
export function toRelative(path: string, root?: string): string | null {
  const p = normalize(path);
  const absolute = /^[A-Za-z]:\//.test(p) || p.startsWith("/");
  if (!absolute) return p.replace(/^(\.\/)+/, "");
  if (!root) return null;
  const r = normalize(root);
  const win = isWindowsPath(p) || isWindowsPath(r);
  const [pk, rk] = win ? [p.toLowerCase(), r.toLowerCase()] : [p, r];
  if (pk.startsWith(`${rk}/`)) return p.slice(r.length + 1);
  return null;
}

/** The code references in `text`. */
export function findRefs(text: string, root?: string): CodeRef[] {
  const out: CodeRef[] = [];
  REF.lastIndex = 0;
  for (let m = REF.exec(text); m; m = REF.exec(text)) {
    const raw = m[1];
    const ext = raw.slice(raw.lastIndexOf(".") + 1).toLowerCase();
    if (!/[\\/]/.test(raw) && HOST_ENDINGS.has(ext)) continue;
    const path = toRelative(raw, root);
    if (!path) continue;
    const line = Number(m[2] ?? m[4]);
    const end = m[3] ?? m[5];
    if (!line) continue;
    const ref: CodeRef = { index: m.index, length: m[0].length, path, line };
    if (end && Number(end) > line) ref.endLine = Number(end);
    out.push(ref);
  }
  return out;
}

/** The text cut into plain pieces and references, in order. */
export function splitRefs(text: string, root?: string): (string | CodeRef)[] {
  const out: (string | CodeRef)[] = [];
  let at = 0;
  for (const r of findRefs(text, root)) {
    if (r.index > at) out.push(text.slice(at, r.index));
    out.push(r);
    at = r.index + r.length;
  }
  if (at < text.length) out.push(text.slice(at));
  return out;
}
