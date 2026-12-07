import { useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import { imageType, isAcceptedImage, prepareImage } from "../util/images";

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

/**
 * The images attached to a text box, uploaded to the chat images of `chatId` (a project, or
 * the overseer's `_overseer`): checked, downscaled and HEIC-converted by `prepareImage` first.
 * Everything resets when `chatId` changes. `onError` gets a user-facing message (null clears it).
 */
export function useImageUploads(chatId: string, onError: (message: string | null) => void) {
  const [images, setImages] = useState<Attached[]>([]);
  const chatRef = useRef(chatId);
  chatRef.current = chatId;

  const revoke = (list: Attached[]) => list.forEach((i) => URL.revokeObjectURL(i.preview));

  const clear = () =>
    setImages((old) => {
      revoke(old);
      return [];
    });

  useEffect(() => {
    clear();
    // Revoke the previews when the box goes away too.
    return clear;
  }, [chatId]);

  const patch = (label: string, p: Partial<Attached>) => setImages((old) => old.map((i) => (i.label === label ? { ...i, ...p } : i)));

  /** Attach and upload an image under `label`; false (with the error reported) when its type isn't accepted. */
  const add = (blob: Blob, label: string): boolean => {
    if (!isAcceptedImage(blob as Blob & { name?: string })) {
      const t = imageType(blob as Blob & { name?: string });
      onError(`Unsupported image type${t ? ` (${t})` : ""}: use PNG, JPEG, GIF or WebP.`);
      return false;
    }
    onError(null);
    const preview = URL.createObjectURL(blob);
    setImages((old) => [...old, { label, preview, state: "uploading" }]);
    const forChat = chatId;
    void (async () => {
      try {
        const ready = await prepareImage(blob);
        const up = await api.uploadChatImage(forChat, ready);
        if (chatRef.current === forChat) patch(label, { state: "ready", file: up.file });
      } catch (e) {
        if (chatRef.current === forChat) patch(label, { state: "error", error: (e as Error).message });
      }
    })();
    return true;
  };

  const remove = (label: string) =>
    setImages((old) => {
      const gone = old.find((i) => i.label === label);
      if (gone) URL.revokeObjectURL(gone.preview);
      return old.filter((i) => i.label !== label);
    });

  const uploading = images.some((i) => i.state === "uploading");
  const hasError = images.some((i) => i.state === "error");
  /** The uploaded images, as the API takes them. */
  const ready = images.filter((i) => i.state === "ready" && i.file).map((i) => ({ label: i.label, file: i.file! }));

  return { images, add, remove, clear, uploading, hasError, ready };
}
