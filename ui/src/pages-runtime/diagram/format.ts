// The `forge.diagram` v1 document: types, limits and validation (docs/design/page-diagrams.md, section 1).
// Pure and dependency-free, so node:test can load it and the page runtime can bundle it.

export type JsonObject = { [k: string]: unknown };
export type EdgeKind = "flow" | "async" | "both" | "line";
export type Direction = "LR" | "TB";

export interface DiagramNode {
  id: string;
  kind: string;
  label: string;
  /** The node's centre. */
  x?: number;
  y?: number;
  w?: number;
  h?: number;
  data?: JsonObject;
}
export interface DiagramEdge {
  id: string;
  from: string;
  to: string;
  label?: string;
  kind?: EdgeKind;
  fromPort?: string;
  toPort?: string;
  data?: JsonObject;
}
export interface DiagramGroup {
  id: string;
  label: string;
  members: string[];
  data?: JsonObject;
}
export interface DiagramDoc {
  format: "forge.diagram";
  version: 1;
  title?: string;
  direction?: Direction;
  nodes: DiagramNode[];
  edges: DiagramEdge[];
  groups: DiagramGroup[];
  meta?: JsonObject;
}
/** A problem: `path` is a JSON path (`edges[1].to`) or `line 4` for the text form. */
export interface Issue {
  path: string;
  message: string;
}
export interface ValidationResult {
  ok: boolean;
  /** Best effort: offending elements are dropped so an editor can still show something. */
  doc: DiagramDoc;
  errors: Issue[];
  warnings: Issue[];
  /** The input was made by a newer Forge (`version` > 1): show it read-only and never overwrite it. */
  newer: boolean;
}

export const FORMAT = "forge.diagram";
export const LIMITS = {
  nodes: 300,
  edges: 600,
  groups: 50,
  bytes: 128 * 1024,
  title: 120,
  nodeLabel: 200,
  edgeLabel: 120,
  groupLabel: 120,
  idLen: 40,
  coord: 100_000,
  sizeMin: 20,
  sizeMax: 2000,
  data: 2048,
  meta: 4096,
} as const;
export const EDGE_KINDS: readonly EdgeKind[] = ["flow", "async", "both", "line"];
export const BUILTIN_KIND_IDS = ["service", "database", "queue", "client", "decision", "external", "api", "layer", "note"] as const;
export const DEFAULT_KIND = "service";

const ID_RE = /^[A-Za-z0-9_]+(-[A-Za-z0-9_]+)*$/;
const PORT_RE = /^[A-Za-z0-9_-]{1,20}$/;
export const validId = (id: unknown): id is string => typeof id === "string" && id.length <= LIMITS.idLen && ID_RE.test(id);

export const emptyDiagram = (): DiagramDoc => ({ format: FORMAT, version: 1, nodes: [], edges: [], groups: [] });

const isObj = (v: unknown): v is JsonObject => typeof v === "object" && v !== null && !Array.isArray(v);
const bytes = (v: unknown): number => {
  try {
    return JSON.stringify(v)?.length ?? 0;
  } catch {
    return Infinity;
  }
};

/** The first `${prefix}${N}` (N from 1) that is not in `used`; the id is added to `used`. */
export function freeId(prefix: string, used: Set<string>): string {
  let n = 1;
  while (used.has(`${prefix}${n}`)) n++;
  const id = `${prefix}${n}`;
  used.add(id);
  return id;
}

/** Every id of the document: nodes, edges and groups share one namespace. */
export function usedIds(doc: Pick<DiagramDoc, "nodes" | "edges" | "groups">): Set<string> {
  return new Set([...doc.nodes.map((n) => n.id), ...doc.edges.map((e) => e.id), ...doc.groups.map((g) => g.id)]);
}

const NODE_FIELDS = new Set(["id", "kind", "label", "x", "y", "w", "h", "data"]);
const EDGE_FIELDS = new Set(["id", "from", "to", "label", "kind", "fromPort", "toPort", "data"]);
const GROUP_FIELDS = new Set(["id", "label", "members", "data"]);
const TOP_FIELDS = new Set(["format", "version", "title", "direction", "nodes", "edges", "groups", "meta"]);

