// Shared page state patching. Mirrors forge_engine::pages::apply_ops (Rust):
// paths are dotted (`items.0.done`), numeric keys index arrays, "" is the root.

export type Json = null | boolean | number | string | Json[] | { [k: string]: Json };
export type StateOp = { op: string; path?: string; value?: Json };

type Obj = { [k: string]: Json };
const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const isIndex = (s: string) => /^\d+$/.test(s);

function segments(path: string | undefined): string[] {
  const p = (path ?? "").trim().replace(/^\.+|\.+$/g, "");
  if (!p) return [];
  const segs = p.split(".");
  if (segs.some((s) => s === "" || s === "__proto__")) throw new Error(`invalid path \`${path}\``);
  return segs;
}

function index(seg: string, len: number, allowEnd: boolean): number {
  if (!isIndex(seg)) throw new Error(`\`${seg}\` is not an array index`);
  const i = Number(seg);
  if (!(i < len || (allowEnd && i === len))) throw new Error(`index ${i} out of range (length ${len})`);
  return i;
}

type Slot = { holder: any; key: string | number };

// Walk to the slot at `segs`, creating objects on the way.
function walk(root: { v: Json }, segs: string[]): Slot {
  let holder: any = root;
  let key: string | number = "v";
  for (const s of segs) {
    if (holder[key] === null || holder[key] === undefined) holder[key] = {};
    const cur = holder[key];
    if (Array.isArray(cur)) {
      holder = cur;
      key = index(s, cur.length, false);
    } else if (isObj(cur)) {
      holder = cur;
      key = s;
      if (!(s in cur)) cur[s] = null;
    } else throw new Error(`cannot descend into a non-container at \`${s}\``);
  }
  return { holder, key };
}

function deepMerge(dst: Obj, src: Obj) {
  for (const [k, v] of Object.entries(src)) {
    const d = dst[k];
    if (isObj(d) && isObj(v)) deepMerge(d, v);
    else dst[k] = v;
  }
}

function applyOne(root: { v: Json }, op: StateOp) {
  const segs = segments(op.path);
  const need = (): Json => {
    if (op.value === undefined) throw new Error(`\`${op.op}\` needs a \`value\``);
    return op.value;
  };
  switch (op.op) {
    case "set": {
      const v = need();
      if (!segs.length) {
        if (!isObj(v)) throw new Error("the root state must be an object");
        root.v = v;
        return;
      }
      const last = segs[segs.length - 1];
      const { holder, key } = walk(root, segs.slice(0, -1));
      if (holder[key] === null) holder[key] = {};
      const c = holder[key];
      if (Array.isArray(c)) c[index(last, c.length, true)] = v;
      else if (isObj(c)) c[last] = v;
      else throw new Error("cannot set into a non-container");
      return;
    }
    case "merge": {
      const v = need();
      if (!isObj(v)) throw new Error("`merge` needs an object value");
      const { holder, key } = walk(root, segs);
      if (holder[key] === null) holder[key] = {};
      if (!isObj(holder[key])) throw new Error("`merge` target is not an object");
      deepMerge(holder[key], v);
      return;
    }
    case "append": {
      const v = need();
      const { holder, key } = walk(root, segs);
      if (holder[key] === null) holder[key] = [];
      if (!Array.isArray(holder[key])) throw new Error("`append` target is not an array");
      holder[key].push(v);
      return;
    }
    case "remove": {
      if (!segs.length) {
        root.v = {};
        return;
      }
      // Don't create containers just to remove from them.
      let cur: Json | undefined = root.v;
      for (const s of segs.slice(0, -1)) {
        if (Array.isArray(cur)) cur = isIndex(s) ? cur[Number(s)] : undefined;
        else if (isObj(cur)) cur = Object.hasOwn(cur, s) ? cur[s] : undefined;
        else return;
        if (cur === undefined) return;
      }
      const last = segs[segs.length - 1];
      if (Array.isArray(cur)) {
        if (isIndex(last) && Number(last) < cur.length) cur.splice(Number(last), 1);
      } else if (isObj(cur)) delete cur[last];
      return;
    }
    case "test": {
      const v = need();
      const cur = getPath(root.v, op.path) ?? null;
      if (!jsonEq(cur, v)) throw new Error(`value at \`${op.path ?? ""}\` changed`);
      return;
    }
    default:
      throw new Error(`unknown op \`${op.op}\` (use set, merge, append, remove or test)`);
  }
}

/** Deep equality of JSON values (numbers compare by value). */
export function jsonEq(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (Array.isArray(a)) return Array.isArray(b) && a.length === b.length && a.every((x, i) => jsonEq(x, b[i]));
  if (isObj(a)) {
    if (!isObj(b)) return false;
    const ka = Object.keys(a);
    return ka.length === Object.keys(b).length && ka.every((k) => Object.hasOwn(b, k) && jsonEq(a[k], b[k]));
  }
  return false;
}

/** Apply ops atomically; returns the new state (the input is not modified). Throws on error. */
export function applyOps(state: Json, ops: StateOp[]): Json {
  const root = { v: structuredClone(state) };
  ops.forEach((op, n) => {
    try {
      applyOne(root, op);
    } catch (e) {
      throw new Error(`op ${n} (\`${op.op}\` at \`${op.path ?? ""}\`): ${(e as Error).message}`);
    }
  });
  return root.v;
}

/** Value at a dotted path, or undefined. */
export function getPath(state: Json, path: string | undefined): Json | undefined {
  let cur: Json | undefined = state;
  for (const s of segments(path)) {
    if (Array.isArray(cur)) cur = isIndex(s) ? cur[Number(s)] : undefined;
    else if (isObj(cur)) cur = Object.hasOwn(cur, s) ? cur[s] : undefined;
    else return undefined;
    if (cur === undefined) return undefined;
  }
  return cur;
}
