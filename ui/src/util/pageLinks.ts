/**
 * A page share link (`<prefix>/p/<project>/<page>/<secret>` on this app's origin)
 * as the in-app route `#/projects/<project>/pages/<page>`, so links in chat open
 * the page inside Forge. `null` for anything else (other origins, other paths).
 */
export function inAppPageRoute(href: string | undefined, origin: string, base: string): string | null {
  if (!href) return null;
  let u: URL;
  try {
    u = new URL(href, base);
  } catch {
    return null;
  }
  if (u.origin !== origin) return null;
  const m = u.pathname.match(/\/p\/([^/]+)\/([^/]+)\/[^/]+\/?$/);
  return m ? `#/projects/${m[1]}/pages/${m[2]}` : null;
}
