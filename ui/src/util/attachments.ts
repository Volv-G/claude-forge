/**
 * File attachments of chat messages and answers (docs/design/file-attachments.md): which files
 * a paste, drop or pick brings, which go the image way and which become file chips, sizes,
 * type icons and the quick checks before an upload. Pure, so node:test can check it; the
 * server decides (extension AND content) and its refusal message is shown as is.
 */
import { isAcceptedImage } from "./images.ts";

/** What a paste handler reads of `ClipboardEvent.clipboardData`. */
export interface ClipboardLike {
  items: ArrayLike<{ kind: string; type: string; getAsFile(): File | null }>;
  getData(format: string): string;
}

/** The kinds the server gives attachments. */
export type FileKind = "text" | "pdf" | "office" | "zip" | "image" | "other";

/** A project's attachment limits (`Project.attachments`; defaults when unset). */
export interface AttachmentLimits {
  max_file_mb: number;
  max_message_mb: number;
  max_files_per_message: number;
  max_project_mb: number;
  /** Files one interactive page may hold. */
  max_files_per_page: number;
  /** All files of one interactive page together, in MB. */
  max_page_mb: number;
  allow?: string[];
  deny?: string[];
}

export const DEFAULT_LIMITS: AttachmentLimits = { max_file_mb: 25, max_message_mb: 50, max_files_per_message: 10, max_project_mb: 1024, max_files_per_page: 50, max_page_mb: 200 };

/** Mirrors the server's built-in deny list (`attachments/policy.rs`): programs and scripts Windows runs directly. */
export const BUILTIN_DENY = [
  "exe", "dll", "sys", "drv", "msi", "msp", "msix", "appx", "appxbundle", "bat", "cmd", "com", "scr", "pif", "cpl", "ps1", "psm1", "psd1", "vbs", "vbe", "jse", "wsf", "wsh", "hta", "lnk", "url",
  "reg", "jar", "inf", "scf", "gadget", "application", "msc",
];

/** Source code extensions (they get the code icon and the "downloaded, not opened" hint). */
export const CODE_EXTENSIONS = [
  "rs", "py", "ts", "tsx", "js", "mjs", "cjs", "jsx", "go", "java", "kt", "c", "h", "cpp", "hpp", "cs", "rb", "php", "swift", "scala", "sql", "sh", "css", "scss", "less", "vue", "svelte", "r", "lua",
  "dart", "proto", "graphql", "diff", "patch", "ps1", "psm1", "bat", "cmd", "vbs",
];

/** The lowercase last extension of a file name (`""` without one): `cv.pdf.exe` -> `exe`. */
export function fileExt(name: string): string {
  const base = name.split(/[\\/]/).pop() ?? "";
  const i = base.lastIndexOf(".");
  return i > 0 ? base.slice(i + 1).toLowerCase() : "";
}

/** Split picked, pasted or dropped files: accepted images go the image way (thumbnails, image blocks), the rest become attachments. */
export function splitFiles<F extends { type: string; name: string }>(files: ArrayLike<F>): { images: F[]; files: F[] } {
  const images: F[] = [];
  const rest: F[] = [];
  for (const f of Array.from(files)) (isAcceptedImage(f) ? images : rest).push(f);
  return { images, files: rest };
}

/**
 * The files of a paste. Images are left out when the clipboard has text too (copied from a
 * document, which also puts a picture of it on the clipboard: it pastes as text); other files
 * are kept.
 */
export function pastedFiles(data: ClipboardLike): File[] {
  const files = Array.from(data.items)
    .filter((i) => i.kind === "file")
    .map((i) => i.getAsFile())
    .filter((f): f is File => !!f);
  if (files.length === 0) return [];
  const hasText = !!data.getData("text/plain");
  return hasText ? files.filter((f) => !f.type.startsWith("image/")) : files;
}

/** The files of a drop (all of them: images and documents). */
export function droppedFiles<F>(data: { files: ArrayLike<F> }): F[] {
  return Array.from(data.files);
}

