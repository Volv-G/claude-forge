/** Distance (px) from the bottom below which the chat counts as "at the bottom" (keeps following new messages). */
export const STICK_PX = 40;
/** Distance (px) from the bottom beyond which the "scroll to bottom" button shows. */
export const SHOW_JUMP_PX = 150;

export function distanceFromBottom(el: { scrollHeight: number; scrollTop: number; clientHeight: number }): number {
  return el.scrollHeight - el.scrollTop - el.clientHeight;
}

export const isStuck = (distance: number) => distance < STICK_PX;
export const showJumpButton = (distance: number) => distance > SHOW_JUMP_PX;

/** Messages that arrived since the user last was at the bottom. */
export const unseenCount = (total: number, seenAtBottom: number) => Math.max(0, total - seenAtBottom);
