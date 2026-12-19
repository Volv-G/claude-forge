// Converter from the short-key diagram stored by an earlier page editor (`{v, n, e, g}`) to `forge.diagram` v1
// (docs/design/page-diagrams.md, section 8). Lenient like the editor that wrote it: invalid pieces are dropped
// with warnings. The result still goes through `validateDiagram`.
import { freeId, validId, type Issue } from "./format.ts";

const SHAPES: Record<string, string> = { svc: "service", store: "database", queue: "queue", client: "client", decision: "decision", ext: "external", api: "api", layer: "layer" };

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

/** An old short-key diagram: an object with an array `n` and no `format`. */
export const isLegacyDiagram = (v: unknown): boolean => isObj(v) && v.format === undefined && Array.isArray(v.n);

/** Ids that break the v1 rule: runs of `-` become `_`. */
const fixId = (id: string) => id.replace(/-+/g, "_");

export function fromLegacy(input: unknown): { doc: Obj; warnings: Issue[] } {
  const warnings: Issue[] = [];
  const warn = (path: string, message: string) => void warnings.push({ path, message });
  const src = isObj(input) ? input : {};
  const used = new Set<string>();
  const nodeMap = new Map<string, string>();
  const nodes: Obj[] = [];
  (Array.isArray(src.n) ? src.n : []).forEach((raw: unknown, i: number) => {
    const p = `nodes[${i}]`;
    if (!isObj(raw) || typeof raw.i !== "string" || !raw.i) return warn(p, "dropped: a node needs an id");
    if (nodeMap.has(raw.i)) return warn(p, `dropped: duplicate node id ${raw.i}`);
    let id = raw.i;
    if (!validId(id)) {
      let fixed = fixId(id).slice(0, 40);
      if (!validId(fixed) || used.has(fixed)) fixed = freeId("n", used);
      warn(`${p}.id`, `renamed ${id} → ${fixed} (ids can't start or end with "-" or contain "--")`);
      id = fixed;
    } else if (used.has(id)) {
      const fresh = freeId("n", used);
      warn(`${p}.id`, `renamed ${id} → ${fresh} (clashes with another node)`);
      id = fresh;
    }
    used.add(id);
    nodeMap.set(raw.i, id);
    const kind = typeof raw.s === "string" && SHAPES[raw.s] ? SHAPES[raw.s] : undefined;
    if (!kind) warn(`${p}.kind`, `unknown shape ${JSON.stringify(raw.s)} read as service`);
    const node: Obj = { id, kind: kind ?? "service", label: typeof raw.t === "string" ? raw.t : "" };
    if (typeof raw.x === "number" && typeof raw.y === "number" && Number.isFinite(raw.x) && Number.isFinite(raw.y)) {
      node.x = raw.x;
      node.y = raw.y;
    }
    nodes.push(node);
  });
  const edges: Obj[] = [];
  (Array.isArray(src.e) ? src.e : []).forEach((raw: unknown, i: number) => {
    const p = `edges[${i}]`;
    if (!isObj(raw) || typeof raw.a !== "string" || typeof raw.b !== "string") return warn(p, "dropped: an edge needs a and b");
    const from = nodeMap.get(raw.a);
    const to = nodeMap.get(raw.b);
    if (!from || !to) return warn(p, "dropped: the edge refers to a missing node");
    let id = legacyId(raw.i, p);
    if (!id) id = freeId("e", used);
    else if (used.has(id)) {
      const fresh = freeId("e", used);
      warn(`${p}.id`, `renamed ${id} → ${fresh} (clashes with ${nodes.some((n) => n.id === id) ? "node" : "edge"} ${id})`);
      id = fresh;
    } else used.add(id);
    const e: Obj = { id, from, to };
    if (typeof raw.l === "string" && raw.l) e.label = raw.l;
    edges.push(e);
  });
  const groups: Obj[] = [];
  (Array.isArray(src.g) ? src.g : []).forEach((raw: unknown, i: number) => {
    const p = `groups[${i}]`;
    if (!isObj(raw) || !Array.isArray(raw.m)) return warn(p, "dropped: a group needs members");
    const members = [...new Set(raw.m.map((m: unknown) => (typeof m === "string" ? nodeMap.get(m) : undefined)).filter((m: string | undefined): m is string => !!m))];
    if (!members.length) return warn(p, "dropped: the group has no members");
    let id = legacyId(raw.i, p);
    if (!id) id = freeId("g", used);
    else if (used.has(id)) {
      const fresh = freeId("g", used);
      warn(`${p}.id`, `renamed ${id} → ${fresh} (clashes with another id)`);
      id = fresh;
    } else used.add(id);
    groups.push({ id, label: typeof raw.t === "string" && raw.t ? raw.t : "Group", members });
  });
  return { doc: { format: "forge.diagram", version: 1, nodes, edges, groups }, warnings };

  function legacyId(raw: unknown, p: string): string {
    if (typeof raw !== "string" || !raw) return "";
    if (typeof raw === "string" && validId(raw)) return raw;
    const f = fixId(raw);
    if (!validId(f)) return "";
    warn(`${p}.id`, `renamed ${raw} → ${f} (ids can't start or end with "-" or contain "--")`);
    return f;
  }
}
