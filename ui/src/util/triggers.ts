// Pure helpers of the Triggers UI (kept free of React/DOM so `npm test` can run them).
import type { Trigger, TriggerHistoryEntry, TriggerOutcome, TriggerSource, TriggerTarget } from "../api/types";

/** Full public URL of a webhook trigger: `base` is the page's base (document.baseURI), so it works under /forge/. */
export function webhookUrl(base: string, project: string, id: string): string {
  return new URL(`hooks/${encodeURIComponent(project)}/${encodeURIComponent(id)}`, base).href;
}

export const SOURCE_ICON: Record<TriggerSource["kind"], string> = { schedule: "⏱", webhook: "⇢", event: "⚡", manual: "▷" };

export function sourceSummary(s: TriggerSource): string {
  switch (s.kind) {
    case "schedule": {
      const zone = s.timezone || s.timezone_effective;
      return s.cron ? `cron ${s.cron}${zone ? ` (${zone})` : ""}` : `every ${s.every ?? "?"}`;
    }
    case "webhook":
      return s.github_secret ? "webhook (GitHub-signed)" : "webhook";
    case "event": {
      const bits = [s.type];
      if (s.source_kind) bits.push(`from ${s.source_kind}${s.source_id ? `/${s.source_id}` : ""}`);
      if (s.where?.length) bits.push(`where ${s.where.map((w) => `${w.path}=${JSON.stringify(w.equals)}`).join(", ")}`);
      return `on ${bits.join(" ")}`;
    }
    case "manual":
      return "manual";
  }
}

export function targetSummary(t: TriggerTarget): string {
  switch (t.kind) {
    case "run":
      return `run ${t.pipeline}${t.worktree ? ` in ${t.worktree}` : ""}`;
    case "prime":
      return "message Prime";
    case "worker":
      return `message worker ${t.name}${t.worktree ? `@${t.worktree}` : ""}`;
  }
}

export function outcomeText(o: TriggerOutcome | undefined | null): string {
  if (!o) return "";
  switch (o.status) {
    case "started":
      return "started a run";
    case "delivered":
      return "delivered";
    case "queued":
      return "queued";
    case "skipped":
      return `skipped${o.reason ? `: ${o.reason}` : ""}`;
    case "failed":
      return `failed${o.reason ? `: ${o.reason}` : ""}`;
  }
}

export function outcomeClass(o: TriggerOutcome | undefined | null): string {
  if (!o) return "muted";
  return o.status === "failed" ? "st-failed" : o.status === "started" || o.status === "delivered" ? "st-succeeded" : "muted";
}

/** "in 5m", "in 2h", "in 3d"; "now" when due. */
export function fmtUntil(iso: string | null | undefined, now: number = Date.now()): string {
  if (!iso) return "–";
  const s = Math.round((Date.parse(iso) - now) / 1000);
  if (s <= 1) return "now";
  if (s < 90) return `in ${s}s`;
  const m = Math.round(s / 60);
  if (m < 90) return `in ${m}m`;
  const h = Math.round(m / 60);
  if (h < 48) return `in ${h}h`;
  return `in ${Math.round(h / 24)}d`;
}

/** One-line state under the trigger name: next fire (schedules) or last firing. */
export function stateLine(t: Trigger, rel: (iso: string, now: number) => string, now: number = Date.now()): string {
  const parts: string[] = [sourceSummary(t.source)];
  if (!t.enabled) parts.push("paused");
  else if (t.source.kind === "schedule" && t.next_fire) parts.push(`next ${fmtUntil(t.next_fire, now)}`);
  if (t.last_fired_at) parts.push(`fired ${rel(t.last_fired_at, now)}`);
  const r = outcomeText(t.last_result);
  if (r) parts.push(r);
  return parts.join(" · ");
}

export function summarizeHistorySource(h: TriggerHistoryEntry): string {
  const s = h.source ?? {};
  switch (s.kind) {
    case "webhook":
      return `webhook ${s.method ?? "POST"}${s.content_type ? ` ${s.content_type}` : ""}, ${s.body_size ?? 0} B${s.verified ? ", verified" : ""}`;
    case "event":
      return `event ${s.event_type ?? ""}`;
    case "schedule":
      return "schedule";
    case "manual":
      return `manual${s.by ? ` by ${s.by}` : ""}`;
    default:
      return String(s.kind ?? "");
  }
}

/** Parse the arguments editor: empty is {}, anything else must be a JSON object. */
export function parseArguments(text: string): { value: Record<string, unknown> } | { error: string } {
  if (!text.trim()) return { value: {} };
  try {
    const v: unknown = JSON.parse(text);
    if (v === null || typeof v !== "object" || Array.isArray(v)) return { error: "Arguments must be a JSON object like {\"name\": \"value\"}" };
    return { value: v as Record<string, unknown> };
  } catch (e) {
    return { error: `Arguments are not valid JSON: ${(e as Error).message}` };
  }
}

/** A `where` value typed into a text box: JSON numbers, booleans and null stay typed, the rest is text. */
export function parseEquals(text: string): unknown {
  const t = text.trim();
  if (t === "true") return true;
  if (t === "false") return false;
  if (t === "null") return null;
  if (t !== "" && /^-?\d+(\.\d+)?$/.test(t)) return Number(t);
  return text;
}

export function equalsText(v: unknown): string {
  return typeof v === "string" ? v : JSON.stringify(v);
}
