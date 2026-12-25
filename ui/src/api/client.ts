import type { Activity } from "../util/activity";
import type { HelperRelease } from "../util/grants";
import type {
  AppInstance,
  ShotMeta,
  ImprovementReport,
  ProposalAction,
  Proposal,
  ReportSummary,
  AgentActivity,
  Backlog,
  BacklogChange,
  BacklogItemAction,
  BacklogItemInput,
  BacklogItemPatch,
  BacklogLogLine,
  BacklogOutcome,
  BacklogSummary,
  PinScope,
  PinView,
  ChatEvent,
  ChatSnapshot,
  ChatStatus,
  CreateProjectRequest,
  OverseerCard,
  OverseerSnapshot,
  Diagnostic,
  LibraryEntry,
  Published,
  SharedMeta,
  ToolchainInfo,
  EventEnvelope,
  ForgeEvent,
  KnowledgeHit,
  KnowledgeNote,
  KnowledgeStatus,
  PageAttachment,
  PageDetail,
  PageLimits,
  PageSummary,
  SessionList,
  Health,
  LogEntry,
  PipelineDetail,
  PipelineListItem,
  Question,
  QuestionAnswer,
  Project,
  ProjectDetail,
  WorkspaceChangeResult,
  ProjectSummary,
  DecisionReply,
  ResolvedPolicy,
  ReviewDecision,
  ReviewDetail,
  ReviewPolicy,
  Run,
  RunDetail,
  RunSummary,
  Snapshot,
  Trigger,
  TriggerHistoryEntry,
  TriggerInput,
  TriggerOutcome,
  Me,
  Role,
  ApiTokenInfo,
  AttachmentItem,
  AttachmentList,
  CreatedApiToken,
  VscodeExtensionInfo,
  HoldView,
  SpeechSettings,
  SpeechSettingsPatch,
  SpeechStatus,
  Transcript,
  GrantList,
  Grant,
  GrantRecord,
  HelperStatus,
  DenyEntry,
  PairingKey,
  StartRunRequest,
  UserInfo,
  ValidateResponse,
  ModelsInfo,
  ProjectModels,
  Worker,
  WorkerType,
  WorktreeInfo,
} from "./types";
import { plainErrorMessage } from "../util/httpError.ts";

export class ApiError extends Error {
  status: number;
  diagnostics: Diagnostic[];
  /** A machine-readable reason some errors carry (`not_open`, `tree_changed_no_budget`, ...). */
  code?: string;
  constructor(status: number, message: string, diagnostics: Diagnostic[] = [], code?: string) {
    super(message);
    this.status = status;
    this.diagnostics = diagnostics;
    this.code = code;
  }
}

/** Dev-only fixture mode: open the UI with `?mock=1` to render a canned run. */
export const MOCK = import.meta.env?.DEV && typeof window !== "undefined" && new URLSearchParams(window.location.search).has("mock");

async function mock() {
  return import("../mock/fixture");
}

/**
 * Called when an authenticated endpoint answers 401 (session expired, user
 * disabled, ...). The app uses it to drop back to the login page.
 */
let onUnauthorized: (() => void) | null = null;
export function setUnauthorizedHandler(fn: (() => void) | null) {
  onUnauthorized = fn;
}

/**
 * API paths are relative (`api/...`) so the UI works under any URL prefix,
 * e.g. when IIS hosts it at https://host/forge/.
 */
async function request<T>(method: string, path: string, body?: unknown, signal?: AbortSignal, keepalive = false): Promise<T> {
  if (MOCK) return (await mock()).mockRequest<T>(method, path, body);
  const headers: Record<string, string> = { "X-Forge-Request": "1" };
  // Files (a session transcript, a pasted image) are sent as they are, with their own
  // type; anything else as JSON.
  const raw = body instanceof Blob;
  if (body !== undefined) headers["content-type"] = raw ? body.type || "application/x-ndjson" : "application/json";
  const res = await fetch(path, {
    method,
    headers,
    credentials: "same-origin",
    body: body === undefined ? undefined : raw ? body : JSON.stringify(body),
    signal,
    ...(keepalive ? { keepalive: true } : {}),
  });
  const text = await res.text();
  let data: unknown = undefined;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = text;
    }
  }
  if (!res.ok) {
    const obj = (data && typeof data === "object" ? data : {}) as { error?: string; diagnostics?: Diagnostic[]; code?: string };
    const msg = obj.error ?? plainErrorMessage(res.status, res.statusText, typeof data === "string" ? data : "");
    // Login failures are 401s too, but those are handled by the login form.
    if (res.status === 401 && !path.startsWith("api/auth/")) onUnauthorized?.();
    throw new ApiError(res.status, msg, obj.diagnostics ?? [], typeof obj.code === "string" ? obj.code : undefined);
  }
  return data as T;
}

/** The REST path of a scope's pins. */
const pinsPath = (scope: PinScope) => (scope === "overseer" ? "api/overseer/pins" : `api/projects/${enc(scope.project)}/pins`);

const enc = encodeURIComponent;

/** `?a=b&c=d` from the set values of `q`, or an empty string. */
const query = (q: Record<string, string | undefined>) => {
  const qs = new URLSearchParams(Object.entries(q).filter(([, v]) => v) as [string, string][]).toString();
  return qs ? `?${qs}` : "";
};

