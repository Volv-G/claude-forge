import { createContext, useCallback, useContext, useEffect, useMemo, useReducer, useRef, useState } from "react";
import { api } from "../../api/client";
import type { PinScope, PinView } from "../../api/types";
import { usePolling } from "../../state/usePolling";
import { copyText } from "../../util/format";
import { type MenuAnchor, closedMenu, messageMenuReducer } from "../../util/messageMenu";
import { HIGHLIGHT_MS, messageOf, pinnedMessages } from "../../util/messages";
import { PINS_CHANGED, absoluteLink, announcePinsChanged } from "../../util/pins";
import { chatMsgHref } from "../../util/routes";

/** What the messages of a chat know about pins: which are pinned, what the user may do, which one a link points at. */
export interface ChatPins {
  pinned: Map<number, PinView>;
  canPin: boolean;
  /** The `?msg=` seq of the link that opened the chat (notice groups open for it). */
  focus: number | null;
  pin: (seq: number) => Promise<void>;
  unpin: (seq: number) => Promise<void>;
  copyLink: (seq: number) => void;
}

const none: ChatPins = { pinned: new Map(), canPin: false, focus: null, pin: async () => {}, unpin: async () => {}, copyLink: () => {} };
export const ChatPinsContext = createContext<ChatPins>(none);

