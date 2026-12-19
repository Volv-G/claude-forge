// The Forge side of a page's file uploads (docs/design/page-uploads.md): listens for the
// messages the framed page posts, checks them (`util/pageHost.ts`), uploads through the signed-in
// user's session and answers with an opaque id and a thumbnail. The page never sees a path.
import { useEffect, useRef, type RefObject } from "react";
import { api } from "../api/client";
import type { PageSpeech } from "./usePageSpeech";
import { parseSpeechMessage } from "../util/pageSpeech";
import {
  attachedReply,
  canPageRemove,
  capsFromLimits,
  capsReply,
  isImageFile,
  KEEPALIVE_MAX_BYTES,
  parsePageMessage,
  rateAllow,
  removedReply,
  statePatchedReply,
  thumbSize,
  type AttachResult,
  type PageLimits,
} from "../util/pageHost";

/** A JPEG data URL of the image, at most 160 px on its longest edge; undefined when the browser can't decode it. */
async function makeThumb(blob: Blob): Promise<string | undefined> {
  try {
    const bmp = await createImageBitmap(blob);
    const { width, height } = thumbSize(bmp.width, bmp.height);
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext("2d");
    if (!ctx) return undefined;
    ctx.fillStyle = "#fff";
    ctx.fillRect(0, 0, width, height);
    ctx.drawImage(bmp, 0, 0, width, height);
    bmp.close?.();
    return canvas.toDataURL("image/jpeg", 0.8);
  } catch {
    return undefined;
  }
}

const warned = new Set<string>();

/**
 * Serve the upload protocol of the page in `frame`. `limits` is the page's `attachment_limits`
 * (the host re-announces what the page may still upload after every upload or remove);
 * `onChanged` runs after the page's files changed (to reload the page details). * changes when the iframe is replaced.
 */
export function usePageHost(project: string, page: string, frame: RefObject<HTMLIFrameElement | null>, limits: PageLimits | undefined, onChanged: () => void, speech: PageSpeech) {
  const limitsRef = useRef<PageLimits | null>(limits ?? null);
  // Ids the current load of the frame uploaded: the only ones the page may remove.
  const loadSet = useRef(new Set<string>());
  const chain = useRef<Promise<void>>(Promise.resolve());
  const changed = useRef(onChanged);
  changed.current = onChanged;

  const post = (msg: object) => frame.current?.contentWindow?.postMessage(msg, "*");
  const speechRef = useRef(speech);
  speechRef.current = speech;
  // Always both fields: a change of upload limits or of dictation never drops the other.
  const announce = () => post(capsReply(capsFromLimits(limitsRef.current, true), speechRef.current.caps(), { enabled: true }));
  const announceRef = useRef(announce);
  announceRef.current = announce;

  // The details reload brings fresh limits: tell the page.
  useEffect(() => {
    if (!limits) return;
    limitsRef.current = limits;
    announceRef.current();
  }, [limits]);

  useEffect(() => {
    loadSet.current = new Set();
    const attach = async (req: string, files: { blob: Blob; name: string; error?: string }[]) => {
      const results: AttachResult[] = [];
      for (const f of files) {
        if (f.error) {
          results.push({ ok: false, name: f.name, error: f.error });
          continue;
        }
        try {
          const head = new Uint8Array(await f.blob.slice(0, 16).arrayBuffer());
          const thumb = isImageFile(f.name, head) ? await makeThumb(f.blob) : undefined;
          const r = await api.uploadPageAttachment(project, page, f.blob, f.name);
          limitsRef.current = r.limits;
          loadSet.current.add(r.file.id);
          const { id, name, size, media_type, kind } = r.file;
          results.push({ ok: true, file: { id, name, size, media_type, kind, ...(thumb ? { thumb } : {}) } });
        } catch (e) {
          results.push({ ok: false, name: f.name, error: (e as Error).message });
        }
      }
      post(attachedReply(req, results));
      announceRef.current();
      changed.current();
    };
    const remove = async (req: string, id: string) => {
      if (!canPageRemove(id, loadSet.current)) {
        post(removedReply(req, false, "A page can only remove files it uploaded since it was opened."));
        return;
      }
      try {
        // Never forced: a file an agent already received is refused (409).
        const r = await api.deletePageAttachment(project, page, id, false);
        limitsRef.current = r.limits;
        loadSet.current.delete(id);
        post(removedReply(req, true));
        announceRef.current();
        changed.current();
      } catch (e) {
        post(removedReply(req, false, (e as Error).message));
      }
    };
    const patchTimes: number[] = [];
    const patchState = async (req: string, ops: { op: string; path?: string; value?: unknown }[], flush: boolean) => {
      if (!rateAllow(patchTimes, Date.now())) {
        post(statePatchedReply(req, false, "rate"));
        return;
      }
      try {
        // Only the route's own rules apply: the signed-in user's session, never anything else.
        const keepalive = flush && JSON.stringify({ ops }).length < KEEPALIVE_MAX_BYTES;
        await api.patchPageState(project, page, ops, keepalive);
        post(statePatchedReply(req, true));
      } catch (e) {
        post(statePatchedReply(req, false, (e as Error).message));
      }
    };
    const onMessage = (ev: MessageEvent) => {
      const win = frame.current?.contentWindow;
      if (!win || ev.source !== win) return;
      const sp = parseSpeechMessage(ev, win);
      if (sp) return speechRef.current.request(sp);
      const req = parsePageMessage(ev, win, limitsRef.current);
      if (!req) {
        const d = ev.data as { forge?: unknown; type?: unknown } | null;
        if (d && d.forge === "page-host") {
          const kind = String(d.type).slice(0, 20);
          if (!warned.has(kind)) {
            warned.add(kind);
            console.warn(`Ignored an invalid page message (${kind})`);
          }
        }
        return;
      }
      if (req.type === "hello") announceRef.current();
      else if (req.type === "state.patch") void patchState(req.req, req.ops, req.flush);
      else if (req.type === "attach") chain.current = chain.current.then(() => attach(req.req, req.files)).catch(() => {});
      else void remove(req.req, req.id);
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [project, page, frame]);

  /** `onFrameLoad`: the iframe (re)loaded, so a new document starts: earlier uploads can't be removed by it, dictation ends and is disarmed, and it gets the caps. */
  return {
    announce: () => announceRef.current(),
    onFrameLoad: () => {
      loadSet.current = new Set();
      speechRef.current.navigate();
      announceRef.current();
    },
  };
}
