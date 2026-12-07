import type { ReactNode } from "react";
import type { MobileView } from "../../util/panel";
export type { MobileView };

/** Phones show the chat and the project panel as two full-height views behind this segmented control. */
export function ViewSwitch({ view, onChange, labels = ["Chat", "Project"] }: { view: MobileView; onChange: (v: MobileView) => void; labels?: [ReactNode, ReactNode] }) {
  return (
    <div className="view-switch mob-only" role="tablist" aria-label="View">
      {(["chat", "project"] as const).map((v) => (
        <button key={v} role="tab" aria-selected={view === v} className={view === v ? "active" : ""} onClick={() => onChange(v)}>
          {v === "chat" ? labels[0] : labels[1]}
        </button>
      ))}
    </div>
  );
}