const improvementsPath = (project: string | null) => (project ? `api/projects/${enc(project)}/improvements` : "api/overseer/improvements");
const backlogPath = (project: string, id: string) => `api/projects/${enc(project)}/backlogs/${enc(id)}`;

export const api = {
  me: () => request<Me>("GET", "api/auth/me"),
  login: (username: string, password: string) =>
    request<{ user: { username: string; role: Role } }>("POST", "api/auth/login", { username, password }),
  logout: () => request<{ ok: boolean }>("POST", "api/auth/logout"),
  changePassword: (current: string, next: string) =>
    request<{ ok: boolean }>("POST", "api/auth/password", { current, new: next }),
  /** Own personal API tokens. */
  listTokens: () => request<{ tokens: ApiTokenInfo[] }>("GET", "api/auth/tokens"),
  /** `expiresDays`: 30, 90, 365 or null (never). */
  createToken: (name: string, expiresDays: number | null) =>
    request<CreatedApiToken>("POST", "api/auth/tokens", expiresDays === null ? { name } : { name, expires_days: expiresDays }),
  revokeToken: (id: string) => request<{ ok: boolean }>("DELETE", `api/auth/tokens/${enc(id)}`),
  /** The VS Code extension this Forge ships (download: `GET api/vscode/forge-vscode.vsix`). */
  vscodeExtension: () => request<VscodeExtensionInfo>("GET", "api/vscode"),
  users: () => request<UserInfo[]>("GET", "api/users"),
  addUser: (username: string, password: string, role: Role) =>
    request<UserInfo>("POST", "api/users", { username, password, role }),
  updateUser: (username: string, patch: { role?: Role; password?: string; disabled?: boolean }) =>
    request<UserInfo>("PATCH", `api/users/${enc(username)}`, patch),
  deleteUser: (username: string) => request<{ ok: boolean }>("DELETE", `api/users/${enc(username)}`),
  health: () => request<Health>("GET", "api/health"),
  /** The Forge-wide Claude usage hold. */
  usageHold: () => request<HoldView>("GET", "api/usage-hold"),
  /** "Resume now" (prime role): the hold lapses; the next agent session checks the limit. */
  resumeUsage: () => request<HoldView>("POST", "api/usage-hold/resume", {}),
  /** "Pause agents until" (prime role): a manual hold. */
  pauseAgents: (until: string, note?: string) => request<HoldView>("PUT", "api/usage-hold", note ? { until, note } : { until }),
  /** Local speech-to-text (docs/design/page-speech-local.md): the engine's status (no paths). */
  speechStatus: () => request<SpeechStatus>("GET", "api/speech"),
  /** One clip (16 kHz mono 16-bit WAV) to text on this machine. The audio is never stored. */
  transcribe: (wav: Blob, lang: string | undefined, signal?: AbortSignal) => request<Transcript>("POST", `api/speech/transcribe${query({ lang })}`, wav, signal),
  /** Admin: the speech settings. */
  speechSettings: () => request<SpeechSettings>("GET", "api/speech/settings"),
  updateSpeechSettings: (patch: SpeechSettingsPatch) => request<SpeechSettings>("PUT", "api/speech/settings", patch),
  downloadSpeechModel: (name: string) => request<{ ok: boolean }>("POST", `api/speech/models/${enc(name)}/download`, {}),
  deleteSpeechModel: (name: string) => request<{ ok: boolean }>("DELETE", `api/speech/models/${enc(name)}`),
  /** Access grants (docs/design/access-grants.md). There is no approve call: the decision happens in the helper's dialog. */
  grants: (q: { status?: string; project?: string } = {}) => request<GrantList>("GET", `api/grants${query(q)}`),
  grantAudit: (q: { project?: string; since?: string } = {}) => request<{ records: GrantRecord[] }>("GET", `api/grants/audit${query(q)}`),
  denyGrant: (id: string) => request<Grant>("POST", `api/grants/${enc(id)}/deny`, {}),
  revokeGrant: (id: string) => request<Grant>("POST", `api/grants/${enc(id)}/revoke`, {}),
  clearGrantDenylist: (project?: string) => request<{ cleared: boolean; denylist: DenyEntry[] }>("POST", "api/grants/denylist/clear", project ? { project } : {}),
  grantHelper: () => request<HelperStatus>("GET", "api/grant-helper"),
  grantHelperRelease: () => request<HelperRelease>("GET", "api/grant-helper/release"),
  pairGrantHelper: () => request<PairingKey>("POST", "api/grant-helper/pairing", {}),
  unpairGrantHelper: () => request<{ unpaired: boolean; revoking: number }>("DELETE", "api/grant-helper/pairing"),
  confirmGrantPairing: (code: string, secret: string) => request<{ confirmed: boolean }>("POST", "api/grant-helper/pair/confirm", { code, secret }),
  pipelines: () => request<PipelineListItem[]>("GET", "api/pipelines"),
  pipeline: (name: string) => request<PipelineDetail>("GET", `api/pipelines/${enc(name)}`),
  validate: (yaml: string) => request<ValidateResponse>("POST", "api/validate", { yaml }),
  /** Top-level runs; `withSubRuns`: sub-runs too (`top_level=false`). */
  runs: (withSubRuns = false) => request<RunSummary[]>("GET", withSubRuns ? "api/runs?top_level=false" : "api/runs"),
  /** The run plus its computed review policy, `has_review_step` and `root_run`. */
  run: (id: string) => request<RunDetail>("GET", `api/runs/${enc(id)}`),
  /** The run family's human review policy (set on its root run); null inherits. */
  setRunReviewPolicy: (id: string, policy: ReviewPolicy | null) =>
    request<{ run: RunSummary; review_policy: ResolvedPolicy }>("PUT", `api/runs/${enc(id)}/review-policy`, { policy }),
  review: (project: string, rid: string) => request<ReviewDetail>("GET", `api/projects/${enc(project)}/reviews/${enc(rid)}`),
  decideReview: (project: string, rid: string, decision: ReviewDecision, message?: string) =>
    request<DecisionReply>("POST", `api/projects/${enc(project)}/reviews/${enc(rid)}/decision`, { decision, ...(message ? { message } : {}), via: "web" }),
  startRun: (req: StartRunRequest) => request<Run>("POST", "api/runs", req),
  cancelRun: (id: string) => request<RunSummary>("POST", `api/runs/${enc(id)}/cancel`),
  pauseRun: (id: string) => request<RunSummary>("POST", `api/runs/${enc(id)}/pause`),
  resumeRun: (id: string) => request<RunSummary>("POST", `api/runs/${enc(id)}/resume`),
  cancelExecution: (id: string, executionId: string) =>
    request<{ ok: boolean }>("POST", `api/runs/${enc(id)}/executions/cancel`, { execution_id: executionId }),
  sendMessage: (id: string, executionId: string, text: string) =>
    request<{ ok: boolean }>("POST", `api/runs/${enc(id)}/executions/message`, { execution_id: executionId, text }),
  logs: (id: string, executionId: string) =>
    request<{ entries: LogEntry[] }>("GET", `api/runs/${enc(id)}/logs?execution_id=${enc(executionId)}`),

  projects: () => request<ProjectSummary[]>("GET", "api/projects"),
  project: (id: string) => request<ProjectDetail>("GET", `api/projects/${enc(id)}`),
  createProject: (req: CreateProjectRequest) => request<Project>("POST", "api/projects", req),
  updateProject: (
    id: string,
    patch: {
      name?: string;
      description?: string;
      /** "" = default. */
      prime_model?: string;
      prime_effort?: string;
      /** type_defaults entries are merged (null removes one); allowed replaces the list. */
      models?: { type_defaults?: Record<string, { model?: string; effort?: string } | null>; selection?: ProjectModels["selection"]; allowed?: string[] };
      archived?: boolean;
      prime_can_edit?: boolean;
      worktree_env?: Record<string, string>;
      worktree_cleanup?: string[];
      /** "" clears (the default: never). */
      human_review?: ReviewPolicy | "";
      /** Admin only: attachment limits and type lists (only the given fields change). */
      attachments?: Partial<import("../util/attachments").AttachmentLimits>;
    },
  ) =>
    request<Project>("PATCH", `api/projects/${enc(id)}`, patch),
  /** Change the workspace folder: `dry_run` only checks; the confirmations are sent on the second call. */
  setWorkspace: (id: string, body: { workspace: string; dry_run?: boolean; abandon_worktrees?: boolean; allow_shared?: boolean }) =>
    request<WorkspaceChangeResult>("PUT", `api/projects/${enc(id)}/workspace`, body),
  /** Upload a Claude Code transcript (.jsonl) for Prime to continue. */
  importPrimeSession: (id: string, file: Blob) =>
    request<{ ok: boolean; session_id: string }>("POST", `api/projects/${enc(id)}/prime/session`, file),
  listSessions: (q: string, limit = 20) => request<SessionList>("GET", `api/sessions?q=${enc(q)}&limit=${limit}`),
  /** Attach a session the server can read itself (by id), no upload. */
  importPrimeSessionById: (id: string, sessionId: string) =>
    request<{ ok: boolean; session_id: string }>("POST", `api/projects/${enc(id)}/prime/session?session=${enc(sessionId)}`),
  deleteProject: (id: string) => request<{ ok: boolean }>("DELETE", `api/projects/${enc(id)}`),
  pins: (scope: PinScope, q?: { label?: string; kind?: string }) => {
    const qs = new URLSearchParams();
    if (q?.label) qs.set("label", q.label);
    if (q?.kind) qs.set("kind", q.kind);
    return request<{ pins: PinView[] }>("GET", `${pinsPath(scope)}${qs.size ? `?${qs}` : ""}`);
  },
  /** Pin by ref (a URL, a Forge link, `run:<id>` ...). `created` is false when it was pinned already. */
  pin: async (scope: PinScope, body: { ref: string; title?: string; note?: string; labels?: string[]; position?: number }) =>
    request<PinView>("POST", pinsPath(scope), body),
  updatePin: (scope: PinScope, id: string, body: { title?: string; note?: string; labels?: string[]; position?: number }) =>
    request<PinView>("PATCH", `${pinsPath(scope)}/${enc(id)}`, body),
  /** Ask GitHub (through gh on the server) for a pin's title and state; at most once per 10 minutes per pin. */
  refreshPin: (scope: PinScope, id: string) => request<PinView>("POST", `${pinsPath(scope)}/${enc(id)}/refresh`, {}),

  backlogs: (project: string) => request<BacklogSummary[]>("GET", `api/projects/${enc(project)}/backlogs`),
  backlog: (project: string, id: string) => request<Backlog>("GET", `${backlogPath(project, id)}`),
  createBacklog: (project: string, body: { id?: string; title: string; brief?: string; settings?: Record<string, unknown> }) =>
    request<Backlog>("POST", `api/projects/${enc(project)}/backlogs`, body),
  /** Title, brief, settings and the state (`active`, `paused`, `stopped`). */
  patchBacklog: (project: string, id: string, body: { title?: string; brief?: string; settings?: Record<string, unknown>; state?: string; expected_rev?: number }) =>
    request<Backlog>("PATCH", backlogPath(project, id), body),
  deleteBacklog: (project: string, id: string) => request<{ deleted: string }>("DELETE", backlogPath(project, id)),
  addBacklogItems: (project: string, id: string, items: BacklogItemInput[], expectedRev?: number) =>
    request<BacklogOutcome>("POST", `${backlogPath(project, id)}/items`, { items, expected_rev: expectedRev }),
  editBacklogItem: (project: string, id: string, item: string, patch: BacklogItemPatch, expectedRev?: number) =>
    request<BacklogOutcome>("PATCH", `${backlogPath(project, id)}/items/${enc(item)}`, { ...patch, expected_rev: expectedRev }),
  removeBacklogItem: (project: string, id: string, item: string, force = false) =>
    request<BacklogOutcome>("DELETE", `${backlogPath(project, id)}/items/${enc(item)}${force ? "?force=true" : ""}`),
  backlogItemAction: (project: string, id: string, item: string, action: BacklogItemAction) =>
    request<BacklogOutcome>("POST", `${backlogPath(project, id)}/items/${enc(item)}/${action}`, {}),
  reorderBacklog: (project: string, id: string, order: string[], expectedRev?: number) =>
    request<BacklogOutcome>("POST", `${backlogPath(project, id)}/reorder`, { order, expected_rev: expectedRev }),
  backlogLog: (project: string, id: string, limit = 200) => request<BacklogLogLine[]>("GET", `${backlogPath(project, id)}/log?limit=${limit}`),
  unpin: (scope: PinScope, id: string) => request<{ ok: boolean }>("DELETE", `${pinsPath(scope)}/${enc(id)}`),
  pages: (id: string) => request<{ pages: PageSummary[] }>("GET", `api/projects/${enc(id)}/pages`),
  page: (id: string, page: string) => request<PageDetail>("GET", `api/projects/${enc(id)}/pages/${enc(page)}`),
  pageVersion: (id: string, page: string, v: number) =>
    request<{ version: number; source: string }>("GET", `api/projects/${enc(id)}/pages/${enc(page)}/versions/${v}`),
  pageRollback: (id: string, page: string, version: number) =>
    request<PageDetail>("POST", `api/projects/${enc(id)}/pages/${enc(page)}/rollback`, { version }),
  pageRegenerate: (id: string, page: string) => request<PageDetail>("POST", `api/projects/${enc(id)}/pages/${enc(page)}/share/regenerate`, {}),
  pageRename: (id: string, page: string, title: string) => request<PageDetail>("PATCH", `api/projects/${enc(id)}/pages/${enc(page)}`, { title }),
  pageDelete:(id: string, page: string) => request<{ ok: boolean; removed_files?: number; warning?: string }>("DELETE", `api/projects/${enc(id)}/pages/${enc(page)}`),
  /** Upload a file through a page (raw bytes): the page may attach it to the events it sends. */
  uploadPageAttachment: (id: string, page: string, file: Blob, name: string) =>
    request<{ file: PageAttachment; limits: PageLimits }>("POST", `api/projects/${enc(id)}/pages/${enc(page)}/attachments?name=${enc(name)}`, new Blob([file], { type: "application/octet-stream" })),
  /** Delete a file of a page. A file an agent already received needs `force`. */
  deletePageAttachment: (id: string, page: string, att: string, force = false) =>
    request<{ ok: boolean; limits: PageLimits }>("DELETE", `api/projects/${enc(id)}/pages/${enc(page)}/attachments/${enc(att)}${force ? "?force=1" : ""}`),
  /** Patch a page's shared state (operator role): the ops of `patch_page_state`, atomic. `keepalive`: a best-effort save while the tab closes (body under 64 KB). */
  patchPageState: (id: string, page: string, ops: { op: string; path?: string; value?: unknown }[], keepalive = false) =>
    request<unknown>("PATCH", `api/projects/${enc(id)}/pages/${enc(page)}/state`, { ops }, undefined, keepalive),
  pageEvents: (id: string, page: string) => request<{ events: ForgeEvent[] }>("GET", `api/projects/${enc(id)}/pages/${enc(page)}/events`),
  projectPipeline: (id: string, name: string) =>
    request<PipelineDetail>("GET", `api/projects/${enc(id)}/pipelines/${enc(name)}`),
  /** Save a project copy (admin): "copy to project". */
  saveProjectPipeline: (id: string, name: string, yaml: string) =>
    request<{ saved: string; warnings: Diagnostic[] }>("PUT", `api/projects/${enc(id)}/pipelines/${enc(name)}`, { yaml }),
  deleteProjectPipeline: (id: string, name: string) => request<{ deleted: string }>("DELETE", `api/projects/${enc(id)}/pipelines/${enc(name)}`),
  /** Every library entry; with `project`, as that project sees it. */
  library: (project: string | null) => request<{ pipelines: LibraryEntry[] }>("GET", project ? `api/library?project=${enc(project)}` : "api/library"),
  sharedMeta: (name: string) => request<SharedMeta>("GET", `api/library/shared/${enc(name)}`),
  sharedVersion: (name: string, version: number) => request<PipelineDetail>("GET", `api/library/shared/${enc(name)}/${version}`),
  /** Publish a new shared version (admin). */
  publishShared: (name: string, body: { yaml: string; notes?: string; shadow?: boolean; owner?: string }) =>
    request<Published>("POST", `api/library/shared/${enc(name)}`, body),
  deleteShared: (name: string, version: number | null, opts: { force?: boolean; purge?: boolean } = {}) => {
    const q = new URLSearchParams();
    if (opts.force) q.set("force", "true");
    if (opts.purge) q.set("purge", "true");
    const qs = q.toString() ? `?${q}` : "";
    return request<{ versions: number[]; purged: boolean; mentioned_by: string[] }>("DELETE", `api/library/shared/${enc(name)}${version === null ? "" : `/${version}`}${qs}`);
  },
  /** The project's toolchain: settings, detection and the effective commands (main workspace). */
  toolchain: (project: string) => request<ToolchainInfo>("GET", `api/projects/${enc(project)}/toolchain`),
  /** Throwaway app instances of a project (docs/screenshots.md). */
  appInstances: (project: string) => request<{ instances: AppInstance[]; ports: string }>("GET", `api/projects/${enc(project)}/app/instances`),
  appInstanceLog: (project: string, id: string, tail = 200) =>
    request<{ id: string; lines: string[] }>("GET", `api/projects/${enc(project)}/app/instances/${enc(id)}/log?tail=${tail}`),
  stopAppInstance: (project: string, id: string) => request<AppInstance>("POST", `api/projects/${enc(project)}/app/instances/${enc(id)}/stop`),
  /** The screenshots agents of a run took, newest first. */
  runScreenshots: (runId: string) => request<{ screenshots: { shot: ShotMeta; url: string }[] }>("GET", `api/runs/${enc(runId)}/screenshots`),
  /** Pin a shared name to a version (`null`: follow latest). */
  pinShared: (project: string, name: string, version: number | null) =>
    request<unknown>("PATCH", `api/projects/${enc(project)}`, { library: { pins: { [name]: version } } }),
  /** The models and efforts the pickers offer. */
  models: () => request<ModelsInfo>("GET", "api/models"),
  /** Set a worker's own model and/or effort; "" clears it (inherit). */
  setWorkerModel: (id: string, name: string, patch: { model?: string; effort?: string }) =>
    request<Worker>("PATCH", `api/projects/${enc(id)}/workers/${enc(name)}`, patch),
  /** The overseer's own model and effort; "" = default. */
  setOverseerModel: (patch: { model?: string; effort?: string }) => request<{ model?: string | null; effort?: string | null }>("PATCH", "api/overseer", patch),
  workerTypes: () => request<WorkerType[]>("GET", "api/worker-types"),
  /** Add a role linked to a built-in type; `role` = extra instructions. */
  addWorker: (id: string, body: { name: string; type: string; role?: string }) =>
    request<Worker>("POST", `api/projects/${enc(id)}/roles`, body),
  /** `worktree`: a worktree id or "main" to reset that place's worker; omitted resets all of the role's workers. */
  resetWorker: (id: string, name: string, worktree?: string) =>
    request<Worker>("POST", `api/projects/${enc(id)}/roles/${enc(name)}/reset${worktree === undefined ? "" : `?worktree=${enc(worktree)}`}`),
  /** Adds an allow rule to a role's allowed tools (the fix for a denied tool call); `retryRun` restarts that run afterwards. */
  allowRoleTool: (id: string, name: string, rule: string, retryRun?: string) =>
    request<{ role: string; rule: string; changed: boolean; allowed_tools: string[]; retry_run?: string }>("POST", `api/projects/${enc(id)}/roles/${enc(name)}/allow-tool`, { rule, ...(retryRun ? { retry_run: retryRun } : {}) }),
  /** `worktree`: one worker (a worktree id, "main" or ""); omitted lists all of them. */
  workerActivity: (id: string, name: string, worktree?: string, limit?: number) => {
    const q = new URLSearchParams();
    if (worktree !== undefined) q.set("worktree", worktree);
    if (limit) q.set("limit", String(limit));
    const qs = q.toString();
    return request<AgentActivity>("GET", `api/projects/${enc(id)}/roles/${enc(name)}/activity${qs ? `?${qs}` : ""}`);
  },
  primeActivity: (id: string, limit?: number) =>
    request<AgentActivity>("GET", `api/projects/${enc(id)}/prime/activity${limit ? `?limit=${limit}` : ""}`),
  worktrees: (id: string) => request<{ worktrees: WorktreeInfo[] }>("GET", `api/projects/${enc(id)}/worktrees`),
  createWorktree: (id: string, req: { worker: string; name: string; base?: string; labels?: string[] }) =>
    request<WorktreeInfo>("POST", `api/projects/${enc(id)}/worktrees`, req),
  /** Rebase onto the base, fast-forward it, then remove the worktree and branch (unless `keep`). */
  mergeWorktree: (id: string, worktree: string, keep = false) =>
    request<Record<string, unknown>>("POST", `api/projects/${enc(id)}/worktrees/${worktree.split("/").map(enc).join("/")}/merge`, { keep }),
  /** Abandon: delete the directory, branch and worker memories. `force` discards uncommitted/unmerged work. */
  removeWorktree: (id: string, worktree: string, force = false) =>
    request<Record<string, unknown>>("DELETE", `api/projects/${enc(id)}/worktrees/${worktree.split("/").map(enc).join("/")}${force ? "?force=true" : ""}`),
  /** Labels of one worker (a role in one place): a worktree id, or omitted/"main" for the main workspace. */
  setInstanceLabels: (id: string, name: string, labels: string[], worktree?: string) =>
    request<Worker>("PATCH", `api/projects/${enc(id)}/roles/${enc(name)}`, worktree ? { labels, worktree } : { labels }),
  /** The improvement reports of a project (`null`: over all projects, the overseer's). */
  improvements: (project: string | null) => request<{ reports: ReportSummary[] }>("GET", `${improvementsPath(project)}`),
  improvement: (project: string | null, report: string) => request<ImprovementReport>("GET", `${improvementsPath(project)}/${enc(report)}`),
  /** Approve or reject an open proposal, or revert an applied one (prime role). */
  decideProposal: (project: string | null, report: string, proposal: string, action: ProposalAction) =>
    request<Proposal>("POST", `${improvementsPath(project)}/${enc(report)}/proposals/${enc(proposal)}/${action}`, {}),
  deleteWorker: (id: string, name: string) =>
    request<{ ok: boolean }>("DELETE", `api/projects/${enc(id)}/roles/${enc(name)}`),
  triggers: (id: string) => request<{ triggers: Trigger[] }>("GET", `api/projects/${enc(id)}/triggers`),
  /** The response carries a webhook's secret in full (this once). */
  createTrigger: (id: string, t: TriggerInput) => request<{ trigger: Trigger }>("POST", `api/projects/${enc(id)}/triggers`, t),
  updateTrigger: (id: string, tid: string, patch: TriggerInput) => request<{ trigger: Trigger }>("PATCH", `api/projects/${enc(id)}/triggers/${enc(tid)}`, patch),
  deleteTrigger: (id: string, tid: string) => request<{ deleted: string }>("DELETE", `api/projects/${enc(id)}/triggers/${enc(tid)}`),
  fireTrigger: (id: string, tid: string, payload?: unknown) =>
    request<{ outcome: TriggerOutcome }>("POST", `api/projects/${enc(id)}/triggers/${enc(tid)}/fire`, payload === undefined ? {} : { payload }),
  regenerateTriggerSecret: (id: string, tid: string) => request<{ trigger: Trigger }>("POST", `api/projects/${enc(id)}/triggers/${enc(tid)}/secret`),
  triggerHistory: (id: string, tid: string) => request<{ history: TriggerHistoryEntry[] }>("GET", `api/projects/${enc(id)}/triggers/${enc(tid)}/history?limit=100`),
  chat: (id: string) => request<{ seq: number; entries: LogEntry[]; status: ChatStatus }>("GET", `${chatRoot(id)}/chat`),
  sendChat: (id: string, text: string, images?: Array<{ label: string; file: string }>, files?: Array<{ label: string; id: string }>) =>
    request<{ ok: boolean; queued: boolean; steered: boolean }>("POST", `${chatRoot(id)}/chat`, { text, ...(images?.length ? { images } : {}), ...(files?.length ? { files } : {}) }),
  /** Upload an image for the chat (raw bytes); `url` is relative (`api/...`). */
  uploadChatImage: (id: string, image: Blob) =>
    request<{ file: string; media_type: string; url: string }>("POST", `${chatRoot(id)}/chat/images`, image),
  /** Upload a file to a chat's attachments (raw bytes; the name's extension and the content decide the type). */
  uploadAttachment: (id: string, file: File) =>
    request<AttachmentItem>("POST", `${attachmentsRoot(id)}?name=${enc(file.name)}`, file.type ? file : new Blob([file], { type: "application/octet-stream" })),
  /** The attachments of a project (or the overseer), where they are stored and the limits. */
  attachments: (id: string) => request<AttachmentList>("GET", attachmentsRoot(id)),
  deleteAttachment: (id: string, attachment: string) => request<{ ok: boolean }>("DELETE", `${attachmentsRoot(id)}/${enc(attachment)}`),
  stopChat: (id: string) => request<{ ok: boolean }>("POST", `${chatRoot(id)}/chat/stop`),
  resetChat: (id: string) => request<{ ok: boolean }>("POST", `${chatRoot(id)}/chat/reset`),
  /** Compact the agent's Claude Code session (only when idle); `instructions` = optional one-line focus. */
  compactChat: (id: string, instructions?: string) => request<{ ok: boolean }>("POST", `${chatRoot(id)}/chat/compact`, instructions ? { instructions } : {}),
  /** Everything working right now (runs, busy workers, Primes, overseer). */
  activity: () => request<Activity>("GET", "api/activity"),
  /** The overseer page's snapshot (chat, project cards, open questions). */
  overseer: () => request<OverseerSnapshot>("GET", "api/overseer"),
  pauseProject: (id: string) => request<{ ok: boolean }>("POST", `api/projects/${enc(id)}/pause`),
  resumeProject: (id: string) => request<{ ok: boolean }>("POST", `api/projects/${enc(id)}/resume`),
  /** Questions agents asked the user: open ones and the recent resolved ones. */
  projectQuestions: (id: string) => request<{ questions: Question[] }>("GET", `api/projects/${enc(id)}/questions`),
  runQuestions: (runId: string) => request<{ questions: Question[] }>("GET", `api/runs/${enc(runId)}/questions`),
  answerQuestion: (base: QuestionBase, qid: string, a: QuestionAnswer) =>
    request<{ ok: boolean }>("POST", `${questionPath(base)}/${enc(qid)}/answer`, a),
  knowledgeStatus: () => request<KnowledgeStatus>("GET", "api/knowledge/status"),
  /** `base` from noteBase(): a project's knowledge or the global one; `query` from listQuery(). */
  knowledgeList: (base: string, query: string) => request<{ notes: KnowledgeHit[] }>("GET", `${base}${query}`),
  knowledgeNote: (base: string, id: string) => request<{ note: KnowledgeNote }>("GET", `${base}/notes/${enc(id)}`),
  knowledgePatch: (base: string, id: string, patch: { title?: string; body?: string; tags?: string[]; refs?: { files: string[]; commit?: string }; status?: string }) =>
    request<{ note: KnowledgeNote }>("PATCH", `${base}/notes/${enc(id)}`, patch),
  knowledgeDelete: (base: string, id: string) => request<{ ok: boolean }>("DELETE", `${base}/notes/${enc(id)}`),
  knowledgePromote: (projectId: string, id: string) => request<{ note: KnowledgeNote }>("POST", `api/projects/${enc(projectId)}/knowledge/notes/${enc(id)}/promote`),
  dismissQuestion: (base: QuestionBase, qid: string, explanation: string) =>
    request<{ ok: boolean }>("POST", `${questionPath(base)}/${enc(qid)}/dismiss`, { explanation }),
};

