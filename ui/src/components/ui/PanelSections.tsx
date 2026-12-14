import { useCallback, useMemo, useState } from "react";
import { RowMenu } from "./RowMenu";
import {
  dropOn,
  loadLayout,
  moveBy,
  orderedIds,
  resetLayout,
  saveLayout,
  toggleCollapsed,
  type PanelLayout,
} from "../../util/panelLayout";

export type PanelSectionDef = {
  id: string;
  title: React.ReactNode;
  /** Count or badge, shown in the header even while collapsed. */
  badge?: React.ReactNode;
  /** Section is not shown at all (no layout slot). */
  hidden?: boolean;
  /** Buttons in the header (e.g. "+ New"): beside the toggle, not inside it, so clicking them never collapses the section. */
  actions?: React.ReactNode;
  content: React.ReactNode;
};

const storage = (): Storage | null => {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
};

/** Collapsible, reorderable sections (drag handle, or "Move up/down" in the header menu). Layout persists under `storageKey`. */
export function PanelSections({ storageKey, sections }: { storageKey: string; sections: PanelSectionDef[] }) {
  const [layout, setLayout] = useState<PanelLayout>(() => loadLayout(storage(), storageKey));
  const [dragging, setDragging] = useState<string | null>(null);
  const [over, setOver] = useState<string | null>(null);
  const shown = sections.filter((s) => !s.hidden);
  const ids = useMemo(() => shown.map((s) => s.id), [shown.map((s) => s.id).join("\n")]);
  const order = orderedIds(ids, layout.order);
  const byId = new Map(shown.map((s) => [s.id, s]));

  const update = useCallback(
    (next: PanelLayout) => {
      setLayout(next);
      saveLayout(storage(), storageKey, next);
    },
    [storageKey],
  );

  return (
      <div className="psec-list">
        {order.map((id, i) => {
          const s = byId.get(id)!;
          const collapsed = layout.collapsed.includes(id);
          return (
            <section
              key={id}
              className={`psec${collapsed ? " collapsed" : ""}${over === id && dragging && dragging !== id ? " drop-target" : ""}${dragging === id ? " dragging" : ""}`}
              onDragOver={(e) => {
                if (!dragging) return;
                e.preventDefault();
                setOver(id);
              }}
              onDragLeave={() => setOver((o) => (o === id ? null : o))}
              onDrop={(e) => {
                e.preventDefault();
                if (dragging) update(dropOn(layout, ids, dragging, id));
                setDragging(null);
                setOver(null);
              }}
            >
              <div className="psec-head">
                <span
                  className="psec-handle"
                  draggable
                  title="Drag to reorder"
                  aria-hidden="true"
                  onDragStart={(e) => {
                    e.dataTransfer.effectAllowed = "move";
                    e.dataTransfer.setData("text/plain", id);
                    setDragging(id);
                  }}
                  onDragEnd={() => {
                    setDragging(null);
                    setOver(null);
                  }}
                >
                  ⠿
                </span>
                <button className="psec-toggle" aria-expanded={!collapsed} aria-controls={`psec-body-${id}`} onClick={() => update(toggleCollapsed(layout, id))}>
                  <span className="psec-chev" aria-hidden="true">{collapsed ? "▸" : "▾"}</span>
                  <span className="psec-title">{s.title}</span>
                  {s.badge != null && s.badge !== false && <span className="psec-badge">{s.badge}</span>}
                </button>
                {s.actions}
                <RowMenu
                  label="Section options"
                  items={[
                    { key: "up", text: "Move up", disabled: i === 0, onSelect: () => update(moveBy(layout, ids, id, -1)) },
                    { key: "down", text: "Move down", disabled: i === order.length - 1, onSelect: () => update(moveBy(layout, ids, id, 1)) },
                    { key: "reset", text: "Reset layout", onSelect: () => update(resetLayout()) },
                  ]}
                />
              </div>
              <div className="psec-body" id={`psec-body-${id}`} hidden={collapsed}>
                {s.content}
              </div>
            </section>
          );
        })}
      </div>
  );
}