/**
 * Validate and normalize a `forge.diagram` value. Errors drop the offending element (the document that comes back
 * is still usable); unknown kinds and fields are warnings. `kinds`: the registered kind ids (default: the built-ins).
 */
export function validateDiagram(input: unknown, opts: { kinds?: readonly string[] } = {}): ValidationResult {
  const errors: Issue[] = [];
  const warnings: Issue[] = [];
  const err = (path: string, message: string) => void errors.push({ path, message });
  const warn = (path: string, message: string) => void warnings.push({ path, message });
  const doc = emptyDiagram();
  const finish = (newer = false): ValidationResult => ({ ok: errors.length === 0, doc, errors, warnings, newer });
  if (!isObj(input)) {
    err("", "a diagram must be an object");
    return finish();
  }
  const known = new Set(opts.kinds ?? BUILTIN_KIND_IDS);
  let newer = false;
  if (input.format !== undefined && input.format !== FORMAT) err("format", `format must be "${FORMAT}"`);
  else if (input.format === undefined && !Array.isArray(input.nodes)) err("format", `missing "format": "${FORMAT}"`);
  if (input.version !== undefined) {
    if (typeof input.version !== "number" || !Number.isInteger(input.version) || input.version < 1) err("version", "version must be a positive integer");
    else if (input.version > 1) {
      newer = true;
      err("version", `version ${input.version} was made by a newer Forge; this one understands version 1 (shown read-only)`);
    }
  }
  for (const k of Object.keys(input)) if (!TOP_FIELDS.has(k)) warn(k, `unknown field \`${k}\` dropped`);
  const size = bytes(input);
  if (size > LIMITS.bytes) err("", `the diagram is too large (${Math.ceil(size / 1024)} KB, max ${LIMITS.bytes / 1024} KB)`);

  if (input.title !== undefined) {
    if (typeof input.title !== "string") err("title", "title must be a string");
    else if (input.title.length > LIMITS.title) err("title", `title is longer than ${LIMITS.title} characters`);
    else if (input.title) doc.title = input.title;
  }
  if (input.direction !== undefined) {
    if (input.direction === "LR" || input.direction === "TB") doc.direction = input.direction;
    else err("direction", 'direction must be "LR" or "TB"');
  }
  if (input.meta !== undefined) {
    if (!isObj(input.meta)) err("meta", "meta must be an object");
    else if (bytes(input.meta) > LIMITS.meta) err("meta", `meta is larger than ${LIMITS.meta / 1024} KB`);
    else doc.meta = input.meta;
  }

  const ids = new Set<string>();
  const checkId = (path: string, id: unknown): id is string => {
    if (typeof id !== "string" || !id) {
      err(`${path}.id`, "id must be a non-empty string");
      return false;
    }
    if (!validId(id)) {
      err(`${path}.id`, `\`${id.slice(0, 50)}\` is not a valid id (letters, digits, _ and single - between parts, at most ${LIMITS.idLen} characters)`);
      return false;
    }
    if (ids.has(id)) {
      err(`${path}.id`, `duplicate id \`${id}\` (nodes, edges and groups share one namespace)`);
      return false;
    }
    return true;
  };
  const checkData = (path: string, v: unknown): JsonObject | null | undefined => {
    if (v === undefined) return undefined;
    if (!isObj(v)) {
      err(`${path}.data`, "data must be an object");
      return null;
    }
    if (bytes(v) > LIMITS.data) {
      err(`${path}.data`, `data is larger than ${LIMITS.data / 1024} KB`);
      return null;
    }
    return v;
  };
  const unknownFields = (path: string, o: JsonObject, allowed: Set<string>) => {
    for (const k of Object.keys(o)) if (!allowed.has(k)) warn(`${path}.${k}`, `unknown field \`${k}\` dropped`);
  };

  // nodes
  const nodesIn = input.nodes;
  if (nodesIn === undefined) err("nodes", "nodes is required (an array)");
  else if (!Array.isArray(nodesIn)) err("nodes", "nodes must be an array");
  else {
    if (nodesIn.length > LIMITS.nodes) err("nodes", `at most ${LIMITS.nodes} nodes (got ${nodesIn.length}); the rest are dropped`);
    nodesIn.slice(0, LIMITS.nodes).forEach((raw, i) => {
      const p = `nodes[${i}]`;
      if (!isObj(raw)) return err(p, "a node must be an object");
      if (!checkId(p, raw.id)) return;
      const node: DiagramNode = { id: raw.id as string, kind: DEFAULT_KIND, label: "" };
      let bad = false;
      if (raw.kind !== undefined) {
        if (typeof raw.kind !== "string" || !raw.kind) {
          err(`${p}.kind`, "kind must be a string");
          bad = true;
        } else {
          node.kind = raw.kind;
          if (!known.has(raw.kind)) warn(`${p}.kind`, `unknown kind \`${raw.kind}\` is drawn as ${DEFAULT_KIND}`);
        }
      }
      if (raw.label !== undefined) {
        if (typeof raw.label !== "string") {
          err(`${p}.label`, "label must be a string");
          bad = true;
        } else if (raw.label.length > LIMITS.nodeLabel) {
          err(`${p}.label`, `label is longer than ${LIMITS.nodeLabel} characters`);
          bad = true;
        } else node.label = raw.label;
      }
      for (const [a, b] of [["x", "y"], ["w", "h"]] as const) {
        const va = raw[a];
        const vb = raw[b];
        if (va === undefined && vb === undefined) continue;
        const lim = a === "x" ? [-LIMITS.coord, LIMITS.coord] : [LIMITS.sizeMin, LIMITS.sizeMax];
        const okNum = (v: unknown) => typeof v === "number" && Number.isFinite(v) && v >= lim[0] && v <= lim[1];
        if (a === "w" && (va === undefined || vb === undefined)) {
          // A single size is fine: the other keeps the default.
          if (![va, vb].every((v) => v === undefined || okNum(v))) {
            err(`${p}.${va === undefined ? b : a}`, `size must be a number from ${LIMITS.sizeMin} to ${LIMITS.sizeMax}`);
            bad = true;
          } else {
            if (va !== undefined) node.w = Math.round(va as number);
            if (vb !== undefined) node.h = Math.round(vb as number);
          }
        } else if (!okNum(va) || !okNum(vb)) {
          err(`${p}.${okNum(va) ? b : a}`, a === "x" ? `position must be finite numbers within ±${LIMITS.coord}, and x and y go together` : `size must be numbers from ${LIMITS.sizeMin} to ${LIMITS.sizeMax}, and w and h go together`);
          bad = true;
        } else {
          node[a] = Math.round(va as number);
          node[b] = Math.round(vb as number);
        }
      }
      const data = checkData(p, raw.data);
      if (data === null) bad = true;
      else if (data) node.data = data;
      if (bad) return;
      unknownFields(p, raw, NODE_FIELDS);
      ids.add(node.id);
      doc.nodes.push(node);
    });
  }
  const nodeIds = new Set(doc.nodes.map((n) => n.id));

  // edges
  if (input.edges !== undefined && !Array.isArray(input.edges)) err("edges", "edges must be an array");
  else if (Array.isArray(input.edges)) {
    if (input.edges.length > LIMITS.edges) err("edges", `at most ${LIMITS.edges} edges (got ${input.edges.length}); the rest are dropped`);
    const pairs = new Set<string>();
    input.edges.slice(0, LIMITS.edges).forEach((raw, i) => {
      const p = `edges[${i}]`;
      if (!isObj(raw)) return err(p, "an edge must be an object");
      if (!checkId(p, raw.id)) return;
      let bad = false;
      for (const end of ["from", "to"] as const) {
        const v = raw[end];
        if (typeof v !== "string" || !nodeIds.has(v)) {
          err(`${p}.${end}`, typeof v === "string" ? `unknown node \`${v.slice(0, 50)}\`` : `${end} must be a node id`);
          bad = true;
        }
      }
      if (!bad && raw.from === raw.to) {
        err(`${p}.to`, "an edge can't connect a node to itself");
        bad = true;
      }
      const edge: DiagramEdge = { id: raw.id as string, from: raw.from as string, to: raw.to as string };
      if (raw.label !== undefined) {
        if (typeof raw.label !== "string") {
          err(`${p}.label`, "label must be a string");
          bad = true;
        } else if (raw.label.length > LIMITS.edgeLabel) {
          err(`${p}.label`, `label is longer than ${LIMITS.edgeLabel} characters`);
          bad = true;
        } else if (raw.label) edge.label = raw.label;
      }
      if (raw.kind !== undefined) {
        if (typeof raw.kind !== "string" || !EDGE_KINDS.includes(raw.kind as EdgeKind)) {
          err(`${p}.kind`, `edge kind must be one of ${EDGE_KINDS.join(", ")}`);
          bad = true;
        } else if (raw.kind !== "flow") edge.kind = raw.kind as EdgeKind;
      }
      for (const k of ["fromPort", "toPort"] as const) {
        if (raw[k] === undefined) continue;
        if (typeof raw[k] !== "string" || !PORT_RE.test(raw[k] as string)) {
          err(`${p}.${k}`, `${k} must be a port id`);
          bad = true;
        } else edge[k] = raw[k] as string;
      }
      const data = checkData(p, raw.data);
      if (data === null) bad = true;
      else if (data) edge.data = data;
      if (bad) return;
      const key = `${edge.from}\u0000${edge.to}\u0000${edge.kind ?? "flow"}`;
      if (pairs.has(key)) return err(p, `duplicate edge ${edge.from} -> ${edge.to}`);
      pairs.add(key);
      unknownFields(p, raw, EDGE_FIELDS);
      ids.add(edge.id);
      doc.edges.push(edge);
    });
  }

  // groups
  if (input.groups !== undefined && !Array.isArray(input.groups)) err("groups", "groups must be an array");
  else if (Array.isArray(input.groups)) {
    if (input.groups.length > LIMITS.groups) err("groups", `at most ${LIMITS.groups} groups (got ${input.groups.length}); the rest are dropped`);
    const taken = new Map<string, string>();
    input.groups.slice(0, LIMITS.groups).forEach((raw, i) => {
      const p = `groups[${i}]`;
      if (!isObj(raw)) return err(p, "a group must be an object");
      if (!checkId(p, raw.id)) return;
      let bad = false;
      let label = "";
      if (raw.label !== undefined) {
        if (typeof raw.label !== "string") {
          err(`${p}.label`, "label must be a string");
          bad = true;
        } else if (raw.label.length > LIMITS.groupLabel) {
          err(`${p}.label`, `label is longer than ${LIMITS.groupLabel} characters`);
          bad = true;
        } else label = raw.label;
      }
      const data = checkData(p, raw.data);
      if (data === null) bad = true;
      if (!Array.isArray(raw.members)) {
        err(`${p}.members`, "members must be an array of node ids");
        bad = true;
      }
      if (bad) return;
      const members: string[] = [];
      (raw.members as unknown[]).forEach((m, j) => {
        if (typeof m !== "string" || !nodeIds.has(m)) return err(`${p}.members[${j}]`, typeof m === "string" ? `unknown node \`${m.slice(0, 50)}\`` : "a member must be a node id");
        if (taken.has(m)) return err(`${p}.members[${j}]`, `node \`${m}\` is already in group \`${taken.get(m)}\` (a node is in at most one group)`);
        if (members.includes(m)) return err(`${p}.members[${j}]`, `node \`${m}\` is listed twice`);
        members.push(m);
      });
      if (!members.length) return err(`${p}.members`, "a group needs at least one member");
      unknownFields(p, raw, GROUP_FIELDS);
      members.forEach((m) => taken.set(m, raw.id as string));
      ids.add(raw.id as string);
      doc.groups.push({ id: raw.id as string, label: label || "Group", members, ...(data ? { data } : {}) });
    });
  }
  return finish(newer);
}

/** `path: message` for display. */
export const formatIssue = (i: Issue): string => (i.path ? `${i.path}: ${i.message}` : i.message);
