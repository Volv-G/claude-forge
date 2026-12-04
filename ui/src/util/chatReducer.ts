import type { ChatEvent, ChatSnapshot, ChatStatus, LogEntry, Question, RunSummary } from "../api/types";

/** Live state of one project's Prime chat, fed by the chat SSE stream. */
export interface ChatState {
  /** Sorted by seq, de-duplicated. */
  entries: LogEntry[];
  status: ChatStatus | null;
  /** Latest summary per run of this project (for run cards). */
  runs: Record<string, RunSummary>;
  /** Open and recent questions agents asked the user (oldest first). */
  questions: Question[];
  connected: boolean;
  /** True once the first snapshot arrived. */
  loaded: boolean;
}

export type ChatAction =
  | { type: "reset" }
  | { type: "snapshot"; snapshot: ChatSnapshot }
  | { type: "event"; event: ChatEvent }
  | { type: "connection"; connected: boolean };

export const chatInitial: ChatState = { entries: [], status: null, runs: {}, questions: [], connected: false, loaded: false };

export function addEntry(entries: LogEntry[], e: LogEntry): LogEntry[] {
  const last = entries[entries.length - 1];
  if (!last || e.seq > last.seq) return [...entries, e];
  if (entries.some((x) => x.seq === e.seq)) return entries;
  return [...entries, e].sort((a, b) => a.seq - b.seq);
}

export function chatReducer(state: ChatState, action: ChatAction): ChatState {
  switch (action.type) {
    case "reset":
      return chatInitial;
    case "snapshot": {
      const runs: Record<string, RunSummary> = {};
      for (const r of action.snapshot.runs ?? []) runs[r.id] = r;
      // A reconnect delivers a fresh snapshot: it replaces everything.
      const entries = [...action.snapshot.entries].sort((a, b) => a.seq - b.seq);
      return { ...state, entries, status: action.snapshot.status, runs, questions: action.snapshot.questions ?? [], loaded: true };
    }
    case "event": {
      const ev = action.event;
      switch (ev.type) {
        case "entry":
          return { ...state, entries: addEntry(state.entries, ev.entry) };
        case "status":
          return { ...state, status: ev.status };
        case "run":
          return { ...state, runs: { ...state.runs, [ev.run.id]: ev.run } };
        case "question": {
          const q = ev.question;
          const i = state.questions.findIndex((x) => x.id === q.id);
          const questions = i < 0 ? [...state.questions, q] : state.questions.map((x, j) => (j === i ? q : x));
          return { ...state, questions };
        }
      }
      return state;
    }
    case "connection":
      return state.connected === action.connected ? state : { ...state, connected: action.connected };
  }
}