/** The pins of one chat's messages, with the actions on them. `scope` is the list pins go to. */
export function useChatPins(chatId: string, scope: PinScope, canPin: boolean, focus: number | null, onError: (m: string | null) => void): ChatPins {
  const [pins, setPins] = useState<PinView[]>([]);
  const key = scope === "overseer" ? "overseer" : scope.project;
  const reload = usePolling(
    () => api.pins(scope, { kind: "chat_message" }),
    { onData: (r) => setPins(r.pins), onError: () => {}, onReset: () => setPins([]) },
    [key],
  );
  useEffect(() => {
    window.addEventListener(PINS_CHANGED, reload);
    return () => window.removeEventListener(PINS_CHANGED, reload);
  }, [reload]);
  const pinned = useMemo(() => pinnedMessages(pins, chatId), [pins, chatId]);
  const latest = useRef(pinned);
  latest.current = pinned;
  const linkOf = useCallback((seq: number) => absoluteLink(chatMsgHref(chatId, seq), window.location), [chatId]);
  const pin = useCallback(
    async (seq: number) => {
      try {
        onError(null);
        await api.pin(scope, { ref: linkOf(seq) });
        announcePinsChanged();
      } catch (e) {
        onError((e as Error).message);
      }
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [key, linkOf, onError],
  );
  const unpin = useCallback(
    async (seq: number) => {
      const p = latest.current.get(seq);
      if (!p) return;
      try {
        onError(null);
        await api.unpin(scope, p.id);
        announcePinsChanged();
      } catch (e) {
        onError((e as Error).message);
      }
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [key, onError],
  );
  const copyLink = useCallback((seq: number) => copyText(linkOf(seq)), [linkOf]);
  return useMemo(() => ({ pinned, canPin, focus, pin, unpin, copyLink }), [pinned, canPin, focus, pin, unpin, copyLink]);
}

/** Scroll to message `seq` of the chat in `root`, centre it and flash it; retries while the element isn't there yet (a notice group opening). Returns a cleanup. */
export function focusMessage(root: HTMLElement | null, seq: number): () => void {
  let tries = 0;
  let raf = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let marked: Element | null = null;
  const attempt = () => {
    const el = root?.querySelector(`[data-msg="${seq}"]`);
    if (el) {
      el.scrollIntoView({ block: "center" });
      el.classList.add("chat-highlight");
      marked = el;
      timer = setTimeout(() => el.classList.remove("chat-highlight"), HIGHLIGHT_MS);
    } else if (tries++ < 20) raf = requestAnimationFrame(attempt);
  };
  attempt();
  return () => {
    cancelAnimationFrame(raf);
    if (timer) clearTimeout(timer);
    marked?.classList.remove("chat-highlight");
  };
}

/** The place of the "⋯" button on message element `el` (its top right corner). */
function anchorOf(el: Element, seq: number): MenuAnchor {
  const r = el.getBoundingClientRect();
  return { seq, top: Math.max(r.top, 0) + 2, right: window.innerWidth - r.right + 2 };
}

/**
 * One "⋯" button that follows the message under the pointer (or the one just tapped) with
 * Pin / Copy link / Unpin. It finds the message with the same `messageOf` lookup as the selection
 * menu, so there is one menu per message, not one per kind of bubble. Once its menu is open it stays
 * open (see `messageMenuReducer`) until an item is chosen, Escape is pressed or the user clicks outside.
 */
export function MessageActions({ ctx, pinnable }: { ctx: ChatPins; /** Which messages get the menu (default: every `data-msg` element). */ pinnable?: (el: Element) => boolean }) {
  const [state, dispatch] = useReducer(messageMenuReducer, closedMenu);
  const { at, open } = state;
  const box = useRef<HTMLDivElement>(null);
  const hideTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  // The listeners below are registered once: they read the current state and props through refs.
  const current = useRef(state);
  current.current = state;
  const anchored = useRef<Element | null>(null);
  const filter = useRef(pinnable);
  filter.current = pinnable;

  useEffect(() => {
    const inBox = (target: EventTarget | null) => !!box.current && target instanceof Node && box.current.contains(target);
    const show = (target: EventTarget | null) => {
      clearTimeout(hideTimer.current);
      if (inBox(target) || current.current.open) return;
      const m = messageOf(target as Node | null);
      if (!m || (filter.current && !filter.current(m.el))) {
        // Leave a moment to move the pointer onto the button.
        hideTimer.current = setTimeout(() => dispatch({ type: "leave" }), 250);
        return;
      }
      if (current.current.at?.seq !== m.seq) anchored.current = m.el;
      dispatch({ type: "hover", anchor: anchorOf(m.el, m.seq) });
    };
    const onOver = (e: PointerEvent) => e.pointerType !== "touch" && show(e.target);
    const onTap = (e: PointerEvent) => e.pointerType === "touch" && show(e.target);
    // A press outside the open menu closes it (a tap on another message then moves the button there).
    const onDown = (e: PointerEvent) => current.current.open && !inBox(e.target) && dispatch({ type: "close" });
    const onScroll = (e: Event) => {
      if (inBox(e.target)) return;
      const { at: a, open: o } = current.current;
      const el = anchored.current;
      let anchor: MenuAnchor | null = null;
      if (a && o && el?.isConnected) {
        const r = el.getBoundingClientRect();
        if (r.bottom > 0 && r.top < window.innerHeight) anchor = anchorOf(el, a.seq);
      }
      dispatch({ type: "scroll", anchor });
    };
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && dispatch({ type: "close" });
    document.addEventListener("pointerover", onOver);
    document.addEventListener("pointerup", onTap);
    document.addEventListener("pointerdown", onDown);
    window.addEventListener("scroll", onScroll, true);
    document.addEventListener("keydown", onKey);
    return () => {
      clearTimeout(hideTimer.current);
      document.removeEventListener("pointerover", onOver);
      document.removeEventListener("pointerup", onTap);
      document.removeEventListener("pointerdown", onDown);
      window.removeEventListener("scroll", onScroll, true);
      document.removeEventListener("keydown", onKey);
    };
  }, []);

  if (!at) return null;
  const pinned = ctx.pinned.has(at.seq);
  const choose = (fn: () => void) => () => {
    dispatch({ type: "close" });
    fn();
  };
  return (
    <div ref={box} className="msg-actions" style={{ top: at.top, right: at.right }} onPointerEnter={() => clearTimeout(hideTimer.current)}>
      <button className="msg-actions-btn" aria-label={`Actions for message ${at.seq}`} aria-haspopup="menu" aria-expanded={open} onClick={() => dispatch({ type: "toggle" })}>
        ⋯
      </button>
      {open && (
        <div className="msg-actions-pop" role="menu" aria-label={`Message ${at.seq}`}>
          {ctx.canPin && !pinned && (
            <button role="menuitem" onClick={choose(() => void ctx.pin(at.seq))}>
              Pin
            </button>
          )}
          <button role="menuitem" onClick={choose(() => ctx.copyLink(at.seq))}>
            Copy link
          </button>
          {ctx.canPin && pinned && (
            <button role="menuitem" onClick={choose(() => void ctx.unpin(at.seq))}>
              Unpin
            </button>
          )}
        </div>
      )}
    </div>
  );
}



/** The corner mark of a message that is pinned. */
export function PinMark({ seq }: { seq: number }) {
  const { pinned } = useContext(ChatPinsContext);
  const pin = pinned.get(seq);
  return pin ? (
    <span className="msg-pin" title={`Pinned: ${pin.title}`} aria-label="Pinned">
      📌
    </span>
  ) : null;
}
