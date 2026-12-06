// A minimal Markdown renderer for the panel (pure). Everything is HTML-escaped; the only tags
// produced are the ones below. Links are `data-` attributes the panel script hands to the
// extension (which opens http(s) URLs and files), never live `href`s or `on*` handlers.
//
// Blocks: fenced code (``` or ~~~), ATX headings, bullet and numbered lists, block quotes,
// horizontal rules, paragraphs. Inline: code spans, **bold**, *italic* / _italic_,
// [text](http(s) url), bare http(s) URLs, and code references (see refs.ts).

import { findRefs, splitRefs, type CodeRef } from "./refs";

export function escapeHtml(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
}

export interface RenderOptions {
  /** The Forge root, to make absolute paths in references relative. */
  root?: string;
}

function refLink(r: CodeRef, inner: string): string {
  const end = r.endLine ? ` data-end="${r.endLine}"` : "";
  return `<a class="ref" href="#" data-path="${escapeHtml(r.path)}" data-line="${r.line}"${end}>${inner}</a>`;
}

function emphasis(escaped: string): string {
  return escaped
    .replace(/\*\*(?=\S)([\s\S]*?\S)\*\*/g, "<strong>$1</strong>")
    .replace(/(^|[^\w*])\*(?=\S)([^*]*?\S)\*(?![\w*])/g, "$1<em>$2</em>")
    .replace(/(^|[^\w])_(?=\S)([^_]*?\S)_(?![\w])/g, "$1<em>$2</em>");
}

const LINK = /\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)|(https?:\/\/[^\s<>()"'`]*[^\s<>()"'`.,;:!?])/g;

/** Plain text (no code spans): links, references, emphasis. */
function text(s: string, opts: RenderOptions): string {
  let out = "";
  let at = 0;
  LINK.lastIndex = 0;
  for (let m = LINK.exec(s); m; m = LINK.exec(s)) {
    out += textNoLinks(s.slice(at, m.index), opts);
    const href = m[2] ?? m[3];
    const label = m[1] ?? m[3];
    out += `<a class="ext" href="#" data-href="${escapeHtml(href)}">${escapeHtml(label)}</a>`;
    at = m.index + m[0].length;
  }
  return out + textNoLinks(s.slice(at), opts);
}

function textNoLinks(s: string, opts: RenderOptions): string {
  return splitRefs(s, opts.root)
    .map((p) => (typeof p === "string" ? emphasis(escapeHtml(p)) : refLink(p, escapeHtml(s.slice(p.index, p.index + p.length)))))
    .join("");
}

/** One line or paragraph of inline Markdown. */
export function renderInline(s: string, opts: RenderOptions = {}): string {
  let out = "";
  let at = 0;
  const span = /(`+)([\s\S]*?[^`])\1(?!`)/g;
  for (let m = span.exec(s); m; m = span.exec(s)) {
    out += text(s.slice(at, m.index), opts);
    // One leading and trailing space are dropped when both are there (CommonMark).
    const code = m[2].length > 2 && m[2].startsWith(" ") && m[2].endsWith(" ") && m[2].trim() ? m[2].slice(1, -1) : m[2];
    const refs = findRefs(code.trim(), opts.root);
    const html = `<code>${escapeHtml(code)}</code>`;
    // A code span that is exactly one reference becomes a link.
    out += refs.length === 1 && refs[0].index === 0 && refs[0].length === code.trim().length ? refLink(refs[0], html) : html;
    at = m.index + m[0].length;
  }
  return out + text(s.slice(at), opts);
}

const FENCE = /^ {0,3}(`{3,}|~{3,})\s*([\w+#.-]*)[^`]*$/;
const HEADING = /^ {0,3}(#{1,6})\s+(.*?)\s*#*\s*$/;
const BULLET = /^\s*[-*+]\s+(.*)$/;
const NUMBERED = /^\s*\d{1,9}[.)]\s+(.*)$/;
const QUOTE = /^ {0,3}>\s?(.*)$/;
const RULE = /^ {0,3}([-*_])(\s*\1){2,}\s*$/;

/** Markdown to HTML (escaped). */
export function renderMarkdown(src: string, opts: RenderOptions = {}): string {
  const lines = src.replace(/\r\n?/g, "\n").split("\n");
  const out: string[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    const fence = FENCE.exec(line);
    if (fence) {
      const marker = fence[1];
      const body: string[] = [];
      i++;
      while (i < lines.length && !new RegExp(`^ {0,3}${marker[0] === "`" ? "`" : "~"}{${marker.length},}\\s*$`).test(lines[i])) {
        body.push(lines[i]);
        i++;
      }
      i++; // the closing fence (or the end)
      const lang = fence[2] ? ` class="lang-${escapeHtml(fence[2])}"` : "";
      out.push(`<pre><code${lang}>${escapeHtml(body.join("\n"))}</code></pre>`);
      continue;
    }
    if (line.trim() === "") {
      i++;
      continue;
    }
    const heading = HEADING.exec(line);
    if (heading) {
      const level = Math.min(6, heading[1].length + 2); // h3..h6: the panel is small
      out.push(`<h${level}>${renderInline(heading[2], opts)}</h${level}>`);
      i++;
      continue;
    }
    if (RULE.test(line)) {
      out.push("<hr>");
      i++;
      continue;
    }
    if (QUOTE.test(line)) {
      const body: string[] = [];
      while (i < lines.length && QUOTE.test(lines[i])) body.push(QUOTE.exec(lines[i])![1]), i++;
      out.push(`<blockquote>${renderMarkdown(body.join("\n"), opts)}</blockquote>`);
      continue;
    }
    if (BULLET.test(line) || NUMBERED.test(line)) {
      const ordered = !BULLET.test(line);
      const re = ordered ? NUMBERED : BULLET;
      const items: string[] = [];
      while (i < lines.length && re.test(lines[i])) {
        let item = re.exec(lines[i])![1];
        i++;
        // Continuation lines (indented, not a new item or block).
        while (i < lines.length && /^\s{2,}\S/.test(lines[i]) && !BULLET.test(lines[i]) && !NUMBERED.test(lines[i])) {
          item += ` ${lines[i].trim()}`;
          i++;
        }
        items.push(`<li>${renderInline(item, opts)}</li>`);
      }
      out.push(ordered ? `<ol>${items.join("")}</ol>` : `<ul>${items.join("")}</ul>`);
      continue;
    }
    const para: string[] = [];
    while (
      i < lines.length &&
      lines[i].trim() !== "" &&
      !FENCE.test(lines[i]) &&
      !HEADING.test(lines[i]) &&
      !QUOTE.test(lines[i]) &&
      !BULLET.test(lines[i]) &&
      !NUMBERED.test(lines[i]) &&
      !RULE.test(lines[i])
    ) {
      para.push(lines[i]);
      i++;
    }
    out.push(`<p>${para.map((l) => renderInline(l, opts)).join("<br>")}</p>`);
  }
  return out.join("\n");
}
