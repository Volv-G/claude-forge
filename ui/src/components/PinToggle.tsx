import type { PinView } from "../api/types";

/** "📌 Pin" / "📌 Pinned": one button that pins a thing, or unpins it when it already is. */
export function PinToggle({ pinned, onPin, onUnpin, what }: { pinned: PinView | null; onPin: () => void; onUnpin: (id: string) => void; what: string }) {
  return pinned ? (
    <button className="btn small pin-toggle on" title={`Pinned (${pinned.title}). Click to unpin the ${what}.`} aria-pressed="true" onClick={() => onUnpin(pinned.id)}>
      📌 Pinned
    </button>
  ) : (
    <button className="btn small pin-toggle" title={`Pin this ${what} to the project's list`} aria-pressed="false" onClick={onPin}>
      📌 Pin
    </button>
  );
}
