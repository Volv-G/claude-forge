/**
 * The Forge side of the page <-> host protocol for file uploads (docs/design/page-uploads.md).
 * A page runs in an opaque-origin sandbox, so it can't upload anything itself: it posts
 * `{forge: "page-host", v: 1, type, ...}` to the Forge UI, which checks the message
 * (`parsePageMessage`), uploads through the logged-in user's session and answers with an opaque
 * id, name, type, size and a thumbnail. Pure, so node:test can check it.
 */

import type { SpeechCaps } from "./pageSpeech.ts";

export const HOST_TAG = "page-host";
export const HOST_VERSION = 1;
export const MAX_REQ_LEN = 64;
export const MAX_NAME_LEN = 255;
export const MAX_ATTACH_FILES = 10;
/** Longest edge of a thumbnail, in pixels. */
export const THUMB_EDGE = 160;

/** What a page may still upload (`attachment_limits` of the page detail, `limits` of the upload routes). */
export interface PageLimits {
  max_file_bytes: number;
  max_files_per_message: number;
  max_message_bytes: number;
  remaining_files: number;
  remaining_bytes: number;
}

/** The `upload` field of the `caps` message. */
export interface UploadCaps extends PageLimits {
  enabled: boolean;
  reason?: string;
}

/** A file as the page sees it. */
export interface PageFile {
  id: string;
  name: string;
  size: number;
  media_type: string;
  kind: string;
  thumb?: string;
}

export type AttachResult = { ok: true; file: PageFile } | { ok: false; name: string; error: string };

/** The `state` field of the `caps` message: whether the page may patch its own state through the host. */
export interface StateCaps {
  enabled: boolean;
  reason?: string;
}

/** Most ops one `state.patch` may carry, and the longest path of an op. */
export const MAX_STATE_OPS = 20;
export const MAX_STATE_PATH = 256;
/** A `state.patch` message is at most this many bytes serialized. */
export const MAX_STATE_PATCH_BYTES = 512 * 1024;
const STATE_OPS = ["set", "merge", "append", "remove", "test"];

export type PageRequest =
  | { type: "hello" }
  | { type: "state.patch"; req: string; ops: { op: string; path?: string; value?: unknown }[]; flush: boolean }
  | { type: "attach"; req: string; files: { blob: Blob; name: string; error?: string }[] }
  | { type: "remove"; req: string; id: string };

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

/** A hyphenated lowercase uuid, as the store makes attachment ids. */
export function validAttachmentId(id: unknown): id is string {
  return typeof id === "string" && UUID.test(id);
}

/** What `parsePageMessage` reads of a `MessageEvent`. */
export interface MessageLike {
  source: unknown;
  origin: string;
  data: unknown;
}

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/**
 * The request a message from a page frame makes, or null when it must be ignored: not from
 * the frame (`ev.source`), not from the sandbox's opaque origin (`"null"`), another protocol or
 * version, or a shape that isn't exact. Oversize files, files over the remaining count or bytes
 * stay in the request with an `error`, so the page gets an answer for each of them.
 */
export function parsePageMessage(ev: MessageLike, frame: unknown, limits: PageLimits | null): PageRequest | null {
  if (!frame || ev.source !== frame || ev.origin !== "null") return null;
  const d = ev.data;
  if (!isRecord(d) || d.forge !== HOST_TAG || d.v !== HOST_VERSION || typeof d.type !== "string") return null;
  if (d.type === "hello") return { type: "hello" };
  if (typeof d.req !== "string" || d.req.length === 0 || d.req.length > MAX_REQ_LEN) return null;
  if (d.type === "state.patch") return parseStatePatch(d);
  if (d.type === "remove") return validAttachmentId(d.id) ? { type: "remove", req: d.req, id: d.id } : null;
  if (d.type !== "attach") return null;
  const raw = d.files;
  if (!Array.isArray(raw) || raw.length < 1 || raw.length > MAX_ATTACH_FILES) return null;
  const files: { blob: Blob; name: string; error?: string }[] = [];
  let count = 0;
  let bytes = 0;
  for (const f of raw) {
    if (!isRecord(f) || !(f.blob instanceof Blob) || typeof f.name !== "string" || f.name.length === 0 || f.name.length > MAX_NAME_LEN) return null;
    const entry: { blob: Blob; name: string; error?: string } = { blob: f.blob, name: f.name };
    if (limits) {
      if (f.blob.size === 0) entry.error = `\`${f.name}\` is empty.`;
      else if (f.blob.size > limits.max_file_bytes) entry.error = `\`${f.name}\` is larger than ${Math.floor(limits.max_file_bytes / 1024 / 1024)} MB, the limit per file.`;
      else if (count + 1 > limits.remaining_files) entry.error = "This page can't take more files.";
      else if (bytes + f.blob.size > limits.remaining_bytes) entry.error = `\`${f.name}\` doesn't fit in what this page may still upload.`;
      else {
        count += 1;
        bytes += f.blob.size;
      }
    }
    files.push(entry);
  }
  return { type: "attach", req: d.req, files };
}

