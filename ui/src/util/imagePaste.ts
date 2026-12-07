/**
 * Which images a paste or a drop brings, for every text box that takes images (the chat
 * composer, the answer to a question). Thin wrappers over the attachment helpers
 * (`util/attachments.ts`), which also return the non-image files. Pure: takes the parts of
 * ClipboardEvent / DragEvent data it reads, so node:test can check it.
 */
import { pastedFiles, type ClipboardLike } from "./attachments.ts";

export type { ClipboardLike };

/** What a drop handler reads of `DragEvent.dataTransfer`. */
export interface DropLike {
  files: ArrayLike<{ type: string; name: string }>;
}

/**
 * The image files of a paste. Empty when the clipboard has text too (e.g. copied from a
 * document, which also puts a picture of it on the clipboard): then it pastes as text.
 */
export function pastedImages(data: ClipboardLike): File[] {
  return pastedFiles(data).filter((f) => f.type.startsWith("image/"));
}

/** The image files of a drop: by MIME type, or by extension when the type is empty. */
export function droppedImages<F extends { type: string; name: string }>(data: { files: ArrayLike<F> }): F[] {
  return Array.from(data.files).filter((f) => f.type.startsWith("image/") || /\.(png|jpe?g|gif|webp|heic|heif)$/i.test(f.name));
}

/** A drag carries files (so the box shows its drop state and accepts the drop). */
export function dragHasFiles(types: ArrayLike<string>): boolean {
  return Array.from(types).includes("Files");
}
