// Pure helpers for model/effort settings (no React/DOM, so `npm test` can run them).
import type { AgentInfo, ModelChoice, ModelSource, ModelsInfo, ProjectModels, WorkerType } from "../api/types";

/** The efforts `model` supports, from the server's table (unknown models support every level). Mirrors `supported_efforts` in the engine. */
export function supportedEfforts(info: ModelsInfo, model: string | null | undefined): string[] {
  const m = (model ?? "").trim().toLowerCase();
  if (!m || m === info.auto) return info.efforts;
  const hit = info.effort_support.find((s) => m === s.model || m.startsWith(s.model));
  return hit ? hit.efforts : info.efforts;
}

/** Where a resolved model came from, in words ("role" = a built-in worker role, a "type" in the API). */
export function sourceText(source: ModelSource | undefined, role?: string): string {
  switch (source) {
    case "node":
      return "set by the pipeline node";
    case "worker":
      return "set on this worker";
    case "project_type_default":
      return role ? `from the project default for the ${role} role` : "from the project default for its role";
    case "type":
      return role ? `from the ${role} role` : "from its role";
    case "advisor":
      return "chosen by the model optimizer";
    case "default":
      return "Claude Code's default";
    default:
      return "";
  }
}

/** `opus · high`, or `default` when nothing is set. */
export function modelLabel(model?: string | null, effort?: string | null): string {
  return [model, effort].filter(Boolean).join(" · ") || "default";
}

/** What a worker inherits when it has no model/effort of its own: the project default for its role, then the role's. */
export function inheritedChoice(roleId: string | undefined, models: ProjectModels | undefined, types: WorkerType[]): ModelChoice & { from: string } {
  if (!roleId) return { from: "Claude Code's default" };
  const pd = models?.type_defaults?.[roleId];
  const t = types.find((x) => x.id === roleId);
  return {
    model: pd?.model ?? t?.model ?? undefined,
    effort: pd?.effort ?? t?.effort ?? undefined,
    from: pd?.model || pd?.effort ? `the project default for the ${roleId} role` : `the ${roleId} role`,
  };
}

/** The execution panel's model line: `opus · high (set on this worker)`, noting a dropped effort. */
export function execModelText(a: Pick<AgentInfo, "model" | "effort" | "effort_dropped" | "model_source"> | undefined): string | undefined {
  if (!a?.model && !a?.effort) return undefined;
  const src = a.model_source && a.model_source !== "default" ? ` (${a.model_source.replace(/_/g, " ")})` : "";
  const dropped = a.effort_dropped ? ` — effort dropped: not supported by ${a.model ?? "the model"}` : "";
  return `${modelLabel(a.model, a.effort)}${src}${dropped}`;
}

/** `sonnet, opus` → ["sonnet", "opus"] (trimmed, deduplicated, empties dropped). */
export function parseModelList(text: string): string[] {
  const out: string[] = [];
  for (const m of text.split(/[\s,]+/).map((s) => s.trim()).filter(Boolean)) if (!out.includes(m)) out.push(m);
  return out;
}
