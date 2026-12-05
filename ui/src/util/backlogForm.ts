import type { BacklogItem, BacklogItemInput, BacklogItemPatch, BacklogPlace, BacklogWork, FailurePolicy, MergePolicy } from "../api/types";
import { parseIds } from "./backlog.ts";

export type Kind = "pipeline" | "role";
export type PlaceKind = "main" | "new_worktree" | "worktree";

export interface ItemForm {
  id: string;
  title: string;
  kind: Kind;
  pipeline: string;
  args: string;
  role: string;
  prompt: string;
  place: PlaceKind;
  placeRole: string;
  placeName: string;
  worktree: string;
  deps: string;
  lane: string;
  priority: string;
  onFailure: string;
  merge: string;
  successWhen: string;
  maxAttempts: string;
}

export const EMPTY: ItemForm = { id: "", title: "", kind: "pipeline", pipeline: "dev-loop", args: "", role: "", prompt: "", place: "main", placeRole: "coder", placeName: "", worktree: "", deps: "", lane: "", priority: "0", onFailure: "", merge: "", successWhen: "", maxAttempts: "1" };

/** `ask`, `skip`, `stop`, `retry 3` (then ask) from the select; empty = the backlog's default. */
export function failurePolicyOf(v: string): FailurePolicy | undefined {
  if (!v) return undefined;
  if (v.startsWith("retry")) return { retry: { max: Number(v.split(" ")[1]) || 2, then: "ask" } };
  return v as FailurePolicy;
}

const failureValue = (p: FailurePolicy | null | undefined): string => (p == null ? "" : typeof p === "string" ? p : `retry ${p.retry.max}`);

/** The form of an existing item. */
export function formOf(i: BacklogItem): ItemForm {
  const w = i.work;
  const place = i.place;
  return {
    ...EMPTY,
    id: i.id,
    title: i.title,
    kind: "pipeline" in w ? "pipeline" : "role",
    pipeline: "pipeline" in w ? w.pipeline.name : "",
    args: "pipeline" in w && Object.keys(w.pipeline.arguments ?? {}).length ? JSON.stringify(w.pipeline.arguments, null, 2) : "",
    role: "role" in w ? w.role.role : "",
    prompt: "role" in w ? w.role.prompt : "",
    place: place === "main" ? "main" : "new_worktree" in place ? "new_worktree" : "worktree",
    placeRole: typeof place === "object" && "new_worktree" in place ? place.new_worktree.role : "coder",
    placeName: typeof place === "object" && "new_worktree" in place ? (place.new_worktree.name ?? "") : "",
    worktree: typeof place === "object" && "worktree" in place ? place.worktree.id : "",
    deps: i.deps.map((d) => d.item).join(", "),
    lane: i.lane ?? "",
    priority: String(i.priority),
    onFailure: failureValue(i.on_failure),
    merge: i.merge ?? "",
    successWhen: i.success_when ?? "",
    maxAttempts: String(i.max_attempts),
  };
}

function parseArgs(text: string): Record<string, unknown> {
  if (!text.trim()) return {};
  const v = JSON.parse(text) as unknown;
  if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error("Arguments must be a JSON object, e.g. {\"task\": \"…\"}.");
  return v as Record<string, unknown>;
}

export function placeOf(f: ItemForm): BacklogPlace {
  if (f.place === "main") return "main";
  if (f.place === "worktree") return { worktree: { id: f.worktree.trim() } };
  return { new_worktree: { role: f.placeRole.trim(), ...(f.placeName.trim() ? { name: f.placeName.trim() } : {}) } };
}

export function workOf(f: ItemForm): BacklogWork {
  return f.kind === "pipeline" ? { pipeline: { name: f.pipeline.trim(), arguments: parseArgs(f.args) } } : { role: { role: f.role.trim(), prompt: f.prompt.trim() } };
}

/** The request that adds the item. */
export function inputOf(f: ItemForm): BacklogItemInput {
  const input: BacklogItemInput = {
    ...(f.id.trim() ? { id: f.id.trim() } : {}),
    title: f.title.trim(),
    place: placeOf(f),
    deps: parseIds(f.deps),
    priority: Number(f.priority) || 0,
    max_attempts: Math.max(1, Number(f.maxAttempts) || 1),
  };
  if (f.kind === "pipeline") (input.pipeline = f.pipeline.trim()), (input.arguments = parseArgs(f.args));
  else (input.role = f.role.trim()), (input.prompt = f.prompt.trim());
  if (f.lane.trim()) input.lane = f.lane.trim();
  if (f.onFailure) input.on_failure = failurePolicyOf(f.onFailure);
  if (f.merge) input.merge = f.merge as MergePolicy;
  if (f.successWhen.trim()) input.success_when = f.successWhen.trim();
  return input;
}

/** The request that changes an item: only what differs from `old` (the work and place only when they changed). */
export function patchOf(f: ItemForm, old: ItemForm, item: BacklogItem): BacklogItemPatch {
  const patch: BacklogItemPatch = {};
  if (f.title.trim() !== old.title) patch.title = f.title.trim();
  if (f.priority !== old.priority) patch.priority = Number(f.priority) || 0;
  if (f.lane !== old.lane) patch.lane = f.lane.trim();
  if (f.onFailure !== old.onFailure && f.onFailure) patch.on_failure = failurePolicyOf(f.onFailure);
  if (f.merge !== old.merge && f.merge) patch.merge = f.merge as MergePolicy;
  if (f.successWhen !== old.successWhen) patch.success_when = f.successWhen.trim();
  if (f.maxAttempts !== old.maxAttempts) patch.max_attempts = Math.max(1, Number(f.maxAttempts) || 1);
  if (f.kind !== old.kind || f.pipeline !== old.pipeline || f.args !== old.args || f.role !== old.role || f.prompt !== old.prompt) patch.work = workOf(f);
  if (f.place !== old.place || f.placeRole !== old.placeRole || f.placeName !== old.placeName || f.worktree !== old.worktree) patch.place = placeOf(f);
  if (f.deps !== old.deps) {
    const wanted = parseIds(f.deps);
    const keep = new Map(item.deps.map((d) => [d.item, d]));
    patch.deps = { set: wanted.map((id) => keep.get(id) ?? { item: id, on_fail: "wait" as const }) };
  }
  return patch;
}
/** `backend=2, ui=1` -> `{backend: 2, ui: 1}`; a bad entry is an error. */
export function parseLanes(text: string): Record<string, number> {
  const lanes: Record<string, number> = {};
  for (const part of text.split(/[,\n]/).map((s) => s.trim()).filter(Boolean)) {
    const [name, n] = part.split("=").map((s) => s.trim());
    const count = Number(n);
    if (!name || !Number.isInteger(count) || count < 1) throw new Error(`Lane “${part}”: write name=number, e.g. backend=2.`);
    lanes[name] = count;
  }
  return lanes;
}
