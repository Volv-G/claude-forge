// Pure helpers of the access-grants UI (docs/design/access-grants.md sections 7.7, 8 and 10): what is pending, active
// or ended, the header indicator, the helper's state, countdowns, the requester in words and the audit filter.
import type { Grant, GrantRecord, GrantRisk, GrantStatus, HelperStatus } from "../api/types";

/** A request that waits for the user's decision in the helper. */
export const isPending = (g: Grant): boolean => g.status === "requested";
/** Approved or applied: the access exists or is being put in place. */
export const isActive = (g: Grant): boolean => g.status === "approved" || g.status === "applied";
/** A revoked write grant whose cleanup needs an administrator (design 7.5). */
export const isCleanupIncomplete = (g: Grant): boolean => g.status === "cleanup_incomplete";
export const isEnded = (g: Grant): boolean => !isPending(g) && !isActive(g);

export interface GrantGroups {
  pending: Grant[];
  active: Grant[];
  incomplete: Grant[];
  /** Everything else, newest first. */
  recent: Grant[];
}

/** Split the listing (newest first, as the server sends it) into what the page shows in separate blocks. */
export function groupGrants(grants: Grant[]): GrantGroups {
  const out: GrantGroups = { pending: [], active: [], incomplete: [], recent: [] };
  for (const g of grants) {
    if (isPending(g)) out.pending.push(g);
    else if (isActive(g)) out.active.push(g);
    else {
      if (isCleanupIncomplete(g)) out.incomplete.push(g);
      out.recent.push(g);
    }
  }
  return out;
}

export interface Indicator {
  text: string;
  /** `warn`: something needs attention (a cleanup is incomplete); `active`: access exists. */
  tone: "active" | "warn";
  title: string;
}

/** The header indicator ("🛡 2 grants active · 1 cleanup incomplete"), or null when there is nothing to show. */
export function indicatorFor(grants: Grant[] | null | undefined): Indicator | null {
  if (!grants) return null;
  const { active, incomplete } = groupGrants(grants);
  const parts: string[] = [];
  if (active.length) parts.push(`${active.length} grant${active.length === 1 ? "" : "s"} active`);
  if (incomplete.length) parts.push(`${incomplete.length} cleanup incomplete`);
  if (!parts.length) return null;
  return {
    text: `🛡 ${parts.join(" · ")}`,
    tone: incomplete.length ? "warn" : "active",
    title: incomplete.length ? "Some access could not be cleaned up completely; an administrator has to finish it (see the helper)" : "Temporary file access agents were given on the desktop",
  };
}

/** Border colour class of a request card: orange for Elevated, red for Dangerous. */
export function riskClass(risk: GrantRisk): string {
  return risk === "dangerous" || risk === "forbidden" ? "risk-dangerous" : risk === "elevated" ? "risk-elevated" : "risk-normal";
}

/** The risk to show: the helper's (authoritative) when it reported one, else Forge's estimate. */
export function shownRisk(g: Grant): GrantRisk {
  return g.helper_risk ?? g.risk;
}

export function modeLabel(g: Pick<Grant, "access">): string {
  return g.access.kind === "fs_write" ? "read and write" : "read only";
}

/** The path to show: the helper's canonical one when it reported one. */
export function shownPath(g: Grant): string {
  return g.resolved_path ?? g.access.path;
}

export function scopeLabel(g: Pick<Grant, "scope">): string {
  return g.scope === "run" ? "until the run ends" : "timed";
}

/** The requester in words ("Prime of demo", "worker coder in run r-1 (node build)", "the user ann"). */
export function requesterText(r: Grant["requester"]): string {
  switch (r.kind) {
    case "prime":
      return r.project ? `Prime of ${r.project}` : "Prime";
    case "overseer":
      return "the overseer";
    case "user":
      return r.user ? `the user ${r.user}` : "a user";
    case "exec": {
      const who = r.role ?? r.worker ?? "an agent";
      const where = [r.run_id ? `run ${r.run_id}` : "", r.node ? `node ${r.node}` : ""].filter(Boolean).join(", ");
      return `${who}${where ? ` (${where})` : ""}${r.project ? ` of ${r.project}` : ""}`;
    }
  }
}

