/**
 * Chat messages in the DOM: the one lookup every message menu shares (the selection menu and the
 * per-message actions), and which entry a `?msg=` link should scroll to (docs/design/pins.md section 5).
 */
import type { PinView } from "../api/types";

export const MSG_SELECTOR = "[data-msg]";

/** The message element around `node` (a bubble, a Prime reply or a notice) and its seq. */
export function messageOf(node: Node | null): { el: Element; seq: number } | null {
  const start = node instanceof Element ? node : (node?.parentElement ?? null);
  const el = start?.closest(MSG_SELECTOR) ?? null;
  const seq = Number(el?.getAttribute("data-msg"));
  return el && Number.isInteger(seq) && seq > 0 ? { el, seq } : null;
}

/** Entry kinds that render with a `data-msg` (the others, like tool rows, aren't pinnable in v1). */
const MESSAGE_KINDS = new Set(["user_message", "agent_text", "notice"]);

export type Focus = { status: "found"; seq: number } | { status: "missing" };

/**
 * Where a link to message `seq` leads. A message that exists is itself; a tool row (or any entry
 * without a message element) scrolls to the nearest following message, else the nearest before it;
 * a seq the chat doesn't have is missing.
 */
export function resolveFocus(entries: { seq: number; kind: string }[], seq: number): Focus {
  const own = entries.find((e) => e.seq === seq);
  if (!own) return { status: "missing" };
  if (MESSAGE_KINDS.has(own.kind)) return { status: "found", seq };
  const after = entries.find((e) => e.seq > seq && MESSAGE_KINDS.has(e.kind));
  if (after) return { status: "found", seq: after.seq };
  const before = [...entries].reverse().find((e) => e.seq < seq && MESSAGE_KINDS.has(e.kind));
  return before ? { status: "found", seq: before.seq } : { status: "missing" };
}

/** The pins that point at messages of `chatId`, by seq. */
export function pinnedMessages(pins: PinView[], chatId: string): Map<number, PinView> {
  const m = new Map<number, PinView>();
  for (const p of pins) if (p.target.kind === "chat_message" && p.target.chat === chatId && !p.missing) m.set(p.target.seq, p);
  return m;
}

/** Seconds the highlight of a linked message stays. */
export const HIGHLIGHT_MS = 3000;
