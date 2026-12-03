/** Pure helpers for the copy buttons on rendered fenced code blocks. */

/** Plain text of a React node tree (strings / numbers / arrays / elements with children). */
export function nodeText(node: unknown): string {
  if (node == null || typeof node === "boolean") return "";
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(nodeText).join("");
  const props = (node as { props?: { children?: unknown } }).props;
  return props ? nodeText(props.children) : "";
}

/** The block's source exactly as written, minus the single trailing newline markdown adds. */
export function blockSource(raw: string): string {
  return raw.replace(/\r\n/g, "\n").replace(/\n$/, "");
}

/** The lines of a block (see blockSource); a one-line or empty block yields one entry. */
export function splitLines(raw: string): string[] {
  return blockSource(raw).split("\n");
}

/** Whether per-line copy affordances apply (2+ lines). */
export function isMultiLine(raw: string): boolean {
  return splitLines(raw).length >= 2;
}

/** Text a per-line button copies, or null for an empty (whitespace-only) line which gets no button. */
export function lineCopyText(line: string): string | null {
  return line.trim() === "" ? null : line;
}

/** Copy to the clipboard; falls back to textarea + execCommand outside secure contexts. Resolves true on success. */
export async function copyToClipboard(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    /* fall through to the legacy path */
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "");
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand("copy");
    ta.remove();
    return ok;
  } catch {
    return false;
  }
}