/** "1 h", "15 min", "90 s": a duration in seconds. */
export function durationText(s: number): string {
  if (s >= 3600 && s % 3600 === 0) return `${s / 3600} h`;
  if (s >= 60 && s < 3600 && s % 60 === 0) return `${s / 60} min`;
  if (s >= 3600) return `${Math.floor(s / 3600)} h ${Math.round((s % 3600) / 60)} min`;
  return `${s} s`;
}

/** `12m 05s`, `1h 02m`, `45s` (a countdown: rounds up to the second). */
function left(ms: number): string {
  const s = Math.ceil(ms / 1000);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(m / 60)}h ${String(m % 60).padStart(2, "0")}m`;
}

/** Time left until `iso`: "12m 05s", "expired" when it has passed, "–" without a time. */
export function countdown(iso: string | undefined, now: number = Date.now()): string {
  if (!iso) return "–";
  const ms = Date.parse(iso) - now;
  if (!isFinite(ms)) return "–";
  return ms <= 0 ? "expired" : left(ms);
}

const STATUS_TEXT: Record<GrantStatus, string> = {
  requested: "waiting for approval",
  auto_denied: "refused",
  withdrawn: "withdrawn",
  unanswered: "unanswered",
  denied: "denied",
  approved: "approved, applying",
  applied: "active",
  failed: "failed",
  revoked: "revoked",
  cleaned: "revoked, cleaned up",
  cleanup_incomplete: "revoked, cleanup incomplete",
};

export function statusText(g: Pick<Grant, "status" | "revoke_requested">): string {
  if (isActive(g as Grant) && g.revoke_requested) return "being revoked";
  return STATUS_TEXT[g.status] ?? g.status;
}

/** The helper stops being "connected" after this long without a verified poll (the server's rule). */
export const HELPER_STALE_MS = 30_000;

export type HelperKind = "unpaired" | "retiring" | "connected" | "silent" | "rejected";

/** Why Forge refused the helper's polls, in words (what to do is in `helperView`). */
const REJECTION_TEXT: Record<string, string> = {
  stale_key: "pairing key changed. In the helper's tray menu choose \"Pair again…\"",
  bad_signature: "its request was malformed or unsigned. Update or re-pair the helper (tray menu \"Pair again…\")",
  clock_skew: "the clocks of this computer and the helper differ too much. Check the time settings",
  replayed: "a request was repeated. If this persists, restart the helper",
};

export interface HelperView {
  kind: HelperKind;
  text: string;
}

/** The helper's state in words (design 7.7, 9.3). `now` and the poll time decide "silent" even if the server's flag is stale. */
export function helperView(h: HelperStatus | null | undefined, now: number = Date.now()): HelperView {
  if (!h || !h.paired) {
    return h?.retiring
      ? { kind: "retiring", text: "Unpaired; the helper is still removing the access that was granted." }
      : { kind: "unpaired", text: "Not paired: start the helper and pair with the code. Agents can't ask for file access until it is." };
  }
  const last = h.last_poll_at ? Date.parse(h.last_poll_at) : NaN;
  const fresh = h.connected && (!isFinite(last) || now - last < HELPER_STALE_MS * 2);
  if (fresh) return { kind: "connected", text: "The grant helper is connected." };
  const rej = h.last_rejected_at ? Date.parse(h.last_rejected_at) : NaN;
  if (isFinite(rej) && now - rej < HELPER_STALE_MS * 2) {
    const why = REJECTION_TEXT[h.last_rejected_reason ?? ""] ?? "Forge could not verify it. In the helper's tray menu choose \"Pair again…\"";
    return { kind: "rejected", text: `Helper seen but rejected ${agoText(rej, now)}: ${why}.` };
  }
  return { kind: "silent", text: "The grant helper has not polled for 30 s; is it running on the desktop?" };
}

/** What the request card says about approving: only the helper's desktop dialog approves (choice 1). */
export function approvalHint(h: HelperStatus | null | undefined, now: number = Date.now()): { text: string; canWait: boolean } {
  const v = helperView(h, now);
  if (v.kind === "connected") return { text: "Approve on the desktop of this computer (Forge grant helper).", canWait: true };
  return { text: `${v.text} The request can only be denied or left to expire.`, canWait: false };
}

/** Filter for the audit tab. */
export interface AuditFilter {
  project: string;
  path: string;
  outcome: string;
}

export interface AuditRow {
  record: GrantRecord;
  grant?: Grant;
  project?: string;
  path?: string;
  text: string;
}

/** What a record says, in one line. */
export function recordText(r: GrantRecord): string {
  const detail = r.detail ?? r.reason;
  switch (r.event) {
    case "requested":
      return "requested";
    case "auto_denied":
      return `refused without asking${detail ? `: ${detail}` : ""}`;
    case "withdrawn":
      return `withdrawn${detail ? `: ${detail}` : ""}`;
    case "unanswered":
      return "nobody answered in time";
    case "denied":
      return `denied by ${r.by ?? "the helper"}${detail ? `: ${detail}` : ""}`;
    case "approved":
      return `approved in the helper${r.duration_s ? ` for ${durationText(r.duration_s)}` : ""}`;
    case "applied":
      return `access in place${detail ? `: ${detail}` : ""}`;
    case "failed":
      return `failed${detail ? `: ${detail}` : ""}`;
    case "revoke_requested":
      return `revoke asked (${r.trigger ?? "?"}${r.by ? `, by ${r.by}` : ""})`;
    case "revoked":
      return `access removed (${r.trigger ?? "?"})`;
    case "cleaned":
      return `cleaned up${detail ? `: ${detail}` : ""}`;
    case "cleanup_incomplete":
      return `cleanup incomplete${detail ? `: ${detail}` : ""}`;
    case "still_accessible":
      return "still reachable through other permissions";
    case "denylist_cleared":
      return `auto-deny list cleared by ${r.by ?? "?"}${r.project ? ` for ${r.project}` : ""}`;
    default:
      return r.event;
  }
}

/** Join the records with their grants (path, project) and apply the filter; newest first. */
export function auditRows(records: GrantRecord[], grants: Grant[], f: AuditFilter): AuditRow[] {
  const byId = new Map(grants.map((g) => [g.id, g]));
  const proj = f.project.trim().toLowerCase();
  const path = f.path.trim().toLowerCase();
  const rows: AuditRow[] = [];
  for (const record of records) {
    const grant = record.id ? byId.get(record.id) : undefined;
    const row: AuditRow = {
      record,
      grant,
      project: grant?.requester.project ?? record.project ?? undefined,
      path: grant ? shownPath(grant) : undefined,
      text: recordText(record),
    };
    if (f.outcome && record.event !== f.outcome) continue;
    if (proj && !(row.project ?? "").toLowerCase().includes(proj)) continue;
    if (path && !(row.path ?? "").toLowerCase().includes(path)) continue;
    rows.push(row);
  }
  return rows.reverse();
}

/** The events that appear in the outcome filter, in lifecycle order. */
export const AUDIT_EVENTS = [
  "requested",
  "auto_denied",
  "withdrawn",
  "unanswered",
  "denied",
  "approved",
  "applied",
  "failed",
  "revoke_requested",
  "revoked",
  "cleaned",
  "cleanup_incomplete",
  "still_accessible",
  "denylist_cleared",
] as const;

/** A pairing key as it is shown once: groups of 8 so it can be read and pasted. */
export function groupKey(key: string): string {
  return key.replace(/\s+/g, "").replace(/(.{8})(?=.)/g, "$1 ");
}

/** The installed copy's fixed file name. */
export const HELPER_EXE = "forge-grant-helper.exe";
/** The release asset's file name pattern: the version is part of the name. */
export const HELPER_ASSET_GLOB = "forge-grant-helper-*.exe";
/** The release asset of a version. */
export const helperAssetName = (version: string): string => `forge-grant-helper-${version}.exe`;
const TAG_PREFIX = "grant-helper-v";

/** `GET /api/grant-helper/release`: the newest grant-helper release as the server resolved it (or the stable-name fallback). */
export interface HelperRelease {
  repo: string;
  resolved: boolean;
  version: string | null;
  download_url: string;
  sums_url: string;
  release_page: string;
}

export interface HelperInstallInfo {
  /** `owner/repo` on GitHub, when the repository is there (the attestation check needs it). */
  repo: string | null;
  /** The release page a person opens. */
  releasePage: string;
  /** The direct link to the .exe (needs a known version; else the release page): Forge serves no binary, the download comes from GitHub. */
  downloadUrl: string;
  /** `forge-grant-helper-<version>.exe`, null when the version is not known to this build. */
  assetName: string | null;
  /** The release's SHA256SUMS file. */
  sumsUrl: string;
  /** The expected SHA256 of that version, when it is known to this build of the UI. */
  sha256: string | null;
  version: string | null;
  /** One PowerShell line, run as the normal user (not elevated): download, check the hash if known, install. */
  installCommand: string;
  /** The optional check of the build provenance (GitHub CLI); null when the repository is not on GitHub. */
  verifyCommand: string | null;
}

/** `owner/repo` of a github.com repository URL (`git+https://github.com/o/r.git`, `https://github.com/o/r/`...). */
export function repoSlug(url: string): string | null {
  const m = /^(?:git\+)?https:\/\/github\.com\/([A-Za-z0-9_.-]+)\/([A-Za-z0-9_.-]+?)(?:\.git)?(?:\/.*)?$/.exec(url.trim());
  return m ? `${m[1]}/${m[2]}` : null;
}

