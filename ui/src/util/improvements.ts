// Pure helpers for the improvements page (no React/DOM, so `npm test` can run them).
import type { Captured, Change, Proposal, ProposalAction, ProposalStatus, Savings } from "../api/types";

export const STATUS_LABEL: Record<ProposalStatus, string> = {
  proposed: "waiting for you",
  approved: "approved",
  rejected: "rejected",
  applied: "applied",
  apply_failed: "not applied",
  reverted: "reverted",
  superseded: "superseded",
};

/** The pill class of a proposal's status (the shared `st-*` tones). */
export function statusTone(s: ProposalStatus): string {
  switch (s) {
    case "applied":
      return "st-succeeded";
    case "apply_failed":
      return "st-failed";
    case "proposed":
      return "st-pending";
    case "approved":
      return "st-running";
    default:
      return "st-cancelled";
  }
}

/** What the user may do with a proposal: decide an open one, revert an applied one. Advice can only be approved (acknowledged). */
export function proposalActions(p: Pick<Proposal, "status">): ProposalAction[] {
  if (p.status === "proposed") return ["approve", "reject"];
  if (p.status === "applied") return ["revert"];
  return [];
}

export const ACTION_LABEL: Record<ProposalAction, string> = { approve: "Approve", reject: "Reject", revert: "Revert" };

/** `$3.20 and 40 min a week`, or null when nothing is estimated. */
export function savingsText(s: Savings | null | undefined): string | null {
  if (!s) return null;
  const parts: string[] = [];
  if (s.usd_per_week > 0) parts.push(`$${s.usd_per_week.toFixed(2)}`);
  if (s.minutes_per_week > 0) parts.push(`${Math.round(s.minutes_per_week)} min`);
  return parts.length ? `about ${parts.join(" and ")} a week` : null;
}

/** The deep link of a piece of evidence, or null when it isn't an in-app link. */
export function evidenceHref(link: string): string | null {
  return /^#\/[A-Za-z0-9_\-./%?&=#~+]*$/.test(link) ? link : null;
}

/** The page of the reports of a project (`null`: all projects, the overseer's), optionally one report. */
export function improvementsHref(projectId: string | null, report?: string | null): string {
  const base = projectId ? `#/projects/${encodeURIComponent(projectId)}/improvements` : "#/overseer/improvements";
  return report ? `${base}?report=${encodeURIComponent(report)}` : base;
}

const model = (m?: string | null, e?: string | null): string => `model: ${m ?? "default"}\neffort: ${e ?? "default"}`;
const json = (v: unknown): string => (typeof v === "string" ? v : JSON.stringify(v, null, 2));

/** What a change would replace and with what, as text for a diff; `before` is the value at submit. */
export function changeTexts(change: Change, captured: Captured): { label: string; before: string; after: string } {
  switch (change.kind) {
    case "role_extras":
      return { label: `extra instructions of role ${change.role}`, before: captured.kind === "role_extras" ? captured.extras : "", after: change.extras };
    case "role_model":
      return { label: `model of role ${change.role}`, before: captured.kind === "model" ? model(captured.model, captured.effort) : "", after: model(change.model, change.effort) };
    case "type_default":
      return { label: `project default for the ${change.type} type`, before: captured.kind === "model" ? model(captured.model, captured.effort) : "", after: model(change.model, change.effort) };
    case "prime_model":
      return { label: "Prime's model", before: captured.kind === "model" ? model(captured.model, captured.effort) : "", after: model(change.model, change.effort) };
    case "worker_context":
      return { label: "worker_context", before: captured.kind === "text" ? (captured.text ?? "") : "", after: change.text };
    case "pipeline": {
      const before = captured.kind === "pipeline" ? (captured.text ?? (captured.built_in ? `(the built-in ${change.name}: this project has no copy)` : "")) : "";
      return { label: `pipeline ${change.name}`, before, after: change.yaml };
    }
    case "setting":
      return { label: `setting ${change.field}`, before: captured.kind === "setting" ? json(captured.value) : "", after: json(change.value) };
    case "advice":
      return { label: "advice", before: "", after: change.text };
  }
}

export type DiffLine = { kind: "same" | "del" | "add"; text: string };

/** A line diff of two texts: common start and end are trimmed, the middle is matched by LCS when it is small. */
export function lineDiff(a: string, b: string): DiffLine[] {
  const x = a === "" ? [] : a.split("\n");
  const y = b === "" ? [] : b.split("\n");
  let s = 0;
  while (s < x.length && s < y.length && x[s] === y[s]) s++;
  let e = 0;
  while (e < x.length - s && e < y.length - s && x[x.length - 1 - e] === y[y.length - 1 - e]) e++;
  const mx = x.slice(s, x.length - e);
  const my = y.slice(s, y.length - e);
  const out: DiffLine[] = x.slice(0, s).map((text) => ({ kind: "same", text }));
  if (mx.length * my.length > 250_000) {
    out.push(...mx.map((text): DiffLine => ({ kind: "del", text })), ...my.map((text): DiffLine => ({ kind: "add", text })));
  } else {
    const n = mx.length;
    const m = my.length;
    const lcs: number[][] = Array.from({ length: n + 1 }, () => new Array<number>(m + 1).fill(0));
    for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) lcs[i][j] = mx[i] === my[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1]);
    let i = 0;
    let j = 0;
    while (i < n && j < m) {
      if (mx[i] === my[j]) {
        out.push({ kind: "same", text: mx[i] });
        i++;
        j++;
      } else if (lcs[i + 1][j] >= lcs[i][j + 1]) out.push({ kind: "del", text: mx[i++] });
      else out.push({ kind: "add", text: my[j++] });
    }
    while (i < n) out.push({ kind: "del", text: mx[i++] });
    while (j < m) out.push({ kind: "add", text: my[j++] });
  }
  out.push(...x.slice(x.length - e).map((text): DiffLine => ({ kind: "same", text })));
  return out;
}

/** The measurement card of an applied proposal: `before → after` with the sample sizes, or why there is none yet. */
export function measurementText(m: Proposal["measurement"]): string {
  if (!m) return "not measured yet";
  const s = m.summary ?? {};
  if (s.insufficient === true) return "insufficient data";
  const f = (v: unknown) => (typeof v === "number" ? String(Math.round(v * 100) / 100) : v === undefined ? "?" : String(v));
  const samples = s.before_n !== undefined || s.after_n !== undefined ? ` (n = ${f(s.before_n)} → ${f(s.after_n)})` : "";
  const verdict = typeof s.verdict === "string" ? ` — ${s.verdict}` : "";
  return `${f(s.before)} → ${f(s.after)}${samples}${verdict}`;
}

/** The headline of a report as `label: value` pairs (numbers rounded; nested values skipped). */
export function headlinePairs(h: Record<string, unknown> | null | undefined): [string, string][] {
  return Object.entries(h ?? {})
    .filter(([, v]) => typeof v === "number" || typeof v === "string")
    .map(([k, v]) => [k.replace(/_/g, " "), typeof v === "number" ? String(Math.round(v * 100) / 100) : v] as [string, string]);
}
