import { useRef } from "react";
import type { Attached } from "../state/useAttachments";

/** Previews of the images attached to a text box, with their upload state and a remove button. */
export function ImageThumbs({ images, onRemove }: { images: Attached[]; onRemove: (label: string) => void }) {
  if (images.length === 0) return null;
  return (
    <div className="chat-thumbs">
      {images.map((i) => (
        <div key={i.label} className={`chat-thumb ${i.state}`} title={i.error ?? i.label}>
          <img src={i.preview} alt={i.label} />
          <span className="chat-thumb-label">{i.label}</span>
          {i.state === "uploading" && <span className="chat-thumb-state">uploading…</span>}
          {i.state === "error" && <span className="chat-thumb-state err">{i.error ?? "failed"}</span>}
          <button type="button" className="chat-thumb-x" aria-label={`Remove ${i.label}`} onClick={() => onRemove(i.label)}>
            ✕
          </button>
        </div>
      ))}
    </div>
  );
}

/** The paperclip button that picks files: images and documents (phones have no paste or drop). */
export function AttachButton({ onFiles, disabled }: { onFiles: (files: File[]) => void; disabled?: boolean }) {
  const input = useRef<HTMLInputElement>(null);
  const onPick = (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = [...(e.target.files ?? [])];
    e.target.value = ""; // allow picking the same photo again
    if (files.length > 0) onFiles(files);
  };
  return (
    <>
      <input ref={input} type="file" multiple hidden onChange={onPick} />
      <button type="button" className="btn attach-btn" aria-label="Attach files" title="Attach files (images, documents, data, code)" disabled={disabled} onClick={() => input.current?.click()}>
        <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48" />
        </svg>
      </button>
    </>
  );
}