/** `512 B`, `2.1 KB`, `182 KB`, `3.4 MB` (like the server's descriptions). */
export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return kb < 10 ? `${kb.toFixed(1)} KB` : `${Math.round(kb)} KB`;
  const mb = kb / 1024;
  return mb < 1024 ? `${mb.toFixed(1)} MB` : `${(mb / 1024).toFixed(1)} GB`;
}

export type FileIcon = "pdf" | "doc" | "sheet" | "slides" | "archive" | "code" | "image" | "text" | "generic";

/** The icon of a file, from its extension (and the server's kind when known). */
export function fileIcon(nameOrExt: string, kind?: FileKind): FileIcon {
  const ext = nameOrExt.includes(".") ? fileExt(nameOrExt) : nameOrExt.toLowerCase();
  if (ext === "pdf" || kind === "pdf") return "pdf";
  if (["docx", "odt", "doc", "rtf"].includes(ext)) return "doc";
  if (["xlsx", "ods", "xls", "csv", "tsv"].includes(ext)) return "sheet";
  if (["pptx", "odp", "ppt"].includes(ext)) return "slides";
  if (["zip", "7z", "tar", "gz"].includes(ext) || kind === "zip") return "archive";
  if (CODE_EXTENSIONS.includes(ext)) return "code";
  if (["png", "jpg", "jpeg", "gif", "webp"].includes(ext) || kind === "image") return "image";
  if (kind === "text" || ["txt", "md", "markdown", "json", "jsonl", "yaml", "yml", "xml", "html", "htm", "log", "ini", "toml", "cfg", "conf", ""].includes(ext)) return "text";
  return "generic";
}

/** The short type badge shown on a chip (no icon font or images needed). */
export const ICON_BADGE: Record<FileIcon, string> = {
  pdf: "PDF",
  doc: "DOC",
  sheet: "XLS",
  slides: "PPT",
  archive: "ZIP",
  code: "</>",
  image: "IMG",
  text: "TXT",
  generic: "FILE",
};

/** Lowest `file-N` (N >= 1) not in use. */
export function nextFileLabel(used: string[]): string {
  let n = 1;
  while (used.includes(`file-${n}`)) n++;
  return `file-${n}`;
}

/** Text and PDF files can be previewed in the browser (`?inline=1`); everything else downloads. */
export function canPreview(kind: FileKind | undefined): boolean {
  return kind === "text" || kind === "pdf";
}

/** Code and script files: shown with a hint that they are downloaded, never opened or run. */
export function isScriptLike(name: string): boolean {
  const ext = fileExt(name);
  return CODE_EXTENSIONS.includes(ext) || BUILTIN_DENY.includes(ext);
}

/**
 * The quick check before uploading a file to a message that already has `current` files of
 * `currentBytes` together: null when it may go up (the server still decides), else the message.
 */
export function checkBeforeUpload(file: { name: string; size: number }, limits: AttachmentLimits = DEFAULT_LIMITS, current = 0, currentBytes = 0): string | null {
  const ext = fileExt(file.name);
  const deny = (limits.deny ?? []).map((e) => e.toLowerCase());
  const allow = (limits.allow ?? []).map((e) => e.toLowerCase());
  if (deny.includes(ext)) return `\`${file.name}\` was refused: this project doesn't accept .${ext} files.`;
  if (BUILTIN_DENY.includes(ext) && !allow.includes(ext)) {
    return `\`${file.name}\` was refused: executable and script files (.${ext}) can't be attached. A project admin can allow the type in the project settings.`;
  }
  if (file.size === 0) return `\`${file.name}\` is empty.`;
  if (file.size > limits.max_file_mb * 1024 * 1024) return `\`${file.name}\` is larger than ${limits.max_file_mb} MB, the limit per file.`;
  if (current + 1 > limits.max_files_per_message) return `At most ${limits.max_files_per_message} files per message.`;
  if (currentBytes + file.size > limits.max_message_mb * 1024 * 1024) return `The files of one message can't exceed ${limits.max_message_mb} MB together.`;
  return null;
}
