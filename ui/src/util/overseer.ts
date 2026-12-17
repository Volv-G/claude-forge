import type { ChatEvent, LogEntry, OverseerCard, OverseerSnapshot, Question } from "../api/types";
import type { ChatState } from "./chatReducer";

// (Plain helpers here, no runtime imports: these files are unit-tested with node's type stripping.)
function money(usd: number): string {
  if (!usd) return "$0";
  if (usd < 0.01) return "$" + usd.toFixed(4);
  return "$" + usd.toFixed(2);
}

function ago(iso: string, now: number): string {
  const s = Math.floor((now - Date.parse(iso)) / 1000);
  if (s < 0) return "just now";
  if (s < 45) return `${s}s ago`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ago`;
  return `${Math.floor(h / 24)}d ago`;
}

/** Most recently active first; archived projects last; paused and quiet ones keep their place by activity. */
export function sortCards(cards: OverseerCard[]): OverseerCard[] {
  const t = (c: OverseerCard) => (c.last_activity ? Date.parse(c.last_activity) : 0);
  return [...cards].sort((a, b) => Number(a.archived) - Number(b.archived) || t(b) - t(a) || a.name.localeCompare(b.name));
}

/** Replace, add or (card === null) remove one card. */
export function upsertCard(cards: OverseerCard[], id: string, card: OverseerCard | null): OverseerCard[] {
  const rest = cards.filter((c) => c.id !== id);
  return card ? [...rest, card] : rest;
}

/** What the Prime status dot needs of a card (an overseer card or a project list entry as a card). */
export type PrimeDotInput = Pick<OverseerCard, "paused" | "archived"> & {
  prime: Pick<OverseerCard["prime"], "state" | "queued" | "last_error">;
  active_runs?: number;
  busy_workers?: number;
};

/** Runs or workers active while Prime itself is idle: the project is still working, not done. */
function backgroundWork(c: PrimeDotInput): number {
  return (c.active_runs ?? 0) + (c.busy_workers ?? 0);
}

/** CSS class of the Prime status dot. */
export function primeDot(c: PrimeDotInput): string {
  if (c.archived) return "off";
  if (c.paused) return "paused";
  if (c.prime.state === "idle" && backgroundWork(c) > 0) return "working";
  if (c.prime.last_error && c.prime.state === "idle") return "error";
  return c.prime.state;
}

/** Text of the Prime status dot (tooltip). */
export function primeLabel(c: PrimeDotInput): string {
  if (c.archived) return "archived";
  if (c.paused) return c.prime.queued > 0 ? `paused, ${c.prime.queued} message(s) queued` : "paused";
  if (c.prime.state === "queued") return `${c.prime.queued} message(s) queued`;
  if (c.prime.state === "idle" && backgroundWork(c) > 0) {
    const parts = [c.active_runs ? `${c.active_runs} run(s)` : "", c.busy_workers ? `${c.busy_workers} worker(s)` : ""].filter(Boolean);
    return `Prime idle, working: ${parts.join(", ")}`;
  }
  if (c.prime.last_error && c.prime.state === "idle") return `idle (last turn failed: ${c.prime.last_error})`;
  return `Prime ${c.prime.state}`;
}

/** "2 open · 1 escalated", empty when there are none. Questions the overseer still decides on count separately. */
export function questionSummary(c: Pick<OverseerCard, "open_questions" | "escalated_questions" | "triage_questions">): string {
  const parts: string[] = [];
  const direct = c.open_questions - c.escalated_questions;
  if (direct > 0) parts.push(`${direct} open`);
  if (c.escalated_questions > 0) parts.push(`${c.escalated_questions} escalated`);
  if (c.triage_questions > 0) parts.push(`${c.triage_questions} with the overseer`);
  return parts.join(" · ");
}

/** Spend as information: "$0.12 today · $1.40 week · $9.80 total". */
export function spendLine(s: OverseerCard["spend"]): string {
  return `${money(s.today)} today · ${money(s.week)} week · ${money(s.total)} total`;
}

/** Last activity for a card ("5m ago"), "no activity yet" when there is none. */
export function activityLabel(c: Pick<OverseerCard, "last_activity">, now: number = Date.now()): string {
  return c.last_activity ? ago(c.last_activity, now) : "no activity yet";
}

/** Insert or update a question, keeping the order of first appearance. */
export function upsertQuestion(qs: Question[], q: Question): Question[] {
  const i = qs.findIndex((x) => x.id === q.id && x.project === q.project);
  return i < 0 ? [...qs, q] : qs.map((x, j) => (j === i ? q : x));
}

/** Questions that wait for the user: open and not (any more) with the overseer. */
export function userQuestions(qs: Question[]): Question[] {
  return qs.filter((q) => q.status === "open" && q.triage !== "overseer");
}

/** Live state of the overseer page: the overseer chat plus the project cards. */
export interface OverseerState extends ChatState {
  cards: OverseerCard[];
  /** Is the overseer able to run (Claude Code found)? */
  available: boolean;
}

type Action =
  | { type: "snapshot"; snapshot: OverseerSnapshot }
  | { type: "chat"; event: ChatEvent }
  | { type: "project"; id: string; card: OverseerCard | null }
  | { type: "question"; question: Question }
  | { type: "connection"; connected: boolean };

export const overseerInitial: OverseerState = { entries: [], status: null, runs: {}, questions: [], connected: false, loaded: false, cards: [], available: true };

function addEntry(entries: LogEntry[], e: LogEntry): LogEntry[] {
  const last = entries[entries.length - 1];
  if (!last || e.seq > last.seq) return [...entries, e];
  if (entries.some((x) => x.seq === e.seq)) return entries;
  return [...entries, e].sort((a, b) => a.seq - b.seq);
}

export function overseerReducer(state: OverseerState, a: Action): OverseerState {
  switch (a.type) {
    case "snapshot": {
      const s = a.snapshot;
      return {
        ...state,
        entries: [...s.entries].sort((x, y) => x.seq - y.seq),
        status: s.status,
        cards: sortCards(s.projects),
        questions: s.questions,
        available: s.available,
        loaded: true,
      };
    }
    case "chat": {
      const ev = a.event;
      if (ev.type === "entry") return { ...state, entries: addEntry(state.entries, ev.entry) };
      if (ev.type === "status") return { ...state, status: ev.status };
      if (ev.type === "question") return { ...state, questions: upsertQuestion(state.questions, ev.question) };
      return state;
    }
    case "project":
      return { ...state, cards: sortCards(upsertCard(state.cards, a.id, a.card)) };
    case "question":
      return { ...state, questions: upsertQuestion(state.questions, a.question) };
    case "connection":
      return state.connected === a.connected ? state : { ...state, connected: a.connected };
  }
}