/** Where a question is answered: a project's (`{project}`) or a run's (`{run}`) endpoints. */
export type QuestionBase = { project: string } | { run: string } | { overseer: true };

/** The chat id of the overseer (a pseudo project: its chat endpoints live under api/overseer). */
export const OVERSEER_ID = "_overseer";

/** Root of a chat's endpoints: `api/projects/<id>`, or `api/overseer` for the overseer's chat. */
function chatRoot(id: string): string {
  return id === OVERSEER_ID ? "api/overseer" : `api/projects/${enc(id)}`;
}

/** Root of a chat's attachments: `api/projects/<id>/attachments`, or `api/overseer/attachments`. */
export function attachmentsRoot(id: string): string {
  return `${chatRoot(id)}/attachments`;
}

/** Download (or, with `inline`, preview: text and PDF only) URL of an attachment (relative). */
export function attachmentUrl(id: string, attachment: string, inline = false): string {
  return `${attachmentsRoot(id)}/${enc(attachment)}${inline ? "?inline=1" : ""}`;
}

/** Where chat images are served from (relative URL). */
export function chatImagePath(id: string, file: string): string {
  return `${chatRoot(id)}/chat/images/${enc(file)}`;
}

function questionPath(b: QuestionBase): string {
  if ("overseer" in b) return "api/overseer/questions";
  return "project" in b ? `api/projects/${enc(b.project)}/questions` : `api/runs/${enc(b.run)}/questions`;
}

