import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { insertAtCursor } from "../util/projectRef";
import { insertQuote, removeImageMarker } from "../util/selection";

/**
 * The composer's draft text and its caret. The latest text lives in `textRef` too, for handlers that run several
 * times before a re-render (a paste with several images); `sel` is the caret last seen in the textarea.
 * Everything resets when `resetKey` (the chat) changes.
 */
export function useDraft(resetKey: string) {
  const [text, setText] = useState("");
  const ref = useRef<HTMLTextAreaElement>(null);
  const textRef = useRef("");
  /** Labels (`image-1`, ...) of the images attached to the draft. */
  const labelsRef = useRef<string[]>([]);
  const sel = useRef({ start: 0, end: 0 });
  const restoreCaret = useRef(false);
  const caretKnown = useRef(false);

  const clear = useCallback(() => {
    setText("");
    textRef.current = "";
    labelsRef.current = [];
    caretKnown.current = false;
    sel.current = { start: 0, end: 0 };
  }, []);

  useEffect(() => clear(), [resetKey, clear]);

  // Put the caret after an inserted marker.
  useLayoutEffect(() => {
    if (restoreCaret.current && ref.current) {
      restoreCaret.current = false;
      ref.current.setSelectionRange(sel.current.start, sel.current.end);
    }
  }, [text]);

  const readSelection = () => {
    const ta = ref.current;
    if (ta && document.activeElement === ta) {
      sel.current = { start: ta.selectionStart, end: ta.selectionEnd };
      caretKnown.current = true;
    }
  };

  /** The user typed: take the new text and the caret. */
  const onChange = (e: React.ChangeEvent<HTMLTextAreaElement>) => {
    textRef.current = e.target.value;
    sel.current = { start: e.target.selectionStart, end: e.target.selectionEnd };
    caretKnown.current = true;
    setText(e.target.value);
  };

  /** Insert `[image-N]` at the caret, replacing the selection, and put the caret after it. */
  const insertMarker = (label: string) => {
    const marker = `[${label}]`;
    const cur = textRef.current;
    const start = Math.min(sel.current.start, cur.length);
    const end = Math.min(Math.max(sel.current.end, start), cur.length);
    const next = cur.slice(0, start) + marker + cur.slice(end);
    textRef.current = next;
    sel.current = { start: start + marker.length, end: start + marker.length };
    restoreCaret.current = true;
    caretKnown.current = true;
    setText(next);
  };

  /** Insert a blockquote at the caret, put the caret after it and focus the textarea. */
  const quote = (md: string) => {
    const ta = ref.current;
    if (!ta) return;
    const cur = textRef.current;
    // The caret last seen in the textarea (it keeps no reliable one once the user selected text elsewhere);
    // a draft the user never put the caret in: the quote goes at the start of an empty draft, else at the end (on a new line).
    const end = cur.trim() === "" ? 0 : cur.length;
    const at = caretKnown.current ? sel.current : { start: end, end: cur.trim() === "" ? cur.length : end };
    const r = insertQuote(cur, at.start, at.end, md);
    textRef.current = r.value;
    sel.current = { start: r.caret, end: r.caret };
    restoreCaret.current = true;
    caretKnown.current = true;
    setText(r.value);
    ta.focus();
  };

  /** Insert inline text (a project reference) at the caret, replacing the selection; an untouched draft gets it at the end. */
  const insert = (t: string) => {
    const ta = ref.current;
    if (!ta) return;
    const cur = textRef.current;
    const at = caretKnown.current ? sel.current : { start: cur.length, end: cur.length };
    const r = insertAtCursor(cur, at.start, at.end, t);
    textRef.current = r.value;
    sel.current = { start: r.caret, end: r.caret };
    restoreCaret.current = true;
    caretKnown.current = true;
    setText(r.value);
    ta.focus();
  };

  /** Drop the image's marker from the text (the text no longer refers to an image that is not sent). */
  const removeMarker = (label: string) => {
    labelsRef.current = labelsRef.current.filter((l) => l !== label);
    const cur = textRef.current;
    const next = removeImageMarker(cur, label);
    if (next !== cur) {
      textRef.current = next;
      sel.current = { start: Math.min(sel.current.start, next.length), end: Math.min(sel.current.end, next.length) };
      setText(next);
    }
  };

  /** Before attaching picked files: keep the caret the textarea had; a draft never focused gets the markers on a new line. */
  const prepareAttach = () => {
    if (!caretKnown.current) {
      const cur = textRef.current;
      if (cur && !cur.endsWith("\n")) {
        textRef.current = cur + "\n";
        setText(textRef.current);
      }
      sel.current = { start: textRef.current.length, end: textRef.current.length };
    }
  };

  return { text, ref, labelsRef, clear, readSelection, onChange, insertMarker, quote, insert, removeMarker, prepareAttach };
}
