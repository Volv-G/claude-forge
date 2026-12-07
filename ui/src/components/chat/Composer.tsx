import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { ChatStatus } from "../../api/types";
import { useAction } from "../../state/useAction";
import { useDraft } from "../../state/useDraft";
import { useImageUploads } from "../../state/useImageUploads";
import { useIsMobile } from "../../util/mobile";
import { nextImageLabel } from "../../util/images";
import { dragHasFiles, droppedImages, pastedImages } from "../../util/imagePaste";
import type { ChatTarget } from "../../util/chatTarget";
import { AttachButton, ImageThumbs } from "../ImageThumbs";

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
  const [err, setErr] = useState<string | null>(null);
  const uploads = useImageUploads(projectId, setErr);
  const { images, uploading, hasError, ready } = uploads;
  const { working: sending, run } = useAction(setErr);
  const [dragging, setDragging] = useState(false);
  const mobile = useIsMobile();

  useEffect(() => setErr(null), [projectId]);

  const addImage = (blob: Blob) => {
    const label = nextImageLabel(labelsRef.current);
    if (!uploads.add(blob, label)) return;
    labelsRef.current = [...labelsRef.current, label];
    draft.insertMarker(label);
  };

  quoteRef.current = canChat && !archived ? draft.quote : null;
  useEffect(() => () => void (quoteRef.current = null), [quoteRef]);

  const removeImage = (label: string) => {
    uploads.remove(label);
    draft.removeMarker(label);
  };

  const onPaste = (e: React.ClipboardEvent) => {
    const imgs = pastedImages(e.clipboardData);
    if (imgs.length === 0) return;
    e.preventDefault();
    draft.readSelection();
    imgs.forEach(addImage);
  };

  const onPick = (files: File[]) => {
    draft.prepareAttach();
    files.forEach(addImage);
  };

  const onDrop = (e: React.DragEvent) => {
    setDragging(false);
    const files = droppedImages(e.dataTransfer);
    if (files.length === 0) return;
    e.preventDefault();
    draft.readSelection();
    files.forEach(addImage);
  };

  const canSend = (!!text.trim() || ready.length > 0) && !sending && !uploading && !hasError;

  const send = async () => {
    const t = text.trim();
    if (!canSend) return;
    await run(() => api.sendChat(projectId, t, ready), {
      after: () => {
        draft.clear();
        uploads.clear();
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
        if (dragHasFiles(e.dataTransfer.types)) {
          e.preventDefault();
          setDragging(true);
        }
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={onDrop}
    >
      {err && <div className="callout error">{err}</div>}
      <ImageThumbs images={images} onRemove={removeImage} />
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
        <AttachButton onFiles={onPick} />
        <button className="btn primary" disabled={!canSend} title={uploading ? "Waiting for the images to upload" : hasError ? "Remove the failed image first" : undefined} onClick={() => void send()}>
          {sending ? "…" : status?.busy ? "Steer" : "Send"}
        </button>
      </div>
    </div>
  );
}
