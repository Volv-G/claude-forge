import { useEffect, useRef, useState } from "react";
import { api } from "../../api/client";
import type { ChatStatus } from "../../api/types";
import { useAction } from "../../state/useAction";
import { useDraft } from "../../state/useDraft";
import { useIsMobile } from "../../util/mobile";
import { imageType, isAcceptedImage, nextImageLabel, prepareImage } from "../../util/images";
import type { ChatTarget } from "../../util/chatTarget";

/** An image attached to the draft: uploaded as soon as it is pasted or dropped. */
interface Attached {
  /** `image-1`, ...: the draft's text refers to it as `[image-1]`. */
  label: string;
  /** Local preview (object URL of what is being uploaded). */
  preview: string;
  state: "uploading" | "ready" | "error";
  /** Server file name once uploaded. */
  file?: string;
  error?: string;
}

export function Composer({
  target,
  status,
  canChat,
  roleNeeded,
  quoteRef,
}: {
  target: ChatTarget;
  status: ChatStatus | null;
  canChat: boolean;
  roleNeeded: string;
  /** Filled with a function that quotes markdown into the draft (null while the composer is unavailable). */
  quoteRef: React.RefObject<((md: string) => void) | null>;
}) {
  const projectId = target.id;
  const who = target.who;
  const archived = target.archived;
  const draft = useDraft(projectId);
  const { text, ref, labelsRef } = draft;
  const [images, setImages] = useState<Attached[]>([]);
  const [err, setErr] = useState<string | null>(null);
  const { working: sending, run } = useAction(setErr);
  const [dragging, setDragging] = useState(false);
  const mobile = useIsMobile();
  const projectRef = useRef(projectId);
  projectRef.current = projectId;

  const revoke = (list: Attached[]) => list.forEach((i) => URL.revokeObjectURL(i.preview));

  useEffect(() => {
    setImages((old) => {
      revoke(old);
      return [];
    });
    setErr(null);
  }, [projectId]);

  const patch = (label: string, p: Partial<Attached>) => setImages((old) => old.map((i) => (i.label === label ? { ...i, ...p } : i)));

  const addImage = (blob: Blob) => {
    if (!isAcceptedImage(blob as Blob & { name?: string })) {
      const t = imageType(blob as Blob & { name?: string });
      setErr(`Unsupported image type${t ? ` (${t})` : ""}: use PNG, JPEG, GIF or WebP.`);
      return;
    }
    setErr(null);
    const label = nextImageLabel(labelsRef.current);
    labelsRef.current = [...labelsRef.current, label];
    const preview = URL.createObjectURL(blob);
    setImages((old) => [...old, { label, preview, state: "uploading" }]);
    draft.insertMarker(label);
    const forProject = projectId;
    void (async () => {
      try {
        const ready = await prepareImage(blob);
        const up = await api.uploadChatImage(forProject, ready);
        if (projectRef.current === forProject) patch(label, { state: "ready", file: up.file });
      } catch (e) {
        if (projectRef.current === forProject) patch(label, { state: "error", error: (e as Error).message });
      }
    })();
  };

  quoteRef.current = canChat && !archived ? draft.quote : null;
  useEffect(() => () => void (quoteRef.current = null), [quoteRef]);

  const removeImage = (label: string) => {
    setImages((old) => {
      const gone = old.find((i) => i.label === label);
      if (gone) URL.revokeObjectURL(gone.preview);
      return old.filter((i) => i.label !== label);
    });
    draft.removeMarker(label);
  };

  const onPaste = (e: React.ClipboardEvent) => {
    const files = [...e.clipboardData.items].filter((i) => i.kind === "file" && i.type.startsWith("image/")).map((i) => i.getAsFile());
    const imgs = files.filter((f): f is File => !!f);
    // Text on the clipboard too (e.g. copied from a document): let it paste as text.
    if (imgs.length === 0 || e.clipboardData.getData("text/plain")) return;
    e.preventDefault();
    draft.readSelection();
    imgs.forEach(addImage);
  };

  const fileInput = useRef<HTMLInputElement>(null);
  const onPick = (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = [...(e.target.files ?? [])];
    e.target.value = ""; // allow picking the same photo again
    if (files.length === 0) return;
    draft.prepareAttach();
    files.forEach(addImage);
  };

  const onDrop = (e: React.DragEvent) => {
    setDragging(false);
    const files = [...e.dataTransfer.files].filter((f) => f.type.startsWith("image/") || /\.(png|jpe?g|gif|webp)$/i.test(f.name));
    if (files.length === 0) return;
    e.preventDefault();
    draft.readSelection();
    files.forEach(addImage);
  };

  const uploading = images.some((i) => i.state === "uploading");
  const hasError = images.some((i) => i.state === "error");
  const ready = images.filter((i) => i.state === "ready" && i.file);
  const canSend = (!!text.trim() || ready.length > 0) && !sending && !uploading && !hasError;

  const send = async () => {
    const t = text.trim();
    if (!canSend) return;
    await run(() => api.sendChat(projectId, t, ready.map((i) => ({ label: i.label, file: i.file! }))), {
      after: () => {
        draft.clear();
        setImages((old) => {
          revoke(old);
          return [];
        });
        ref.current?.focus();
      },
    });
  };

  if (archived) {
    return (
      <div className="chat-composer disabled">
        <span className="muted small">This project is archived (read-only). Restore it in the project panel to chat with Prime.</span>
      </div>
    );
  }
  if (!canChat) {
    return (
      <div className="chat-composer disabled">
        <span className="muted small">Read-only: chatting with Prime requires the {roleNeeded} role (Prime can run arbitrary pipelines).</span>
      </div>
    );
  }
  return (
    <div
      className={`chat-composer ${dragging ? "dragging" : ""}`}
      onDragOver={(e) => {
        if ([...e.dataTransfer.types].includes("Files")) {
          e.preventDefault();
          setDragging(true);
        }
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={onDrop}
    >
      {err && <div className="callout error">{err}</div>}
      {images.length > 0 && (
        <div className="chat-thumbs">
          {images.map((i) => (
            <div key={i.label} className={`chat-thumb ${i.state}`} title={i.error ?? i.label}>
              <img src={i.preview} alt={i.label} />
              <span className="chat-thumb-label">{i.label}</span>
              {i.state === "uploading" && <span className="chat-thumb-state">uploading…</span>}
              {i.state === "error" && <span className="chat-thumb-state err">{i.error ?? "failed"}</span>}
              <button className="chat-thumb-x" aria-label={`Remove ${i.label}`} onClick={() => removeImage(i.label)}>
                ✕
              </button>
            </div>
          ))}
        </div>
      )}
      <div className="chat-composer-row">
        <textarea
          ref={ref}
          rows={Math.min(8, Math.max(mobile ? 1 : 2, text.split("\n").length))}
          value={text}
          placeholder={
            mobile
              ? status?.busy
                ? `Steer ${who}…`
                : `Message ${who}…`
              : status?.busy
                ? `${who} is working — your message will be delivered into the current turn…`
                : `Message ${who}…  (Enter to send, Shift+Enter for a new line; paste or drop images)`
          }
          onChange={draft.onChange}
          onSelect={draft.readSelection}
          onPaste={onPaste}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              void send();
            }
          }}
        />
        <input ref={fileInput} type="file" accept="image/*" multiple hidden onChange={onPick} />
        <button type="button" className="btn attach-btn" aria-label="Attach images" title="Attach images" onClick={() => fileInput.current?.click()}>
          <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48" />
          </svg>
        </button>
        <button className="btn primary" disabled={!canSend} title={uploading ? "Waiting for the images to upload" : hasError ? "Remove the failed image first" : undefined} onClick={() => void send()}>
          {sending ? "…" : status?.busy ? "Steer" : "Send"}
        </button>
      </div>
    </div>
  );
}