/** The handlers of one SSE stream: raw data per named event, plus the connection state. */
export interface SseHandlers {
  /** Called with the `data` of each event of that name. */
  events: Record<string, (data: string) => void>;
  /** The stream opened (true) or errored (false); EventSource reconnects by itself. */
  onConnection?: (connected: boolean) => void;
}

/** An SSE listener that parses the JSON payload; a bad payload (or a throwing handler) is logged and dropped. */
function jsonEvent<T>(label: string, f: (data: T) => void): (data: string) => void {
  return (data) => {
    try {
      f(JSON.parse(data) as T);
    } catch (err) {
      console.error(label, err);
    }
  };
}

/** Open an SSE stream. Returns an unsubscribe function (closes the stream). */
export function subscribeSse(url: string, h: SseHandlers): () => void {
  const es = new EventSource(url);
  if (h.onConnection) {
    es.onopen = () => h.onConnection!(true);
    es.onerror = () => h.onConnection!(false);
  }
  for (const [name, f] of Object.entries(h.events)) es.addEventListener(name, (ev) => f((ev as MessageEvent<string>).data));
  return () => es.close();
}

export interface ChatStreamHandlers {
  onSnapshot: (s: ChatSnapshot) => void;
  onEvent: (e: ChatEvent) => void;
  onConnection: (connected: boolean) => void;
}

