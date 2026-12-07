import { attachmentUrl } from "../api/client";
import type { ChatFile } from "../api/types";
import type { AttachedFile } from "../state/useAttachments";
import { canPreview, fileIcon, formatSize, ICON_BADGE, isScriptLike, type FileKind } from "../util/attachments";

/** The type badge of a file chip. */
function Badge({ name, kind }: { name: string; kind?: FileKind }) {
  const icon = fileIcon(name, kind);
  return <span className={`file-chip-icon ${icon}`}>{ICON_BADGE[icon]}</span>;
}

/** The files attached to a text box before sending: type, name, size, upload state and a remove button. */
export function AttachmentChips({ files, onRemove }: { files: AttachedFile[]; onRemove: (label: string) => void }) {
  if (files.length === 0) return null;
  return (
    <div className="file-chips">
      {files.map((f) => (
        <span key={f.label} className={`file-chip ${f.state}`} title={f.error ?? `${f.label}: ${f.name}`}>
          <Badge name={f.name} kind={f.kind} />
          <span className="file-chip-name">{f.name}</span>
          <span className="file-chip-meta">
            {f.label} · {formatSize(f.size)}
            {f.state === "uploading" && " · uploading…"}
          </span>
          {f.state === "error" && <span className="file-chip-err">{f.error ?? "failed"}</span>}
          <button type="button" className="file-chip-x" aria-label={`Remove ${f.name}`} onClick={() => onRemove(f.label)}>
            ✕
          </button>
        </span>
      ))}
    </div>
  );
}

/** What kind a sent file is, from its media type (the snapshot has no kind). */
export function kindOf(mediaType: string): FileKind | undefined {
  if (mediaType === "application/pdf") return "pdf";
  if (mediaType.startsWith("text/") || ["application/json", "application/yaml", "application/xml"].includes(mediaType)) return "text";
  if (mediaType === "application/zip") return "zip";
  if (mediaType.startsWith("image/")) return "image";
  if (mediaType.includes("officedocument") || mediaType.includes("opendocument")) return "office";
  return undefined;
}

/**
 * The files of a sent message or answer (`chatId`: whose attachments they are): download for
 * every file, Preview for text and PDF. A deleted file's link answers 404 ("attachment deleted").
 */
export function SentFileChips({ chatId, files }: { chatId: string; files: ChatFile[] }) {
  if (files.length === 0) return null;
  const script = files.some((f) => isScriptLike(f.name));
  return (
    <div className="file-chips sent">
      {files.map((f) => {
        const kind = kindOf(f.media_type);
        return (
          <span key={f.label} className="file-chip ready" title={`${f.label}: ${f.name} (${f.media_type})`}>
            <Badge name={f.name} kind={kind} />
            <a className="file-chip-name" href={attachmentUrl(chatId, f.id)} download={f.name}>
              {f.name}
            </a>
            <span className="file-chip-meta">
              {f.label} · {formatSize(f.size)}
            </span>
            {canPreview(kind) && (
              <a className="file-chip-preview" href={attachmentUrl(chatId, f.id, true)} target="_blank" rel="noreferrer">
                Preview
              </a>
            )}
          </span>
        );
      })}
      {script && <span className="muted tiny">Script files are downloaded, not opened.</span>}
    </div>
  );
}
