/** Client-side preparation of pasted/dropped images for the chat. */

export const ACCEPTED_IMAGE_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"];
/** The server's limit is 5 MB; stay a little under it. */
export const MAX_UPLOAD_BYTES = 5 * 1024 * 1024 - 64 * 1024;
export const MAX_EDGE = 2000;

export const HEIC_TYPES = ["image/heic", "image/heif"];
export const HEIC_ERROR = "HEIC isn't supported by this browser - share as JPEG";

/** The MIME type of a picked file; iOS sometimes leaves it empty for HEIC, so fall back to the extension. */
export function imageType(f: { type: string; name?: string }): string {
  if (f.type) return f.type.toLowerCase();
  const m = /\.(heic|heif)$/i.exec(f.name ?? "");
  return m ? `image/${m[1].toLowerCase()}` : "";
}

export function isAcceptedImage(f: { type: string; name?: string }): boolean {
  const t = imageType(f);
  return ACCEPTED_IMAGE_TYPES.includes(t) || HEIC_TYPES.includes(t);
}

export function isImageFile(f: { type: string }): boolean {
  return f.type.startsWith("image/");
}

function toBlob(canvas: HTMLCanvasElement, type: string, quality?: number): Promise<Blob | null> {
  return new Promise((resolve) => canvas.toBlob(resolve, type, quality));
}

/**
 * Make an image fit the upload limit. Small images go up untouched. Images
 * whose longest edge exceeds 2000px are scaled down to 2000px; the result stays
 * PNG when it fits, else becomes JPEG (0.9, then 0.75). GIFs and WebPs are only
 * accepted as they are (re-encoding would lose animation).
 * Throws an Error with a user-facing message.
 */
export async function prepareImage(file: Blob): Promise<Blob> {
  const type = imageType(file as Blob & { name?: string });
  const heic = HEIC_TYPES.includes(type);
  if (!heic && !ACCEPTED_IMAGE_TYPES.includes(type)) {
    throw new Error(`Unsupported image type${type ? ` (${type})` : ""}: use PNG, JPEG, GIF or WebP.`);
  }
  if (type === "image/gif" || type === "image/webp") {
    if (file.size > MAX_UPLOAD_BYTES) throw new Error("This image is larger than 5 MB.");
    return file;
  }
  let bitmap: ImageBitmap;
  try {
    bitmap = await createImageBitmap(file);
  } catch {
    throw new Error(heic ? HEIC_ERROR : "This image could not be read.");
  }
  try {
    const longest = Math.max(bitmap.width, bitmap.height);
    if (!heic && longest <= MAX_EDGE && file.size <= MAX_UPLOAD_BYTES) return file;
    const scale = longest > MAX_EDGE ? MAX_EDGE / longest : 1;
    const w = Math.max(1, Math.round(bitmap.width * scale));
    const h = Math.max(1, Math.round(bitmap.height * scale));
    const canvas = document.createElement("canvas");
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("This image could not be processed.");
    ctx.drawImage(bitmap, 0, 0, w, h);
    const png = heic ? null : await toBlob(canvas, "image/png"); // HEIC always becomes JPEG
    if (png && png.size <= MAX_UPLOAD_BYTES) return png;
    // JPEG has no transparency: put the image on white.
    const flat = document.createElement("canvas");
    flat.width = w;
    flat.height = h;
    const fctx = flat.getContext("2d")!;
    fctx.fillStyle = "#fff";
    fctx.fillRect(0, 0, w, h);
    fctx.drawImage(bitmap, 0, 0, w, h);
    for (const q of [0.9, 0.75]) {
      const jpg = await toBlob(flat, "image/jpeg", q);
      if (jpg && jpg.size <= MAX_UPLOAD_BYTES) return jpg;
    }
    throw new Error("This image is too large even after downscaling.");
  } finally {
    bitmap.close();
  }
}

/** Lowest `image-N` (N >= 1) not in use. */
export function nextImageLabel(used: string[]): string {
  let n = 1;
  while (used.includes(`image-${n}`)) n++;
  return `image-${n}`;
}

/** Only Forge chat images (relative `api/projects/<id>/chat/images/<file>`) and data:/blob: URLs may load. */
export function isAllowedImageSrc(src: string): boolean {
  if (/^(data:image\/|blob:)/i.test(src)) return true;
  return /^(\.\/)?api\/projects\/[^/?#:]+\/chat\/images\/[^/?#]+$/.test(src);
}
