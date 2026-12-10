// Event validation for pages; mirrors forge_engine::events::valid_event_type and pages::page_event_type.
import { fileIds } from "./host.ts";

export const MAX_EVENT_DATA_BYTES = 16 * 1024;

export function validEventType(t: string): boolean {
  return t.length > 0 && t.length <= 64 && /^[a-z][a-z0-9_]*(\.[a-z0-9_]+)+$/.test(t);
}

/** Prefix `page.` when missing and validate; throws on invalid names. */
export function pageEventType(ty: string): string {
  const t = ty.trim();
  const full = t.startsWith("page.") ? t : `page.${t}`;
  if (!validEventType(full)) throw new Error(`invalid event type \`${full}\`: use dotted lowercase names like \`page.click\` (max 64 chars)`);
  return full;
}

export type EmitBody = { type: string; data: unknown; targets?: string[]; files?: string[] };

/** Validate an emit() call against the page's allowed targets; returns the request body. */
export function buildEmit(ty: string, data: unknown, opts: { targets?: string[]; files?: readonly (string | { id: string })[] } | undefined, allowed: string[]): EmitBody {
  const type = pageEventType(ty);
  const json = JSON.stringify(data ?? null);
  if (json === undefined || json.length > MAX_EVENT_DATA_BYTES) throw new Error(`event data is too large (max ${MAX_EVENT_DATA_BYTES / 1024} KB)`);
  const body: EmitBody = { type, data: data ?? null };
  if (opts?.targets) {
    for (const t of opts.targets) {
      if (!allowed.includes(t)) throw new Error(`target \`${t}\` is not allowed for this page (allowed: ${allowed.join(", ")})`);
    }
    body.targets = opts.targets;
  }
  const files = fileIds(opts?.files);
  if (files.length) body.files = files;
  return body;
}

export type SendResult = { id: string } | { error: string; status?: number };

/** POST an event body to `url`; resolves to the new event's id or an error message. Never throws. */
export async function sendEvent(fetchFn: typeof fetch, url: string, body: unknown): Promise<SendResult> {
  try {
    const res = await fetchFn(url, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
    const json = await res.json().catch(() => ({}));
    if (res.ok) return typeof json?.id === "string" ? { id: json.id } : { error: "unexpected response" };
    return { error: json?.error ?? res.statusText, status: res.status };
  } catch (e) {
    return { error: (e as Error).message };
  }
}
