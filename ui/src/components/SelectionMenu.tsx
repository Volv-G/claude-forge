import { useEffect, useRef, useState } from "react";
import { messageOf } from "../util/messages";
import { markdownForSelection, squashText } from "../util/selection";

interface Picked {
  seq: number;
  raw: string;
  markdown: string;
  x: number;
  top: number;
  bottom: number;
}



/** The text selection if it lies within ONE chat message (with its source), else null. */
function readSelection(sourceOf: (seq: number) => string | undefined): Picked | null {
  const sel = window.getSelection();
  if (!sel || sel.isCollapsed || sel.rangeCount === 0) return null;
  const range = sel.getRangeAt(0);
  const msg = messageOf(range.startContainer)?.el;
  if (!msg) return null;
  if (!msg.contains(range.endContainer)) {
    // A triple click ends at the start of the next block: fine when nothing is selected past the message.
    const past = document.createRange();
    past.setStart(msg, msg.childNodes.length);
    past.setEnd(range.endContainer, range.endOffset);
    if (past.toString().trim() !== "" || messageOf(range.endContainer)) return null;
  }
  const raw = sel.toString().trim();
  if (!raw) return null;
  const seq = Number(msg.getAttribute("data-msg"));
  const source = sourceOf(seq);
  if (source === undefined) return null;
  const before = document.createRange();
  before.selectNodeContents(msg);
  before.setEnd(range.startContainer, range.startOffset);
  const markdown = markdownForSelection(source, raw, squashText(before.toString()).length);
  const rect = range.getBoundingClientRect();
  return { seq, raw, markdown, x: rect.left + rect.width / 2, top: rect.top, bottom: rect.bottom };
}

async function copyText(text: string) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    document.execCommand("copy");
    ta.remove();
  }
}

/**
 * Floating menu near a selection inside one chat message: quote it into the
 * composer, or copy it as plain text / markdown. Hides on click elsewhere,
 * Esc, scroll and when the selection collapses.
 */
export function SelectionMenu({
  sourceOf,
  onQuote,
  canQuote,
  onPin,
}: {
  sourceOf: (seq: number) => string | undefined;
  onQuote: (markdown: string) => void;
  canQuote: boolean;
  /** Pin the message the selection is in (the same handler as the message's ⋯ menu); absent: no entry. */
  onPin?: (seq: number) => void;
}) {
  const [picked, setPicked] = useState<Picked | null>(null);
  const [copied, setCopied] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const pointerDown = useRef(false);
  const latest = useRef(sourceOf);
  latest.current = sourceOf;

  useEffect(() => {
    const update = () => {
      if (pointerDown.current) return;
      setCopied(null);
      setPicked(readSelection((s) => latest.current(s)));
    };
    const hide = () => setPicked(null);
    const onDown = (e: PointerEvent) => {
      if (box.current?.contains(e.target as Node)) return;
      pointerDown.current = true;
      hide();
    };
    const onUp = (e: PointerEvent) => {
      if (box.current?.contains(e.target as Node)) return;
      pointerDown.current = false;
      // After the browser has settled the selection (a click collapses it).
      setTimeout(update, 0);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") hide();
    };
    const onScroll = (e: Event) => {
      if (!box.current?.contains(e.target as Node)) hide();
    };
    document.addEventListener("selectionchange", update);
    document.addEventListener("pointerdown", onDown, true);
    document.addEventListener("pointerup", onUp, true);
    document.addEventListener("pointercancel", onUp, true);
    document.addEventListener("keydown", onKey);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", hide);
    return () => {
      document.removeEventListener("selectionchange", update);
      document.removeEventListener("pointerdown", onDown, true);
      document.removeEventListener("pointerup", onUp, true);
      document.removeEventListener("pointercancel", onUp, true);
      document.removeEventListener("keydown", onKey);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", hide);
    };
  }, []);

  if (!picked) return null;
  const W = onPin ? 330 : 250;
  const left = Math.min(Math.max(picked.x - W / 2, 8), window.innerWidth - W - 8);
  const above = picked.top > 44;
  const top = above ? picked.top - 38 : picked.bottom + 8;
  const style: React.CSSProperties = { left, top: Math.min(Math.max(top, 8), window.innerHeight - 44) };
  const done = (what: string, text: string) => {
    void copyText(text).then(() => {
      setCopied(what);
      setTimeout(() => setPicked(null), 700);
    });
  };
  return (
    <div
      ref={box}
      className="sel-menu"
      role="toolbar"
      aria-label="Selection actions"
      style={style}
      // Keep the selection (and Ctrl+C) alive: never take focus from it.
      onMouseDown={(e) => e.preventDefault()}
    >
      {canQuote && (
        <button
          onClick={() => {
            onQuote(picked.markdown);
            setPicked(null);
          }}
        >
          Quote
        </button>
      )}
      {onPin && (
        <button
          onClick={() => {
            onPin(picked.seq);
            setPicked(null);
          }}
        >
          Pin message
        </button>
      )}
      <button onClick={() => done("raw", picked.raw)}>{copied === "raw" ? "Copied ✓" : "Copy raw"}</button>
      <button onClick={() => done("md", picked.markdown)}>{copied === "md" ? "Copied ✓" : "Copy markdown"}</button>
    </div>
  );
}
