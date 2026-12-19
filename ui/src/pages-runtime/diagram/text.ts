// The text form: a Mermaid-like subset for agents that generate diagrams and for compact prompts
// (docs/design/page-diagrams.md, section 4).
import { BUILTIN_KIND_IDS, DEFAULT_KIND, emptyDiagram, freeId, validId, type DiagramDoc, type DiagramEdge, type EdgeKind, type Issue } from "./format.ts";

export interface TextResult {
  doc: DiagramDoc;
  errors: Issue[];
  warnings: Issue[];
}

const ID = /^[A-Za-z0-9_]+(-[A-Za-z0-9_]+)*/;
const KIND = /^[a-z][a-z0-9_-]*/;
const ARROWS: { tok: string; kind: EdgeKind; rev?: boolean }[] = [
  { tok: "<-->", kind: "both" },
  { tok: "-.->", kind: "async" },
  { tok: "-->", kind: "flow" },
  { tok: "---", kind: "line" },
];
const ARROW_FOR: Record<EdgeKind, string> = { flow: "-->", async: "-.->", both: "<-->", line: "---" };

/** Cut a trailing `%%` comment, ignoring `%%` inside double quotes. */
function stripComment(line: string): string {
  let q = false;
  for (let i = 0; i < line.length; i++) {
    const c = line[i];
    if (q && c === "\\") i++;
    else if (c === '"') q = !q;
    else if (!q && c === "%" && line[i + 1] === "%") return line.slice(0, i);
  }
  return line;
}

/** Read a double-quoted string at `s[0]`; returns the value and the rest, or null when unterminated. */
function readQuoted(s: string): { value: string; rest: string } | null {
  let out = "";
  for (let i = 1; i < s.length; i++) {
    const c = s[i];
    if (c === "\\" && i + 1 < s.length) {
      const n = s[++i];
      out += n === "n" ? "\n" : n;
    } else if (c === '"') return { value: out, rest: s.slice(i + 1) };
    else out += c;
  }
  return null;
}

