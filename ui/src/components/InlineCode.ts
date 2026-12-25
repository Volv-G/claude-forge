import { createContext, createElement as h, useContext, type ReactNode } from "react";
import { nodeText } from "../util/codeCopy.ts";
import { useCopy, type CopyState } from "./useCopy.ts";

/** True inside a link or a fenced block: inline code there gets no copy button. */
export const NoInlineCopy = createContext(false);

const ICON_COPY = [
  h("rect", { key: "r", x: 5, y: 5, width: 8, height: 9, rx: 1.5 }),
  h("path", { key: "p", d: "M3 10.5V3.5A1.5 1.5 0 0 1 4.5 2H10" }),
];
const ICON_DONE = [h("path", { key: "c", d: "M3 8.5l3.2 3.2L13 4.8" })];

function icon(done: boolean) {
  return h(
    "svg",
    { viewBox: "0 0 16 16", width: 12, height: 12, fill: "none", stroke: "currentColor", strokeWidth: 1.5, "aria-hidden": true },
    done ? ICON_DONE : ICON_COPY,
  );
}

/** Pure view: the code span plus its overlaid copy button. */
export function InlineCodeView({ text, children, state, onCopy }: { text: string; children?: ReactNode; state: CopyState; onCopy: (text: string) => void }) {
  const label = state === "error" ? "Copy failed" : state === "done" ? "Copied" : "Copy";
  return h(
    "span",
    { className: "inline-code" },
    h("code", null, children),
    h("button", {
      type: "button",
      className: `inline-code-copy${state === "idle" ? "" : ` ${state}`}`,
      "aria-label": "Copy",
      title: label,
      onClick: () => onCopy(text),
    }, icon(state === "done")),
  );
}

/** Inline `code` of a Markdown rendering; copies its exact text (no backticks). */
export function InlineCode({ children, className }: { children?: ReactNode; className?: string }) {
  const off = useContext(NoInlineCopy);
  const [state, copy] = useCopy();
  if (off) return h("code", className ? { className } : null, children);
  return h(InlineCodeView, { text: nodeText(children), state, onCopy: copy }, children);
}