/** Subscribe to a project's chat SSE stream. Returns an unsubscribe function. */
export function subscribeChat(projectId: string, h: ChatStreamHandlers): () => void {
  if (MOCK) {
    let stop: (() => void) | undefined;
    let cancelled = false;
    void mock().then((m) => {
      if (!cancelled) stop = m.mockSubscribeChat(projectId, h);
    });
    return () => {
      cancelled = true;
      stop?.();
    };
  }
  return subscribeSse(`api/projects/${enc(projectId)}/chat/events`, {
    onConnection: h.onConnection,
    events: {
      snapshot: jsonEvent<ChatSnapshot>("bad chat snapshot", (d) => {
        h.onSnapshot(d);
        h.onConnection(true);
      }),
      event: jsonEvent<ChatEvent>("bad chat event", h.onEvent),
    },
  });
}

export interface OverseerHandlers {
  onSnapshot: (s: OverseerSnapshot) => void;
  /** An event of the overseer's own chat (entries, status, questions). */
  onChat: (e: ChatEvent) => void;
  /** A project's card changed (null: the project is gone). */
  onProject: (id: string, card: OverseerCard | null) => void;
  onQuestion: (q: Question) => void;
  onConnection: (connected: boolean) => void;
}

/** Subscribe to the overseer page's SSE stream. Returns an unsubscribe function. */
export function subscribeOverseer(h: OverseerHandlers): () => void {
  if (MOCK) return () => {};
  const on = (name: string, f: (data: any) => void) => jsonEvent(`bad overseer event ${name}`, f);
  return subscribeSse("api/overseer/events", {
    onConnection: h.onConnection,
    events: {
      snapshot: on("snapshot", (d) => {
        h.onSnapshot(d as OverseerSnapshot);
        h.onConnection(true);
      }),
      event: on("event", (d) => h.onChat(d as ChatEvent)),
      project: on("project", (d) => h.onProject(d.id as string, (d.card ?? null) as OverseerCard | null)),
      question: on("question", (d) => h.onQuestion(d.question as Question)),
    },
  });
}

