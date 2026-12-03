import { useEffect, useRef, useState } from "react";
import { clampPanelWidth, defaultPanelWidth, panelBounds } from "../../util/selection";

/**
 * The draggable border between the chat and the projects panel. While dragging
 * it only writes a CSS variable on the page (no React re-render of the chat);
 * the width is committed on release.
 */
export function PanelResizer({ page, width, onCommit }: { page: React.RefObject<HTMLDivElement | null>; width: number | null; onCommit: (w: number | null) => void }) {
  const [dragging, setDragging] = useState(false);
  const moved = useRef(false);
  const pageW = () => page.current?.clientWidth ?? window.innerWidth;
  const current = () => width ?? defaultPanelWidth(pageW());
  const [shown, setShown] = useState(() => clampPanelWidth(current(), pageW()));
  useEffect(() => {
    const sync = () => setShown(clampPanelWidth(current(), pageW()));
    sync();
    window.addEventListener("resize", sync);
    return () => window.removeEventListener("resize", sync);
  }, [width]); // eslint-disable-line react-hooks/exhaustive-deps
  const bounds = panelBounds(pageW());

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.currentTarget.focus();
    e.currentTarget.setPointerCapture(e.pointerId);
    moved.current = false;
    setDragging(true);
  };
  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragging || !page.current) return;
    const r = page.current.getBoundingClientRect();
    const w = clampPanelWidth(r.right - e.clientX, r.width);
    moved.current = true;
    page.current.style.setProperty("--pp-w", `${w}px`);
    setShown(w);
  };
  const end = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragging) return;
    setDragging(false);
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    if (moved.current) onCommit(shown);
  };
  const onKeyDown = (e: React.KeyboardEvent) => {
    const step = e.shiftKey ? 64 : 16;
    let w: number | null = null;
    if (e.key === "ArrowLeft") w = shown + step;
    else if (e.key === "ArrowRight") w = shown - step;
    else if (e.key === "Home") w = bounds.min;
    else if (e.key === "End") w = bounds.max;
    else if (e.key === "Enter") {
      e.preventDefault();
      onCommit(null);
      return;
    }
    if (w === null) return;
    e.preventDefault();
    onCommit(clampPanelWidth(w, pageW()));
  };
  return (
    <div
      className={`pp-resizer${dragging ? " dragging" : ""}`}
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize the projects panel (double-click or Enter to reset)"
      aria-valuemin={bounds.min}
      aria-valuemax={bounds.max}
      aria-valuenow={shown}
      tabIndex={0}
      title="Drag to resize · double-click to reset"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={end}
      onPointerCancel={end}
      onDoubleClick={() => onCommit(null)}
      onKeyDown={onKeyDown}
    />
  );
}