/** The exact shape of a `state.patch` message, or null. */
function parseStatePatch(d: Record<string, unknown>): PageRequest | null {
  const allowed = new Set(["forge", "v", "type", "req", "ops", "flush"]);
  if (Object.keys(d).some((k) => !allowed.has(k))) return null;
  if (d.flush !== undefined && typeof d.flush !== "boolean") return null;
  const raw = d.ops;
  if (!Array.isArray(raw) || raw.length < 1 || raw.length > MAX_STATE_OPS) return null;
  const ops: { op: string; path?: string; value?: unknown }[] = [];
  for (const o of raw) {
    if (!isRecord(o) || typeof o.op !== "string" || !STATE_OPS.includes(o.op)) return null;
    if (Object.keys(o).some((k) => k !== "op" && k !== "path" && k !== "value")) return null;
    if (o.path !== undefined && (typeof o.path !== "string" || o.path.length > MAX_STATE_PATH)) return null;
    ops.push({ op: o.op, ...(o.path !== undefined ? { path: o.path } : {}), ...("value" in o ? { value: o.value } : {}) });
  }
  let size = 0;
  try {
    size = JSON.stringify(ops)?.length ?? 0;
  } catch {
    return null;
  }
  if (size > MAX_STATE_PATCH_BYTES) return null;
  return { type: "state.patch", req: d.req as string, ops, flush: d.flush === true };
}

/** Keepalive fetches are limited to 64 KB of body by the browsers. */
export const KEEPALIVE_MAX_BYTES = 64 * 1024;

/** Rate limit: patches per minute per page load. */
export const STATE_PATCH_PER_MINUTE = 120;

/** Sliding-window limiter; `now` in ms. Returns true when the call is allowed. */
export function rateAllow(times: number[], now: number, max = STATE_PATCH_PER_MINUTE, windowMs = 60_000): boolean {
  while (times.length && now - times[0] >= windowMs) times.shift();
  if (times.length >= max) return false;
  times.push(now);
  return true;
}

/** A page may remove only what it uploaded during the frame's current load. */
export function canPageRemove(id: string, loadSet: ReadonlySet<string>): boolean {
  return loadSet.has(id);
}

// ---- replies --------------------------------------------------------------------------

const reply = <T extends object>(type: string, fields: T) => ({ forge: HOST_TAG, v: HOST_VERSION, type, ...fields });

/** `caps` from the page's limits (null: not known yet) and whether uploads are allowed. */
export function capsFromLimits(limits: PageLimits | null | undefined, enabled: boolean, reason?: string): UploadCaps {
  const l = limits ?? { max_file_bytes: 0, max_files_per_message: 0, max_message_bytes: 0, remaining_files: 0, remaining_bytes: 0 };
  return { enabled: enabled && !!limits, ...(reason ? { reason } : {}), ...l };
}

/** `caps` always carries both fields, so a change of one never drops the other. */
export const capsReply = (upload: UploadCaps, speech: SpeechCaps, state?: StateCaps) => reply("caps", { upload, speech, ...(state ? { state } : {}) });
export const statePatchedReply = (req: string, ok: boolean, error?: string) => reply("state.patched", { req, ok, ...(error ? { error } : {}) });
export const attachedReply = (req: string, results: AttachResult[]) => reply("attached", { req, results });
export const removedReply = (req: string, ok: boolean, error?: string) => reply("removed", { req, ok, ...(error ? { error } : {}) });

// ---- images ---------------------------------------------------------------------------

/** The media type of an image from its leading bytes (the same magic numbers as the server's `sniff_image`). */
export function sniffImage(head: Uint8Array): string | null {
  const starts = (sig: number[], at = 0) => sig.every((b, i) => head[at + i] === b);
  const ascii = (s: string, at: number) => Array.from(s).every((c, i) => head[at + i] === c.charCodeAt(0));
  if (starts([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) return "image/png";
  if (starts([0xff, 0xd8, 0xff])) return "image/jpeg";
  if (ascii("GIF87a", 0) || ascii("GIF89a", 0)) return "image/gif";
  if (head.length >= 12 && ascii("RIFF", 0) && ascii("WEBP", 8)) return "image/webp";
  return null;
}

const IMAGE_EXT = ["png", "jpg", "jpeg", "gif", "webp"];

/**
 * Whether a file is an image the host draws a thumbnail of: its extension AND its first bytes
 * say so. `blob.type` is set by the page and never trusted.
 */
export function isImageFile(name: string, head: Uint8Array): boolean {
  const base = name.split(/[\\/]/).pop() ?? "";
  const i = base.lastIndexOf(".");
  const ext = i > 0 ? base.slice(i + 1).toLowerCase() : "";
  return IMAGE_EXT.includes(ext) && sniffImage(head) !== null;
}

/** The size of a thumbnail whose longest edge is at most `edge` (never enlarged). */
export function thumbSize(width: number, height: number, edge = THUMB_EDGE): { width: number; height: number } {
  if (!(width > 0) || !(height > 0)) return { width: 1, height: 1 };
  const scale = Math.min(1, edge / Math.max(width, height));
  return { width: Math.max(1, Math.round(width * scale)), height: Math.max(1, Math.round(height * scale)) };
}