export interface StreamHandlers {
  onSnapshot: (s: Snapshot) => void;
  onEvent: (e: EventEnvelope) => void;
  onConnection: (connected: boolean) => void;
}

/** Subscribe to a run's SSE stream. Returns an unsubscribe function. */
export function subscribeRun(runId: string, h: StreamHandlers): () => void {
  if (MOCK) {
    let stop: (() => void) | undefined;
    let cancelled = false;
    void mock().then((m) => {
      if (!cancelled) stop = m.mockSubscribe(runId, h);
    });
    return () => {
      cancelled = true;
      stop?.();
    };
  }
  return subscribeSse(`api/runs/${enc(runId)}/events`, {
    onConnection: h.onConnection,
    events: {
      snapshot: jsonEvent<Snapshot>("bad snapshot", (d) => {
        h.onSnapshot(d);
        h.onConnection(true);
      }),
      event: jsonEvent<EventEnvelope>("bad event", h.onEvent),
    },
  });
}

export interface PageStreamHandlers {
  /** The page's state / source / share changed (no payload used: refetch). */
  onChange: (what: "state" | "source" | "share") => void;
  /** Agent activity: `name` is "activity", "agents" or "delivery"; a bad payload is ignored. */
  onActivity: (name: string, data: unknown) => void;
  /** A page event was sent. */
  onEvent: (e: ForgeEvent) => void;
  /** The page was deleted. */
  onRevoked: () => void;
}

