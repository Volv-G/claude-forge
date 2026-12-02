/** The bits of a keydown event the Enter-to-send rule looks at. */
export interface EnterKeyInfo {
  key: string;
  shiftKey: boolean;
  ctrlKey?: boolean;
  altKey?: boolean;
  metaKey?: boolean;
  isComposing?: boolean;
}

/**
 * Enter (without Shift) sends; Shift+Enter is left alone so a textarea gets a
 * new line. Enter during an IME composition confirms the composition, so it
 * never sends. Ctrl/Alt/Meta combos are left alone too.
 */
export function isSendEnter(e: EnterKeyInfo): boolean {
  if (e.key !== "Enter") return false;
  if (e.shiftKey || e.ctrlKey || e.altKey || e.metaKey) return false;
  return !e.isComposing;
}
