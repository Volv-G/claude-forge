// `parseDiagram`: whatever an agent or an old page stored -> a validated `forge.diagram` document.
import { emptyDiagram, validateDiagram, type Issue, type ValidationResult } from "./format.ts";
import { fromLegacy, isLegacyDiagram } from "./legacy.ts";
import { diagramFromText } from "./text.ts";

export type ParseSource = "doc" | "legacy" | "text" | "empty";
export interface ParseResult extends ValidationResult {
  source: ParseSource;
}

/**
 * Dispatch by shape: a `forge.diagram` object, the short-key object of an older editor (converted), a string
 * (the text form, or JSON text), or null/undefined (an empty diagram). Never throws.
 */
export function parseDiagram(input: unknown, opts: { kinds?: readonly string[] } = {}): ParseResult {
  if (input === null || input === undefined) return { ok: true, doc: emptyDiagram(), errors: [], warnings: [], newer: false, source: "empty" };
  if (typeof input === "string") {
    const t = input.trim();
    if (t.startsWith("{")) {
      try {
        return parseDiagram(JSON.parse(t), opts);
      } catch {
        // not JSON: fall through to the text form, which reports the problem with a line number
      }
    }
    const r = diagramFromText(input, opts);
    const v = validateDiagram(r.doc, opts);
    const errors: Issue[] = [...r.errors, ...v.errors];
    return { ...v, ok: errors.length === 0, errors, warnings: [...r.warnings, ...v.warnings], source: "text" };
  }
  if (isLegacyDiagram(input)) {
    const l = fromLegacy(input);
    const v = validateDiagram(l.doc, opts);
    return { ...v, warnings: [...l.warnings, ...v.warnings], source: "legacy" };
  }
  return { ...validateDiagram(input, opts), source: "doc" };
}