/** Subscribe to a page's SSE stream. Returns an unsubscribe function. */
export function subscribePage(projectId: string, pageId: string, h: PageStreamHandlers): () => void {
  if (MOCK) return () => {};
  const events: SseHandlers["events"] = {
    state: () => h.onChange("state"),
    source: () => h.onChange("source"),
    share: () => h.onChange("share"),
    event: (data) => h.onEvent(JSON.parse(data) as ForgeEvent),
    revoked: () => h.onRevoked(),
  };
  for (const name of ["activity", "agents", "delivery"]) {
    events[name] = (data) => {
      try {
        h.onActivity(name, JSON.parse(data));
      } catch {
        /* ignore a bad payload */
      }
    };
  }
  return subscribeSse(`api/projects/${enc(projectId)}/pages/${enc(pageId)}/stream`, { events });
}

export interface BacklogStreamHandlers {
  onSnapshot: (b: Backlog) => void;
  onChange: (c: BacklogChange) => void;
  onConnection: (connected: boolean) => void;
}

/** Subscribe to a backlog's SSE stream (a snapshot, then one event per change). Returns an unsubscribe function. */
export function subscribeBacklog(project: string, id: string, h: BacklogStreamHandlers): () => void {
  if (MOCK) return () => {};
  return subscribeSse(`${backlogPath(project, id)}/events`, {
    onConnection: h.onConnection,
    events: {
      snapshot: jsonEvent<Backlog>("bad backlog snapshot", (d) => {
        h.onSnapshot(d);
        h.onConnection(true);
      }),
      event: jsonEvent<BacklogChange>("bad backlog event", h.onChange),
    },
  });
}
