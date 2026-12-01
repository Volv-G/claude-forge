/**
 * A short, readable message for an error response that isn't Forge's JSON
 * (typically an HTML error page from a reverse proxy such as IIS).
 */
export function plainErrorMessage(status: number, statusText: string, body: string): string {
  if (status === 413) return "The upload is larger than the web server allows (HTTP 413).";
  const head = `HTTP ${status}${statusText ? " " + statusText : ""}`;
  const trimmed = body.trim();
  if (!trimmed) return head;
  let detail = "";
  if (/<\s*(!doctype|html|head|body|title)\b/i.test(trimmed)) {
    const m = /<title[^>]*>([\s\S]*?)<\/title>/i.exec(trimmed);
    detail = m ? m[1].replace(/\s+/g, " ").trim() : "";
  } else {
    detail = trimmed.replace(/\s+/g, " ");
    if (detail.length > 200) detail = detail.slice(0, 200) + "…";
  }
  return detail && detail !== head ? `${head}: ${detail}` : head;
}
