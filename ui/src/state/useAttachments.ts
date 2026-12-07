import { useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import { imageType, isAcceptedImage, nextImageLabel, prepareImage } from "../util/images";
import { checkBeforeUpload, DEFAULT_LIMITS, nextFileLabel, splitFiles, type AttachmentLimits, type FileKind } from "../util/attachments";

/** An image attached to a text (a chat message, an answer): uploaded as soon as it is pasted or dropped. */
export interface Attached {
  /** `image-1`, ...: the text refers to it as `[image-1]`. */
  label: string;
  /** Local preview (object URL of what is being uploaded). */
  preview: string;
  state: "uploading" | "ready" | "error";
  /** Server file name once uploaded. */
  file?: string;
  error?: string;
}

/** A file (not an image) attached to a text: uploaded to the chat's attachments, shown as a chip. */
export interface AttachedFile {
  /** `file-1`, ...: the text refers to it as `[file-1]`. */
  label: string;
  name: string;
  size: number;
  state: "uploading" | "ready" | "error";
  /** The attachment id once uploaded. */
  id?: string;
  kind?: FileKind;
  error?: string;
}

/** The parts of `useDraft` that attaching uses: the labels in use and the `[label]` markers in the text. */
export interface DraftMarkers {
  labelsRef: React.RefObject<string[]>;
  insertMarker: (label: string) => void;
  removeMarker: (label: string) => void;
}

/**
 * The images and files attached to a text box of chat `chatId` (a project, or the overseer's
 * `_overseer`; "" = nothing can be attached). One path for paste, drop and the attach button:
 * accepted images are prepared (`prepareImage`) and uploaded as chat images, everything else
 * is checked (`checkBeforeUpload`) and uploaded to the chat's attachments. Each gets a label
 * and a `[label]` marker in the draft. Everything resets when `chatId` changes. `onError` gets
 * a user-facing message (null clears it).
 */
export function useAttachments(chatId: string, draft: DraftMarkers, onError: (message: string | null) => void) {
  const [images, setImages] = useState<Attached[]>([]);
  const [files, setFiles] = useState<AttachedFile[]>([]);
  const chatRef = useRef(chatId);
  chatRef.current = chatId;
  const filesRef = useRef<AttachedFile[]>([]);
  filesRef.current = files;
  const limits = useRef<AttachmentLimits>(DEFAULT_LIMITS);

  const revoke = (list: Attached[]) => list.forEach((i) => URL.revokeObjectURL(i.preview));

  const clear = () => {
    setImages((old) => {
      revoke(old);
      return [];
    });
    setFiles([]);
  };

  useEffect(() => {
    clear();
    limits.current = DEFAULT_LIMITS;
    // The project's limits for the quick checks (the server decides anyway).
    if (chatId) {
      api
        .attachments(chatId)
        .then((l) => {
          if (chatRef.current === chatId) limits.current = l.limits;
        })
        .catch(() => {});
    }
    // Revoke the previews when the box goes away too.
    return clear;
  }, [chatId]);

  const patchImage = (label: string, p: Partial<Attached>) => setImages((old) => old.map((i) => (i.label === label ? { ...i, ...p } : i)));
  const patchFile = (label: string, p: Partial<AttachedFile>) => setFiles((old) => old.map((f) => (f.label === label ? { ...f, ...p } : f)));

  const label = (next: (used: string[]) => string) => {
    const l = next(draft.labelsRef.current ?? []);
    draft.labelsRef.current = [...(draft.labelsRef.current ?? []), l];
    draft.insertMarker(l);
    return l;
  };

  const addImage = (blob: Blob): boolean => {
    if (!isAcceptedImage(blob as Blob & { name?: string })) {
      const t = imageType(blob as Blob & { name?: string });
      onError(`Unsupported image type${t ? ` (${t})` : ""}: use PNG, JPEG, GIF or WebP.`);
      return false;
    }
    const l = label(nextImageLabel);
    const preview = URL.createObjectURL(blob);
    setImages((old) => [...old, { label: l, preview, state: "uploading" }]);
    const forChat = chatId;
    void (async () => {
      try {
        const ready = await prepareImage(blob);
        const up = await api.uploadChatImage(forChat, ready);
        if (chatRef.current === forChat) patchImage(l, { state: "ready", file: up.file });
      } catch (e) {
        if (chatRef.current === forChat) patchImage(l, { state: "error", error: (e as Error).message });
      }
    })();
    return true;
  };

  const addFile = (file: File): boolean => {
    const current = filesRef.current;
    const refused = checkBeforeUpload(file, limits.current, current.length, current.reduce((n, f) => n + f.size, 0));
    if (refused) {
      onError(refused);
      return false;
    }
    const l = label(nextFileLabel);
    const entry: AttachedFile = { label: l, name: file.name, size: file.size, state: "uploading" };
    filesRef.current = [...current, entry];
    setFiles((old) => [...old, entry]);
    const forChat = chatId;
    void (async () => {
      try {
        const up = await api.uploadAttachment(forChat, file);
        if (chatRef.current === forChat) patchFile(l, { state: "ready", id: up.id, kind: up.kind, name: up.name, size: up.size });
        else void api.deleteAttachment(forChat, up.id).catch(() => {});
      } catch (e) {
        if (chatRef.current === forChat) patchFile(l, { state: "error", error: (e as Error).message });
      }
    })();
    return true;
  };

  /** Attach picked, pasted or dropped files: images the image way, the rest as files. */
  const add = (picked: File[]) => {
    if (!chatId) return;
    onError(null);
    const { images: imgs, files: rest } = splitFiles(picked);
    imgs.forEach(addImage);
    rest.forEach(addFile);
  };

  /** Remove an image or a file (and its marker); an uploaded file is deleted on the server too. */
  const remove = (l: string) => {
    setImages((old) => {
      const gone = old.find((i) => i.label === l);
      if (gone) URL.revokeObjectURL(gone.preview);
      return old.filter((i) => i.label !== l);
    });
    const gone = filesRef.current.find((f) => f.label === l);
    if (gone?.id) void api.deleteAttachment(chatId, gone.id).catch(() => {});
    filesRef.current = filesRef.current.filter((f) => f.label !== l);
    setFiles((old) => old.filter((f) => f.label !== l));
    draft.removeMarker(l);
  };

  const uploading = images.some((i) => i.state === "uploading") || files.some((f) => f.state === "uploading");
  const hasError = images.some((i) => i.state === "error") || files.some((f) => f.state === "error");
  /** The uploaded images and files, as the API takes them. */
  const ready = {
    images: images.filter((i) => i.state === "ready" && i.file).map((i) => ({ label: i.label, file: i.file! })),
    files: files.filter((f) => f.state === "ready" && f.id).map((f) => ({ label: f.label, id: f.id! })),
  };
  const empty = ready.images.length === 0 && ready.files.length === 0;

  return { images, files, add, remove, clear, uploading, hasError, ready, empty };
}
