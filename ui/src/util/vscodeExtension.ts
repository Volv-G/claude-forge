/** Pure helpers of the VS Code extension dialog (user menu → VS Code extension). */

/** The extension's README (install, setup, commands). */
export const EXTENSION_README_URL = "https://github.com/Volv-G/claude-forge/tree/main/extensions/vscode#readme";

/**
 * This Forge's base URL as the extension wants it (`forge.url`): the page's address without the
 * hash route, query, `index.html` and trailing slash, e.g. `https://host/forge/#/projects/x` →
 * `https://host/forge`.
 */
export function forgeBaseUrl(href: string): string {
  const u = new URL(href);
  const path = u.pathname.replace(/index\.html$/, "").replace(/\/+$/, "");
  return `${u.origin}${path}`;
}

/** "84 KB", "1.2 MB" for the download's size. */
export function fmtBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}