const psQuote = (s: string): string => `'${s.replace(/'/g, "''")}'`;

/**
 * Where to download the grant helper and what to type. `releasesUrl` (an https `.../releases` URL) overrides what is
 * derived from `repositoryUrl`; `version` and `sha256` pin the release the checksum belongs to (otherwise: the latest).
 * Nothing here is served by Forge.
 */
export function helperInstallInfo(opts: { repositoryUrl: string; releasesUrl?: string; version?: string; sha256?: string; release?: HelperRelease | null }): HelperInstallInfo {
  const slug = repoSlug(opts.repositoryUrl);
  const custom = opts.releasesUrl?.trim().replace(/\/+$/, "");
  const base = custom && /^https:\/\//.test(custom) ? custom : slug ? `https://github.com/${slug}/releases` : `${opts.repositoryUrl.replace(/^git\+/, "").replace(/\.git$/, "").replace(/\/+$/, "")}/releases`;
  const pinned = opts.version?.trim() && /^[0-9][0-9A-Za-z.+-]*$/.test(opts.version.trim()) ? opts.version.trim() : null;
  // The newest release as Forge's server resolved it from the GitHub API (only when this build pins no version).
  const known = !pinned && opts.release?.resolved && opts.release.version && /^[0-9][0-9A-Za-z.+-]*$/.test(opts.release.version) ? opts.release.version : null;
  const version = pinned ?? known;
  const sha256 = pinned && opts.sha256?.trim() && /^[0-9a-f]{64}$/i.test(opts.sha256.trim()) ? opts.sha256.trim().toLowerCase() : null;
  const tag = version ? `${TAG_PREFIX}${version}` : null;
  const releasePage = tag ? `${base}/tag/${tag}` : `${base}/latest`;
  const dir = tag ? `${base}/download/${tag}` : `${base}/latest/download`;
  const sumsUrl = `${dir}/SHA256SUMS`;
  // The release asset carries its version (forge-grant-helper-<version>.exe), so a direct link needs a known version;
  // the installed copy keeps the fixed name HELPER_EXE. Without a known version the stable asset name of the latest
  // release is the fallback (the workflow uploads the same binary under both names).
  const stable = !version && opts.release && !opts.release.resolved;
  const assetName = version ? helperAssetName(version) : stable ? HELPER_EXE : null;
  const downloadUrl = assetName ? `${dir}/${assetName}` : releasePage;
  const folder = `$d = "$env:LOCALAPPDATA\\ClaudeForgeGrantHelper\\download"`;
  const mkdir = `New-Item -ItemType Directory -Force $d | Out-Null`;
  let parts: string[];
  let verifyCommand: string | null;
  if (assetName) {
    const file = `"$d\\${assetName}"`;
    // Fail clearly: stop on HTTP errors, and never run a file that is not a Windows executable (GitHub answers a missing
    // file with an HTML page that Invoke-WebRequest would happily save).
    parts = [
      `$ErrorActionPreference = 'Stop'`,
      folder,
      mkdir,
      `Invoke-WebRequest -Uri ${psQuote(downloadUrl)} -OutFile ${file} -ErrorAction Stop`,
      `$b = [IO.File]::ReadAllBytes(${file}); if ($b.Length -lt 4096 -or $b[0] -ne 0x4D -or $b[1] -ne 0x5A) { throw 'The download is not a Windows executable' }`,
    ];
    if (sha256) parts.push(`if ((Get-FileHash -Algorithm SHA256 ${file}).Hash -ne ${psQuote(sha256.toUpperCase())}) { throw 'SHA256 does not match' }`);
    parts.push(`& ${file} install`);
    verifyCommand = slug ? `gh attestation verify "$env:LOCALAPPDATA\\ClaudeForgeGrantHelper\\download\\${assetName}" -R ${slug}` : null;
  } else if (slug) {
    // Latest release: its version (and so the file name) is not known here, the GitHub CLI finds the file.
    const latest = `(Get-ChildItem "$d\\${HELPER_ASSET_GLOB}" | Sort-Object LastWriteTime | Select-Object -Last 1).FullName`;
    parts = [folder, mkdir, `Remove-Item "$d\\${HELPER_ASSET_GLOB}"`, `gh release download --repo ${slug} --pattern '${HELPER_ASSET_GLOB}' --dir $d`, `$f = ${latest}`, `& $f install`];
    verifyCommand = `gh attestation verify (Get-ChildItem "$env:LOCALAPPDATA\\ClaudeForgeGrantHelper\\download\\${HELPER_ASSET_GLOB}").FullName -R ${slug}`;
  } else {
    parts = [`# Download ${HELPER_ASSET_GLOB.replace("*", "<version>")} from ${releasePage}, then double-click it`];
    verifyCommand = null;
  }
  return { repo: slug, releasePage, downloadUrl, assetName, sumsUrl, sha256, version, installCommand: parts.join("; "), verifyCommand };
}

/** A pairing code as shown (`ABCD-2345`) and in its canonical form (upper case, no spaces or dashes); `null` if it is not a code. */
export function pairingCode(raw: string): { canonical: string; display: string } | null {
  const c = raw.replace(/[\s-]+/g, "").toUpperCase();
  if (!/^[ABCDEFGHJKMNPQRSTUVWXYZ23456789]{8}$/.test(c)) return null;
  return { canonical: c, display: `${c.slice(0, 4)}-${c.slice(4)}` };
}

/** The pairing secret from the link the helper opened: 64 hex digits, else `null`. */
export function pairingSecret(raw: string): string | null {
  return /^[0-9a-f]{64}$/i.test(raw.trim()) ? raw.trim().toLowerCase() : null;
}

/** "30s ago" / "5m ago" (kept here: `format.ts` pulls in React, which the pure util tests avoid). */
function agoText(at: number, now: number): string {
  const s = Math.max(0, Math.floor((now - at) / 1000));
  return s < 60 ? `${s}s ago` : `${Math.floor(s / 60)}m ago`;
}
