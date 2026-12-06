/** The pipeline library page: scope badges, markers, filters and the actions an entry offers. */
import type { BuiltinComparison, EffectiveCommand, LibraryEntry, LibraryKind, LibraryScope, SharedOwner } from "../api/types/library";

export const SCOPE_LABEL: Record<LibraryScope, string> = { project: "project", shared: "shared", library: "library", builtin: "built-in" };

/** The scope badge: `project`, `shared v3`, `library`, `built-in`; `tone` picks the colour. */
export function scopeBadge(e: Pick<LibraryEntry, "scope" | "version">): { label: string; tone: LibraryScope } {
  const label = e.scope === "shared" && e.version !== undefined ? `shared v${e.version}` : SCOPE_LABEL[e.scope];
  return { label, tone: e.scope };
}

/** A shared entry's version state: `pinned v2` (the project pins it) or `latest`. */
export function sharedTag(e: Pick<LibraryEntry, "scope" | "version" | "latest" | "pinned">): string | null {
  if (e.scope !== "shared") return null;
  if (e.pinned !== undefined) return `pinned v${e.pinned}`;
  return e.version !== undefined && e.version === e.latest ? "latest" : null;
}

export function ownerText(o: SharedOwner | undefined): string {
  if (o === undefined) return "";
  return o === "forge" ? "forge" : `project ${o.project}`;
}

/** The markers of an entry within the whole list: "effective", "shadowed by project", "shadows built-in". */
export function entryMarkers(e: LibraryEntry, all: LibraryEntry[]): string[] {
  if (!e.effective) return e.shadowed_by ? [`shadowed by ${SCOPE_LABEL[e.shadowed_by]}`] : [];
  const hidden = all.filter((o) => o.name === e.name && o.canonical !== e.canonical && o.shadowed_by === e.scope).map((o) => SCOPE_LABEL[o.scope]);
  const uniq = [...new Set(hidden)];
  return uniq.length ? ["effective", `shadows ${uniq.join("/")}`] : ["effective"];
}

/** How a project copy compares to the built-in, as a badge text. */
export function comparisonText(c: BuiltinComparison | undefined): string | null {
  if (!c) return null;
  switch (c.status) {
    case "same":
      return "same as built-in";
    case "defaults_only":
      return "only input defaults differ";
    case "modified":
      return "modified";
  }
}

export interface LibraryFilter {
  scope: LibraryScope | "all";
  kind: LibraryKind | "all";
  /** Matches name and description (case-insensitive). */
  text: string;
}

export function filterEntries(all: LibraryEntry[], f: LibraryFilter): LibraryEntry[] {
  const q = f.text.trim().toLowerCase();
  return all.filter(
    (e) =>
      (f.scope === "all" || e.scope === f.scope) &&
      (f.kind === "all" || e.kind === f.kind) &&
      (q === "" || e.name.toLowerCase().includes(q) || (e.description ?? "").toLowerCase().includes(q)),
  );
}

export type LibraryAction = "publish" | "copy" | "diff_builtin" | "pin" | "follow_latest" | "versions";

/**
 * The actions an entry offers. Writes (publish, copy, pin) are admin-only; copy and pin need
 * a project's view. Diffs and versions are for everyone.
 */
export function entryActions(e: LibraryEntry, all: LibraryEntry[], ctx: { admin: boolean; projectId: string | null }): LibraryAction[] {
  const out: LibraryAction[] = [];
  // A shared name whose versions are all deleted: only its (empty) version list, to purge it.
  if (e.scope === "shared" && e.version === undefined && e.problems.length === 0) return ["versions"];
  if (ctx.admin && e.scope === "project" && e.kind === "pipeline") out.push("publish");
  if (ctx.admin && ctx.projectId && e.scope !== "project" && e.kind === "pipeline") out.push("copy");
  if (e.scope !== "builtin" && all.some((o) => o.scope === "builtin" && o.name === e.name)) out.push("diff_builtin");
  if (e.scope === "shared") {
    out.push("versions");
    if (ctx.admin && ctx.projectId) out.push(e.pinned !== undefined ? "follow_latest" : "pin");
  }
  return out;
}

/** The other entries of the same name (to diff against), in lookup order. */
export function sameName(e: LibraryEntry, all: LibraryEntry[]): LibraryEntry[] {
  return all.filter((o) => o.name === e.name && o.canonical !== e.canonical);
}

/** A run's `pipeline_source` as a short label: `project copy`, `shared v3`, `library`, `built-in`. */
export function sourceText(source: string | undefined): string | null {
  if (!source) return null;
  const m = source.match(/^(project|shared|library|builtin)\/[^@]+(?:@(\d+))?$/);
  if (!m) return null;
  if (m[1] === "shared") return m[2] ? `shared v${m[2]}` : "shared";
  return m[1] === "project" ? "project copy" : SCOPE_LABEL[m[1] as LibraryScope];
}

/** The source badge of an effective toolchain command: `setting`, `detected · cargo`, `none`. */
export function toolchainSourceText(c: Pick<EffectiveCommand, "source">, ecosystem: string | null): string {
  if (c.source === "detected") return ecosystem ? `detected · ${ecosystem}` : "detected";
  return c.source;
}
