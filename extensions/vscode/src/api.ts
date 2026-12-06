// The Forge REST client (no `vscode` import, so it can be tested with a fake fetch).

import type {
  CodeContext,
  Decision,
  DecisionResult,
  Me,
  PostChatResult,
  ProjectSummary,
  ResolveMatch,
  Review,
  ReviewComment,
  ReviewDetail,
} from "./types";

export class ForgeError extends Error {
  constructor(
    /** HTTP status; 0 when Forge could not be reached. */
    readonly status: number,
    message: string,
    /** The API's machine-readable `code` (e.g. a 409's `tree_changed_no_budget`). */
    readonly code?: string,
  ) {
    super(message);
  }
}

/** `http://host:port/prefix` without a trailing slash, or null when it isn't an http(s) URL. */
export function normalizeBaseUrl(url: string): string | null {
  const u = url.trim().replace(/\/+$/, "");
  try {
    const parsed = new URL(u);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
    return u;
  } catch {
    return null;
  }
}

/** The UI's deep link to a project (and one of its chat messages). */
export function forgeLink(base: string, project: string, seq?: number): string {
  return `${base}/#/projects/${encodeURIComponent(project)}${seq ? `?msg=${seq}` : ""}`;
}

export class ForgeClient {
  constructor(
    readonly base: string,
    private readonly token: string | undefined,
    private readonly fetchFn: typeof fetch = fetch,
  ) {}

  headers(): Record<string, string> {
    return this.token ? { Authorization: `Bearer ${this.token}` } : {};
  }

  private async request<T>(method: string, path: string, body?: unknown): Promise<T> {
    const text = await this.raw(method, path, body);
    try {
      return (text ? JSON.parse(text) : undefined) as T;
    } catch {
      return undefined as T;
    }
  }

  /** The response body as text; a non-2xx status throws a `ForgeError` with the API's message and code. */
  private async raw(method: string, path: string, body?: unknown): Promise<string> {
    let res: Response;
    try {
      res = await this.fetchFn(`${this.base}/api/${path}`, {
        method,
        headers: { ...this.headers(), ...(body === undefined ? {} : { "Content-Type": "application/json" }) },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
    } catch (e) {
      throw new ForgeError(0, `cannot reach Forge at ${this.base}: ${e instanceof Error ? e.message : String(e)}`);
    }
    const text = await res.text();
    let data: unknown;
    try {
      data = text ? JSON.parse(text) : undefined;
    } catch {
      data = undefined;
    }
    if (!res.ok) {
      const err = data as { error?: string; code?: string } | undefined;
      const msg = err?.error ?? `HTTP ${res.status} ${res.statusText}`.trim();
      throw new ForgeError(res.status, msg, err?.code);
    }
    return text;
  }

  me(): Promise<Me> {
    return this.request("GET", "auth/me");
  }

  async resolve(q: { path?: string; remote?: string; branch?: string }): Promise<ResolveMatch[]> {
    const params = new URLSearchParams();
    for (const [k, v] of Object.entries(q)) if (v) params.set(k, v);
    const r = await this.request<{ matches: ResolveMatch[] }>("GET", `workspaces/resolve?${params}`);
    return r.matches;
  }

  projects(): Promise<ProjectSummary[]> {
    return this.request("GET", "projects");
  }

  postChat(project: string, text: string, context?: CodeContext): Promise<PostChatResult> {
    return this.request("POST", `projects/${encodeURIComponent(project)}/chat`, context ? { text, context } : { text });
  }

  // ---- human reviews --------------------------------------------------------------------------

  /** Open reviews of every project the caller may review (403 without the Prime role). */
  async openReviews(): Promise<Review[]> {
    const r = await this.request<{ reviews: Review[] }>("GET", "reviews?status=open");
    return r?.reviews ?? [];
  }

  private reviewPath(project: string, rid: string): string {
    return `projects/${encodeURIComponent(project)}/reviews/${encodeURIComponent(rid)}`;
  }

  review(project: string, rid: string): Promise<ReviewDetail> {
    return this.request("GET", this.reviewPath(project, rid));
  }

  /** One changed file's text (`side`: base or head); 415 binary, 403 outside the checkout. */
  reviewFile(project: string, rid: string, path: string, side: "base" | "head"): Promise<string> {
    return this.raw("GET", `${this.reviewPath(project, rid)}/file?${new URLSearchParams({ path, side })}`);
  }

  reviewDiff(project: string, rid: string): Promise<string> {
    return this.raw("GET", `${this.reviewPath(project, rid)}/diff`);
  }

  /** The document snapshot of a round of the review's step (default: the review's own). */
  reviewDocument(project: string, rid: string, round?: number): Promise<string> {
    return this.raw("GET", `${this.reviewPath(project, rid)}/document${round ? `?round=${round}` : ""}`);
  }

  async addReviewComment(project: string, rid: string, c: { path: string; line: number; side?: "head" | "base"; body: string }): Promise<ReviewComment> {
    return (await this.request<{ comment: ReviewComment }>("POST", `${this.reviewPath(project, rid)}/comments`, c)).comment;
  }

  async editReviewComment(project: string, rid: string, cid: string, body: string): Promise<ReviewComment> {
    const path = `${this.reviewPath(project, rid)}/comments/${encodeURIComponent(cid)}`;
    return (await this.request<{ comment: ReviewComment }>("PATCH", path, { body })).comment;
  }

  async deleteReviewComment(project: string, rid: string, cid: string): Promise<void> {
    await this.request("DELETE", `${this.reviewPath(project, rid)}/comments/${encodeURIComponent(cid)}`);
  }

  decideReview(project: string, rid: string, decision: Decision, message?: string): Promise<DecisionResult> {
    const body: Record<string, string> = { decision, via: "vscode" };
    if (message?.trim()) body.message = message.trim();
    return this.request("POST", `${this.reviewPath(project, rid)}/decision`, body);
  }

  chatEventsUrl(project: string): string {
    return `${this.base}/api/projects/${encodeURIComponent(project)}/chat/events`;
  }
}
