import { useEffect, useSyncExternalStore } from "react";

/** Phones: keep in sync with the `max-width: 767px` media queries in mobile.css. */
const QUERY = "(max-width: 767px)";

export function useIsMobile(): boolean {
  return useSyncExternalStore(
    (cb) => {
      const m = window.matchMedia(QUERY);
      m.addEventListener("change", cb);
      return () => m.removeEventListener("change", cb);
    },
    () => window.matchMedia(QUERY).matches,
    () => false,
  );
}

/**
 * Track the visible viewport height in `--vvh`, so the app (and its pinned
 * composer) shrinks above the on-screen keyboard (iOS keeps the layout viewport
 * full-height when the keyboard opens; dvh alone does not follow it).
 */
export function useVisualViewportVar(): void {
  useEffect(() => {
    const vv = window.visualViewport;
    if (!vv) return;
    const root = document.documentElement;
    const sync = () => {
      root.style.setProperty("--vvh", `${Math.round(vv.height)}px`);
      // The browser may scroll the page to reveal the focused field; the app itself never scrolls.
      if (vv.offsetTop > 0 && window.matchMedia(QUERY).matches) window.scrollTo(0, 0);
    };
    sync();
    vv.addEventListener("resize", sync);
    vv.addEventListener("scroll", sync);
    return () => {
      vv.removeEventListener("resize", sync);
      vv.removeEventListener("scroll", sync);
      root.style.removeProperty("--vvh");
    };
  }, []);
}
