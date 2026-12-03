import { useEffect, useRef, useState } from "react";

export type MenuItem = { key: string; text: string; onSelect: () => void; danger?: boolean; disabled?: boolean };

/** Compact "⋯" button with a dropdown of actions; closes on outside click, Esc and after choosing. */
export function RowMenu({ label, items }: { label: string; items: MenuItem[] }) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const enabledItems = () => Array.from(box.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)') ?? []);
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (box.current && !box.current.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    enabledItems()[0]?.focus();
    return () => document.removeEventListener("mousedown", onDown);
  }, [open]);
  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "Escape" && open) {
      setOpen(false);
      box.current?.querySelector<HTMLButtonElement>(".row-menu-btn")?.focus();
      e.stopPropagation();
    } else if (open && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
      const els = enabledItems();
      if (els.length === 0) return;
      const i = els.indexOf(document.activeElement as HTMLButtonElement);
      els[(i + (e.key === "ArrowDown" ? 1 : els.length - 1)) % els.length].focus();
      e.preventDefault();
    } else if (e.key === "Tab") setOpen(false);
  };
  return (
    <div className="row-menu" ref={box} onKeyDown={onKey}>
      <button className="row-menu-btn" aria-label={label} title={label} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        ⋯
      </button>
      {open && (
        <div className="row-menu-pop" role="menu" aria-label={label}>
          {items.map((it) => (
            <button
              key={it.key}
              role="menuitem"
              className={`row-menu-item${it.danger ? " danger" : ""}`}
              disabled={it.disabled}
              onClick={() => {
                setOpen(false);
                // The menu unmounts with the focused item: hand focus back to the button.
                box.current?.querySelector<HTMLButtonElement>(".row-menu-btn")?.focus();
                it.onSelect();
              }}
            >
              {it.text}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
