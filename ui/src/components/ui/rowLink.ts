import type { KeyboardEvent, MouseEvent } from "react";
import { navigate } from "../../util/format";

/** Props that make a non-anchor row open `href`; clicks on buttons/links/inputs inside it keep their own behaviour. */
export function rowLink(href: string, label: string) {
  const inner = (t: EventTarget | null) => !!(t as HTMLElement | null)?.closest?.("button, a, input, textarea, select, .row-menu");
  return {
    role: "link" as const,
    tabIndex: 0,
    "aria-label": label,
    onClick: (e: MouseEvent) => {
      if (!inner(e.target)) navigate(href);
    },
    onKeyDown: (e: KeyboardEvent) => {
      if ((e.key === "Enter" || e.key === " ") && e.target === e.currentTarget) {
        e.preventDefault();
        navigate(href);
      }
    },
  };
}
