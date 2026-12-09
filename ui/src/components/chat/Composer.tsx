import { useEffect, useRef, useState } from "react";
import { api } from "../../api/client";
import type { ChatStatus } from "../../api/types";
import { useAction } from "../../state/useAction";
import { useDraft } from "../../state/useDraft";
import { useAttachments } from "../../state/useAttachments";
import { useIsMobile } from "../../util/mobile";
import { dragHasFiles } from "../../util/imagePaste";
import { droppedFiles, pastedFiles } from "../../util/attachments";
import type { ChatTarget } from "../../util/chatTarget";
import { registerChatInput } from "../../util/projectRef";
import { AttachButton, ImageThumbs } from "../ImageThumbs";
import { AttachmentChips } from "../AttachmentChips";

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
  const { text, ref } = draft;
  const [err, setErr] = useState<string | null>(null);
  const uploads = useAttachments(projectId, draft, setErr);
  const { images, files, uploading, hasError, ready } = uploads;
  const { working: sending, run } = useAction(setErr);
  const [dragging, setDragging] = useState(false);
  const mobile = useIsMobile();

  useEffect(() => setErr(null), [projectId]);

  quoteRef.current = canChat && !archived ? draft.quote : null;
  useEffect(() => () => void (quoteRef.current = null), [quoteRef]);

  // The project menu's "Quote in chat" inserts through the latest draft of this composer, while it is shown.
  const insertRef = useRef(draft.insert);
  insertRef.current = draft.insert;
  const usable = canChat && !archived;
  useEffect(() => {
    if (!usable) return;
    return registerChatInput({ visible: () => !!ref.current && ref.current.offsetParent !== null, insert: (t) => insertRef.current(t) });
  }, [usable, ref]);

  const onPaste = (e: React.ClipboardEvent) => {
    const picked = pastedFiles(e.clipboardData);
    if (picked.length === 0) return;
    e.preventDefault();
    draft.readSelection();
    uploads.add(picked);
  };

  const onPick = (files: File[]) => {
    draft.prepareAttach();
    uploads.add(files);
  };

  const onDrop = (e: React.DragEvent) => {
    setDragging(false);
    const files = droppedFiles(e.dataTransfer);
    if (files.length === 0) return;
    e.preventDefault();
    draft.readSelection();
    uploads.add(files);
  };

  const canSend = (!!text.trim() || !uploads.empty) && !sending && !uploading && !hasError;

  const send = async () => {
    const t = text.trim();
    if (!canSend) return;
    await run(() => api.sendChat(projectId, t, ready.images, ready.files), {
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
      <ImageThumbs images={images} onRemove={uploads.remove} />
      <AttachmentChips files={files} onRemove={uploads.remove} />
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
                : `Message ${who}…  (Enter to send, Shift+Enter for a new line; paste or drop files)`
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
        <button className="btn primary" disabled={!canSend} title={uploading ? "Waiting for the attachments to upload" : hasError ? "Remove the failed attachment first" : undefined} onClick={() => void send()}>
          {sending ? "…" : status?.busy ? "Steer" : "Send"}
        </button>
      </div>
    </div>
  );
}
