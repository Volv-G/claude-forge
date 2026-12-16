import { useCallback, useEffect, useRef, useState } from "react";
import { collapsedKey, isCollapseShortcut, parseCollapsed, parseMobileView, parsePanelWidth, type MobileView } from "../util/panel";

const keepWidth = (w: number) => w;

/**
 * The persisted layout state of a chat + side-panel page: the mobile view, the panel width and whether the panel is
 * collapsed, each in localStorage (the collapsed flag next to the width key). `page` goes on the page element (its
 * `--pp-w` variable is cleared when the width resets); `clampStored` limits the width written to storage.
 * Collapsing keeps the width, so reopening restores it; resizing reopens a collapsed panel; Ctrl+\ toggles it.
 */
export function usePersistedPanel(keys: { view: string; width: string }, clampStored: (w: number, pageWidth: number) => number = keepWidth) {
  const page = useRef<HTMLDivElement>(null);
  const [view, setViewState] = useState<MobileView>(() => parseMobileView(localStorage.getItem(keys.view)));
  const setView = useCallback(
    (v: MobileView) => {
      localStorage.setItem(keys.view, v);
      setViewState(v);
    },
    [keys.view],
  );
  const [panelWidth, setPanelWidth] = useState<number | null>(() => parsePanelWidth(localStorage.getItem(keys.width)));
  const [collapsed, setCollapsedState] = useState(() => parseCollapsed(localStorage.getItem(collapsedKey(keys.width))));
  const commitWidth = useCallback(
    (w: number | null) => {
      if (w === null) {
        localStorage.removeItem(keys.width);
        page.current?.style.removeProperty("--pp-w");
      } else localStorage.setItem(keys.width, String(clampStored(w, page.current?.clientWidth ?? window.innerWidth)));
      setPanelWidth(w);
      // Resizing reopens a collapsed panel.
      localStorage.removeItem(collapsedKey(keys.width));
      setCollapsedState(false);
    },
    [keys.width, clampStored],
  );
  const setCollapsed = useCallback(
    (c: boolean) => {
      if (c) localStorage.setItem(collapsedKey(keys.width), "1");
      else localStorage.removeItem(collapsedKey(keys.width));
      // A drag leaves a transient width on the page: back to the committed one.
      if (panelWidth) page.current?.style.setProperty("--pp-w", `${panelWidth}px`);
      else page.current?.style.removeProperty("--pp-w");
      setCollapsedState(c);
    },
    [keys.width, panelWidth],
  );
  const toggleCollapsed = useCallback(() => setCollapsed(!collapsed), [setCollapsed, collapsed]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!isCollapseShortcut(e)) return;
      e.preventDefault();
      toggleCollapsed();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [toggleCollapsed]);
  return { page, view, setView, panelWidth, commitWidth, collapsed, setCollapsed, toggleCollapsed };
}