const quote = (s: string) => `"${s.replace(/\\/g, "\\\\").replace(/"/g, '\\"').replace(/\n/g, "\\n")}"`;
const plainOk = (s: string) => s === s.trim() && !/[\]["\\|\n]|%%/.test(s) && !s.startsWith("(") && !s.startsWith("{");
const bracket = (label: string) => `[${plainOk(label) ? label : quote(label)}]`;

/**
 * Parse the text form. `kinds`: the registered kind ids (for the `b: x` habit and the unknown-kind warning).
 * The doc has no positions (it is laid out on load); edge ids are `e1`, `e2`, … skipping taken ids.
 */
export function diagramFromText(text: string, opts: { kinds?: readonly string[] } = {}): TextResult {
  const known = new Set(opts.kinds ?? BUILTIN_KIND_IDS);
  const doc = emptyDiagram();
  const errors: Issue[] = [];
  const warnings: Issue[] = [];
  const nodes = new Map<string, { id: string; kind?: string; label?: string }>();
  const edges: { from: string; to: string; kind: EdgeKind; label?: string }[] = [];
  const groups: { id: string; label: string; members: string[]; line: number }[] = [];
  let open: (typeof groups)[number] | null = null;

  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  lines.forEach((raw, idx) => {
    const ln = idx + 1;
    const err = (message: string) => void errors.push({ path: `line ${ln}`, message });
    const warn = (message: string) => void warnings.push({ path: `line ${ln}`, message });
    if (/^\s*#/.test(raw)) return;
    const line = stripComment(raw).trim();
    if (!line) return;

    let m = /^(?:flow|graph|flowchart)(?:\s+(LR|RL|TB|TD|BT))?$/i.exec(line);
    if (m) {
      const d = (m[1] ?? "LR").toUpperCase();
      doc.direction = d === "TB" || d === "TD" || d === "BT" ? "TB" : "LR";
      return;
    }
    if ((m = /^title\s+(?!(?:<-->|-\.->|-->|---))(.*)$/i.exec(line))) {
      const t = m[1].trim();
      doc.title = t.startsWith('"') ? (readQuoted(t)?.value ?? t) : t;
      return;
    }
    if ((m = /^subgraph\b\s*(.*)$/i.exec(line))) {
      if (open) return err("nested subgraph is not supported");
      let rest = m[1].trim();
      let id = "";
      const idm = ID.exec(rest);
      if (idm) {
        id = idm[0];
        rest = rest.slice(id.length).trim();
      }
      let label = id;
      if (rest.startsWith("[")) {
        const q = rest.startsWith('["') ? readQuoted(rest.slice(1)) : null;
        label = q ? q.value : rest.slice(1, rest.indexOf("]") < 0 ? undefined : rest.indexOf("]")).trim();
      } else if (rest.startsWith('"')) label = readQuoted(rest)?.value ?? rest;
      else if (rest) return err(`unexpected "${rest.slice(0, 30)}" after subgraph`);
      open = { id, label, members: [], line: ln };
      return;
    }
    if (/^end$/i.test(line)) {
      if (!open) return err('"end" without "subgraph"');
      groups.push(open);
      open = null;
      return;
    }

    // statement: node (arrow node)* [ : label ]
    let rest = line;
    const refs: string[] = [];
    const arrows: { kind: EdgeKind; label?: string }[] = [];
    let lastLabelFromSuffix: string | undefined;
    const readNode = (): boolean => {
      const im = ID.exec(rest);
      if (!im) {
        err(`expected a node id, found "${rest.slice(0, 20)}"`);
        return false;
      }
      const id = im[0];
      rest = rest.slice(id.length);
      let label: string | undefined;
      let kind: string | undefined;
      if (rest.startsWith("[(")) {
        const end = rest.indexOf(")]");
        if (end < 0) return err('missing ")]"'), false;
        label = rest.slice(2, end).trim();
        kind = "database";
        rest = rest.slice(end + 2);
      } else if (rest.startsWith("[")) {
        if (rest.startsWith('["')) {
          const q = readQuoted(rest.slice(1));
          if (!q || !q.rest.startsWith("]")) return err('missing closing `"]`'), false;
          label = q.value;
          rest = q.rest.slice(1);
        } else {
          const end = rest.indexOf("]");
          if (end < 0) return err('missing "]"'), false;
          label = rest.slice(1, end).trim();
          rest = rest.slice(end + 1);
        }
      } else if (rest.startsWith("{")) {
        const end = rest.indexOf("}");
        if (end < 0) return err('missing "}"'), false;
        label = rest.slice(1, end).trim();
        kind = "decision";
        rest = rest.slice(end + 1);
      }
      if (rest.startsWith(":")) {
        const km = KIND.exec(rest.slice(1));
        if (km) {
          kind = km[0];
          rest = rest.slice(1 + km[0].length);
          if (!known.has(kind)) warn(`unknown kind "${kind}" (drawn as ${DEFAULT_KIND})`);
        } else if (/^:\s/.test(rest)) {
          // The Mermaid habit `b: x`.
          const word = rest.slice(1).trim();
          if (KIND.test(word) && KIND.exec(word)![0] === word && known.has(word)) {
            warn(`"${id}: ${word}" read as kind ${word}; write "${id}:${word}" for a kind or "${id} : ${word}" for a label`);
            kind = word;
            rest = "";
          } else {
            lastLabelFromSuffix = word.startsWith('"') ? (readQuoted(word)?.value ?? word) : word;
            warn(`read "${word}" as the edge label; write "${id} : ${word}"`);
            rest = "";
          }
        }
      }
      let n = nodes.get(id);
      if (!n) nodes.set(id, (n = { id }));
      if (label !== undefined) {
        if (n.label !== undefined && n.label !== label) warn(`label of "${id}" given twice; the last one wins`);
        n.label = label;
      }
      if (kind !== undefined) n.kind = kind;
      refs.push(id);
      if (open && !open.members.includes(id)) open.members.push(id);
      return true;
    };
    if (!readNode()) return;
    for (;;) {
      rest = rest.trimStart();
      if (!rest) break;
      if (rest.startsWith(":") && lastLabelFromSuffix === undefined) {
        // ` : label` after the last endpoint
        const lab = rest.slice(1).trim();
        lastLabelFromSuffix = lab.startsWith('"') ? (readQuoted(lab)?.value ?? lab) : lab;
        rest = "";
        break;
      }
      const a = ARROWS.find((x) => rest.startsWith(x.tok));
      if (!a) {
        if (/^(->|=>|==>|--?>?)/.test(rest)) return err(`unknown arrow "${/^[-=.<>]+/.exec(rest)![0]}"; use -->, -.->, <--> or ---`);
        return err(`unexpected "${rest.slice(0, 20)}"`);
      }
      rest = rest.slice(a.tok.length);
      let label: string | undefined;
      const lm = /^\s*\|/.exec(rest);
      if (lm) {
        const end = rest.indexOf("|", lm[0].length);
        if (end < 0) return err('missing closing "|" of the edge label');
        label = rest.slice(lm[0].length, end).trim();
        rest = rest.slice(end + 1);
      }
      rest = rest.trimStart();
      arrows.push({ kind: a.kind, ...(label ? { label } : {}) });
      if (!readNode()) return;
    }
    if (lastLabelFromSuffix !== undefined && arrows.length) arrows[arrows.length - 1].label = lastLabelFromSuffix;
    else if (lastLabelFromSuffix !== undefined && !arrows.length) warn("an edge label without an edge is ignored");
    arrows.forEach((a, i) => edges.push({ from: refs[i], to: refs[i + 1], kind: a.kind, ...(a.label ? { label: a.label } : {}) }));
  });
  if (open) errors.push({ path: `line ${(open as { line: number }).line}`, message: 'subgraph without "end"' });

  const used = new Set<string>(nodes.keys());
  for (const n of nodes.values()) doc.nodes.push({ id: n.id, kind: n.kind ?? DEFAULT_KIND, label: n.label ?? n.id });
  const inGroup = new Map<string, string>();
  groups.forEach((g) => {
    let id = g.id;
    if (!id) id = freeId("g", used);
    else if (used.has(id) || !validId(id)) {
      const fresh = freeId("g", used);
      warnings.push({ path: `line ${g.line}`, message: `group id "${id}" clashes with another id; renamed ${fresh}` });
      id = fresh;
    } else used.add(id);
    const members = g.members.filter((m) => {
      if (inGroup.has(m)) {
        warnings.push({ path: `line ${g.line}`, message: `node "${m}" is already in group "${inGroup.get(m)}"; kept there` });
        return false;
      }
      inGroup.set(m, id);
      return true;
    });
    if (members.length) doc.groups.push({ id, label: g.label || id, members });
  });
  const seen = new Set<string>();
  for (const e of edges) {
    if (e.from === e.to) {
      errors.push({ path: "edges", message: `an edge can't connect "${e.from}" to itself` });
      continue;
    }
    const key = `${e.from}\u0000${e.to}\u0000${e.kind}`;
    if (seen.has(key)) {
      warnings.push({ path: "edges", message: `duplicate edge ${e.from} -> ${e.to} dropped` });
      continue;
    }
    seen.add(key);
    const edge: DiagramEdge = { id: freeId("e", used), from: e.from, to: e.to };
    if (e.label) edge.label = e.label;
    if (e.kind !== "flow") edge.kind = e.kind;
    doc.edges.push(edge);
  }
  return { doc, errors, warnings };
}

// ---- diagramToText ---------------------------------------------------------------------------

interface Unit {
  type: "head" | "node" | "edge" | "group";
  text: string;
}

function units(doc: DiagramDoc, withData: boolean): Unit[] {
  const out: Unit[] = [{ type: "head", text: `flow ${doc.direction ?? "LR"}` }];
  if (doc.title) out.push({ type: "head", text: `title ${plainOk(doc.title) ? doc.title : quote(doc.title)}` });
  for (const n of doc.nodes) {
    out.push({ type: "node", text: `${n.id}${bracket(n.label)}${n.kind !== DEFAULT_KIND ? `:${n.kind}` : ""}` });
    if (withData && n.data) out.push({ type: "node", text: `%% ${n.id}: ${JSON.stringify(n.data)}` });
  }
  for (const e of doc.edges) {
    const arrow = ARROW_FOR[e.kind ?? "flow"];
    const simple = !!e.label && !/[|"\\\n]|%%/.test(e.label) && e.label === e.label.trim();
    if (!e.label) out.push({ type: "edge", text: `${e.from} ${arrow} ${e.to}` });
    else if (simple) out.push({ type: "edge", text: `${e.from} ${arrow}|${e.label}| ${e.to}` });
    else out.push({ type: "edge", text: `${e.from} ${arrow} ${e.to} : ${quote(e.label)}` });
  }
  for (const g of doc.groups) out.push({ type: "group", text: [`subgraph ${g.id} ${bracket(g.label)}`, ...g.members.map((m) => `  ${m}`), "end"].join("\n") });
  return out;
}

function footer(cut: Unit[]): string {
  const n = (t: Unit["type"], word: string) => {
    const c = cut.filter((u) => u.type === t && !u.text.startsWith("%%")).length;
    return c ? `${c} more ${word}` : "";
  };
  return `%% … ${[n("node", "nodes"), n("edge", "edges"), n("group", "groups"), n("head", "header lines")].filter(Boolean).join(", ")}`;
}

function render(all: Unit[], keep: number): string {
  const body = all.slice(0, keep).map((u) => u.text);
  if (keep < all.length) body.push(footer(all.slice(keep)));
  return body.join("\n");
}

/**
 * The canonical text of a diagram (Mermaid syntax, so models already know it). `maxChars` cuts on a unit boundary
 * and ends with `%% … 12 more nodes, 30 more edges`. `data: true` adds `%% id: {json}` lines. Positions are not in the text.
 */
export function diagramToText(doc: DiagramDoc, opts: { maxChars?: number; data?: boolean } = {}): string {
  const all = units(doc, !!opts.data);
  const max = opts.maxChars;
  if (max === undefined || render(all, all.length).length <= max) return render(all, all.length);
  let keep = all.length;
  while (keep > 1 && render(all, keep).length > max) keep--;
  return render(all, keep);
}

/** What the Share button emits: the whole `data` object, and whether the text was cut. */
export function shareData(doc: DiagramDoc, path: string, extra: Record<string, unknown> = {}, maxBytes = 16 * 1024 - 512): { data: Record<string, unknown>; truncated: boolean } | { error: string } {
  const all = units(doc, false);
  const enc = new TextEncoder();
  const build = (keep: number) => ({ ...extra, path, text: render(all, keep), nodes: doc.nodes.length, edges: doc.edges.length, truncated: keep < all.length });
  const fits = (keep: number) => enc.encode(JSON.stringify(build(keep))).length <= maxBytes;
  if (fits(all.length)) return { data: build(all.length), truncated: false };
  if (!fits(1)) return { error: "Share data is too large" };
  let lo = 1;
  let hi = all.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (fits(mid)) lo = mid;
    else hi = mid - 1;
  }
  return { data: build(lo), truncated: true };
}
