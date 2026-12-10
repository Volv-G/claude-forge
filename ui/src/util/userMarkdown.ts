import type { ChatImage } from "../api/types";

/**
 * The markdown of a user text (chat message or answer to a question): known `[image-N]` markers
 * become markdown images (`urlOf` gives the URL of an image file), unknown ones stay text, and
 * images the text doesn't mention follow it.
 */
export function userMarkdown(text: string, images: ChatImage[], urlOf: (file: string) => string): string {
  const byLabel = new Map(images.map((i) => [i.label, i]));
  const used = new Set<string>();
  const md = text.replace(/\[(image-\d+)\]/g, (whole, label: string) => {
    const i = byLabel.get(label);
    if (!i) return whole;
    used.add(label);
    return `![${label}](${urlOf(i.file)})`;
  });
  const tail = images
    .filter((i) => !used.has(i.label))
    .map((i) => `![${i.label}](${urlOf(i.file)})`)
    .join("\n\n");
  return tail ? `${md}\n\n${tail}` : md;
}
