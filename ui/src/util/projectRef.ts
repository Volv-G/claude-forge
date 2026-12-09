/** Pure helpers for referring to a project in a chat message ("Quote in chat" of the project menu). */

/** The reference text: `[project demo-app]` when the name is the id, else `[project My Name id:my-id]`. */
export function projectRef(name: string, id: string): string {
  const n = name.replace(/[\[\]\r\n]+/g, " ").replace(/\s+/g, " ").trim();
  return !n || n === id ? `[project ${id}]` : `[project ${n} id:${id}]`;
}

/**
 * Insert `text` at the selection `[start, end)` of `value` (replacing it), padded with a space on a side that touches
 * other text. Returns the new value and the caret after the inserted text.
 */
export function insertAtCursor(value: string, start: number, end: number, text: string): { value: string; caret: number } {
  const s = Math.min(Math.max(start, 0), value.length);
  const e = Math.min(Math.max(end, s), value.length);
  const before = value.slice(0, s);
  const after = value.slice(e);
  const lead = before !== "" && !/\s$/.test(before) ? " " : "";
  const trail = after !== "" && !/^\s/.test(after) ? " " : "";
  const inserted = lead + text + trail;
  return { value: before + inserted + after, caret: before.length + lead.length + text.length + trail.length };
}

/** A chat input that can take a reference; `visible` tells whether the user can see it right now. */
export interface ChatInput {
  visible: () => boolean;
  insert: (text: string) => void;
}

const inputs: ChatInput[] = [];

/** Register a mounted chat input; returns the unregister function. The latest registered visible input wins. */
export function registerChatInput(input: ChatInput): () => void {
  inputs.push(input);
  return () => {
    const i = inputs.indexOf(input);
    if (i >= 0) inputs.splice(i, 1);
  };
}

/** Insert into the visible chat input; false when there is none (the caller copies instead). */
export function insertIntoChat(text: string): boolean {
  for (let i = inputs.length - 1; i >= 0; i--) {
    if (inputs[i].visible()) {
      inputs[i].insert(text);
      return true;
    }
  }
  return false;
}
