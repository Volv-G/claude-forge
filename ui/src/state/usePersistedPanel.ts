import { useCallback, useRef, useState } from "react";
import { parseMobileView, parsePanelWidth, type MobileView } from "../util/panel";

const keepWidth = (w: number) => w;

/**
 * The persisted layout state of a chat + side-panel page: the mobile view and the panel width, each in localStorage
 * under its own key. `page` goes on the page element (its `--pp-w` variable is cleared when the width resets);
 * `clampStored` limits the width written to storage.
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
  const commitWidth = useCallback(
    (w: number | null) => {
      if (w === null) {
        localStorage.removeItem(keys.width);
        page.current?.style.removeProperty("--pp-w");
      } else localStorage.setItem(keys.width, String(clampStored(w, page.current?.clientWidth ?? window.innerWidth)));
      setPanelWidth(w);
    },
    [keys.width, clampStored],
  );
  return { page, view, setView, panelWidth, commitWidth };
}
