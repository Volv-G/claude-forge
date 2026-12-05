/** Where the "⋯" button of a message sits (viewport px, for `position: fixed`). */
export interface MenuAnchor {
  seq: number;
  top: number;
  right: number;
}

/** The "⋯" message menu: which message the button is on, and whether its popup is open. */
export interface MessageMenuState {
  at: MenuAnchor | null;
  open: boolean;
}

export type MessageMenuEvent =
  /** The pointer is over (or a finger tapped) message `anchor`. */
  | { type: "hover"; anchor: MenuAnchor }
  /** The pointer left the messages (after a grace delay). */
  | { type: "leave" }
  /** The "⋯" button was clicked. */
  | { type: "toggle" }
  /** An item was chosen, Escape was pressed, or the user clicked outside the menu. */
  | { type: "close" }
  /** Something scrolled: `anchor` is the button's new place on the same message, null when it is gone. */
  | { type: "scroll"; anchor: MenuAnchor | null };

export const closedMenu: MessageMenuState = { at: null, open: false };

/**
 * The open/close logic of the message menu. Once open, the menu stays put (pointer movement over
 * other messages or the gap to the popup doesn't move or close it) until an item is chosen, Escape
 * is pressed or the user clicks outside; while closed, the button follows the pointer.
 */
export function messageMenuReducer(s: MessageMenuState, e: MessageMenuEvent): MessageMenuState {
  switch (e.type) {
    case "hover":
      if (s.open) return s;
      return s.at?.seq === e.anchor.seq ? s : { at: e.anchor, open: false };
    case "leave":
      return s.open || !s.at ? s : closedMenu;
    case "toggle":
      return s.at ? { ...s, open: !s.open } : s;
    case "close":
      return s.at || s.open ? closedMenu : s;
    case "scroll":
      if (!s.at) return s;
      if (s.open && e.anchor && e.anchor.seq === s.at.seq) return { at: e.anchor, open: true };
      return closedMenu;
  }
}
