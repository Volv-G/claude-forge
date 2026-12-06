// The Forge REST client (no `vscode` import, so it can be tested with a fake fetch).

import type { CodeContext, Me, PostChatResult, ProjectSummary, ResolveMatch } from "./types";

export class ForgeError extends Error {
  constructor(
    /** HTTP status; 0 when Forge could not be reached. */
    readonly status: number,
    message: string,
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
      const msg = (data as { error?: string } | undefined)?.error ?? `HTTP ${res.status} ${res.statusText}`.trim();
      throw new ForgeError(res.status, msg);
    }
    return data as T;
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

  chatEventsUrl(project: string): string {
    return `${this.base}/api/projects/${encodeURIComponent(project)}/chat/events`;
  }
}
