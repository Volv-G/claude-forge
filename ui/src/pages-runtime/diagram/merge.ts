// Three-way merge of diagrams by element id, for when an agent patches the state while the user edits
// (docs/design/page-diagrams.md, section 7). Whole elements, not fields.
import { jsonEq } from "../patch.ts";
import { usedIds, validId, type DiagramDoc } from "./format.ts";
import type { History } from "./edit.ts";

export interface MergeResult {
  doc: DiagramDoc;
  /** Items both sides changed (the user's version was kept, or a modified item beat a delete). */
  conflicts: number;
}

type Item = { id: string };

function merge3<T extends Item>(base: T[], mine: T[], theirs: T[], onConflict: () => void): T[] {
  const b = new Map(base.map((x) => [x.id, x]));
  const m = new Map(mine.map((x) => [x.id, x]));
  const t = new Map(theirs.map((x) => [x.id, x]));
  const pick = (id: string): T | undefined => {
    const bv = b.get(id);
    const mv = m.get(id);
    const tv = t.get(id);
    if (jsonEq(mv, tv)) return mv;
    if (bv) {
      if (jsonEq(mv, bv)) return tv; // only the agent changed it
      if (jsonEq(tv, bv)) return mv; // only the user changed it
      onConflict();
      return mv ?? tv; // modified beats deleted; two edits: the user's
    }
    return mv ?? tv; // new on one side (a both-new clash was renamed before)
  };
  const out: T[] = [];
  const seen = new Set<string>();
  for (const x of theirs) {
    seen.add(x.id);
    const v = pick(x.id);
    if (v) out.push(v);
  }
  for (const x of [...mine, ...base]) {
    if (seen.has(x.id)) continue;
    seen.add(x.id);
    const v = pick(x.id);
    if (v) out.push(v);
  }
  return out;
}

/** Rename the agent's new elements whose ids clash with a different new element of the user's. */
function renameClashes(base: DiagramDoc, mine: DiagramDoc, theirs: DiagramDoc): DiagramDoc {
  const inBase = (coll: "nodes" | "edges" | "groups", id: string) => base[coll].some((x) => x.id === id);
  const mineAll = new Map<string, unknown>();
  for (const c of ["nodes", "edges", "groups"] as const) for (const x of mine[c]) if (!inBase(c, x.id)) mineAll.set(x.id, x);
  const used = usedIds(mine);
  usedIds(theirs).forEach((i) => used.add(i));
  const renames = new Map<string, string>();
  for (const c of ["nodes", "edges", "groups"] as const)
    for (const x of theirs[c]) {
      if (inBase(c, x.id) || !mineAll.has(x.id) || jsonEq(mineAll.get(x.id), x)) continue;
      let n = 2;
      while (used.has(`${x.id}-${n}`) || !validId(`${x.id}-${n}`)) n++;
      const id = `${x.id}-${n}`;
      used.add(id);
      renames.set(x.id, id);
    }
  if (!renames.size) return theirs;
  const r = (id: string) => renames.get(id) ?? id;
  const out = structuredClone(theirs);
  out.nodes.forEach((n) => (n.id = r(n.id)));
  out.edges.forEach((e) => ((e.id = r(e.id)), (e.from = r(e.from)), (e.to = r(e.to))));
  out.groups.forEach((g) => ((g.id = r(g.id)), (g.members = g.members.map(r))));
  return out;
}

/** Drop what the merge left dangling: edges without endpoints, missing members, empty groups, duplicates, a node in two groups. */
function normalize(doc: DiagramDoc, mine: DiagramDoc): DiagramDoc {
  const ids = new Set(doc.nodes.map((n) => n.id));
  const seen = new Set<string>();
  const edges = doc.edges.filter((e) => {
    if (!ids.has(e.from) || !ids.has(e.to) || e.from === e.to) return false;
    const k = `${e.from}\u0000${e.to}\u0000${e.kind ?? "flow"}`;
    if (seen.has(k)) return false;
    seen.add(k);
    return true;
  });
  const owner = new Map<string, string>();
  for (const g of mine.groups) for (const m of g.members) owner.set(m, g.id);
  const claimed = new Set<string>();
  const groups = doc.groups
    .map((g) => ({
      ...g,
      members: g.members.filter((m) => {
        if (!ids.has(m)) return false;
        const want = owner.get(m);
        if (want && want !== g.id && doc.groups.some((o) => o.id === want && o.members.includes(m))) return false;
        if (claimed.has(m)) return false;
        claimed.add(m);
        return true;
      }),
    }))
    .filter((g) => g.members.length);
  return { ...doc, edges, groups };
}

function scalarMerge<T>(b: T, m: T, t: T, bump: () => void): T {
  if (jsonEq(m, t)) return m;
  if (jsonEq(m, b)) return t;
  if (jsonEq(t, b)) return m;
  bump();
  return m;
}

/** Merge `mine` (the user's local doc) and `theirs` (the new stored doc), both changed from `base`. */
export function mergeDiagrams(base: DiagramDoc, mine: DiagramDoc, theirsIn: DiagramDoc): MergeResult {
  let conflicts = 0;
  const bump = () => void conflicts++;
  const theirs = renameClashes(base, mine, theirsIn);
  const doc: DiagramDoc = {
    format: "forge.diagram",
    version: 1,
    nodes: merge3(base.nodes, mine.nodes, theirs.nodes, bump),
    edges: merge3(base.edges, mine.edges, theirs.edges, bump),
    groups: merge3(base.groups, mine.groups, theirs.groups, bump),
  };
  const title = scalarMerge(base.title, mine.title, theirs.title, bump);
  const direction = scalarMerge(base.direction, mine.direction, theirs.direction, bump);
  const meta = scalarMerge(base.meta, mine.meta, theirs.meta, bump);
  if (title !== undefined) doc.title = title;
  if (direction !== undefined) doc.direction = direction;
  if (meta !== undefined) doc.meta = meta;
  return { doc: normalize(doc, mine), conflicts };
}

/** Rebase the undo and redo snapshots onto the agent's change, so undo reverts only the user's own edits. */
export function rebaseHistory(h: History, base: DiagramDoc, theirs: DiagramDoc, present: DiagramDoc): History {
  const re = (s: DiagramDoc) => mergeDiagrams(base, s, theirs).doc;
  return { past: h.past.map(re), present, future: h.future.map(re) };
}
