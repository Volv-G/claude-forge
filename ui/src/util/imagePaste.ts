/**
 * Which images a paste or a drop brings, for every text box that takes images (the chat
 * composer, the answer to a question). Pure: takes the parts of ClipboardEvent /
 * DragEvent data it reads, so node:test can check it.
 */

/** What a paste handler reads of `ClipboardEvent.clipboardData`. */
export interface ClipboardLike {
  items: ArrayLike<{ kind: string; type: string; getAsFile(): File | null }>;
  getData(format: string): string;
}

/** What a drop handler reads of `DragEvent.dataTransfer`. */
export interface DropLike {
  files: ArrayLike<{ type: string; name: string }>;
}

/**
 * The image files of a paste. Empty when the clipboard has text too (e.g. copied from a
 * document, which also puts a picture of it on the clipboard): then it pastes as text.
 */
export function pastedImages(data: ClipboardLike): File[] {
  const files = Array.from(data.items)
    .filter((i) => i.kind === "file" && i.type.startsWith("image/"))
    .map((i) => i.getAsFile())
    .filter((f): f is File => !!f);
  if (files.length === 0 || data.getData("text/plain")) return [];
  return files;
}

/** The image files of a drop: by MIME type, or by extension when the type is empty. */
export function droppedImages<F extends { type: string; name: string }>(data: { files: ArrayLike<F> }): F[] {
  return Array.from(data.files).filter((f) => f.type.startsWith("image/") || /\.(png|jpe?g|gif|webp|heic|heif)$/i.test(f.name));
}

/** A drag carries files (so the box shows its drop state and accepts the drop). */
export function dragHasFiles(types: ArrayLike<string>): boolean {
  return Array.from(types).includes("Files");
}
