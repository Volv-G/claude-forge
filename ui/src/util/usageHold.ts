// Texts of the usage-hold banner and chips (docs/design/usage-limits.md section 9). Pure, so they are tested.
import type { HoldView, LimitScope, UsageWait } from "../api/types";

const SCOPES: Record<LimitScope, string> = {
  five_hour: "5-hour",
  weekly: "weekly",
  weekly_opus: "Opus weekly",
  weekly_sonnet: "Sonnet weekly",
  other: "usage",
};

export function scopeLabel(scope?: LimitScope): string {
  return scope ? SCOPES[scope] : "usage";
}

/** A time in the browser's zone ("1:01 PM"); with the date when it isn't today. */
export function fmtTime(iso: string, now: Date = new Date()): string {
  const d = new Date(iso);
  const time = d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  return d.toDateString() === now.toDateString() ? time : `${d.toLocaleDateString([], { month: "short", day: "numeric" })} ${time}`;
}

export type BannerKind = "limit" | "manual" | "probing" | "lapsed";

export interface Banner {
  kind: BannerKind;
  text: string;
  /** The CLI's zone and message (tooltip). */
  title?: string;
  /** "Resume now" makes sense (a hold in force). */
  resumable: boolean;
}

function waitingText(v: HoldView): string {
  const parts: string[] = [];
  const { agent_nodes: n, chats: c } = v.waiting;
  if (n) parts.push(`${n} agent node${n === 1 ? "" : "s"}`);
  if (c) parts.push(`${c} chat${c === 1 ? "" : "s"}`);
  return parts.length ? ` ${parts.join(" and ")} waiting.` : "";
}

/** The banner for a hold, or null when there is none. Lapsed and probing holds show no past time. */
export function bannerFor(v: HoldView | null, now: Date = new Date(), fmt: (iso: string) => string = (i) => fmtTime(i, now)): Banner | null {
  const h = v?.hold;
  if (!v || !h) return null;
  const title = [h.tz ? `reset time zone: ${h.tz}` : "", h.message].filter(Boolean).join("\n") || undefined;
  if (v.probing) return { kind: "probing", text: "Checking whether the usage limit has reset…", title, resumable: false };
  if (v.lapsed || new Date(h.until).getTime() <= now.getTime()) {
    return { kind: "lapsed", text: "The usage limit should have reset; agents resume with the next agent session.", title, resumable: false };
  }
  if (h.reason === "manual") {
    return { kind: "manual", text: `Agents paused by ${h.by ?? "a user"} until ${fmt(h.until)}${h.message ? `: ${h.message}` : ""}.${waitingText(v)}`, title, resumable: true };
  }
  return { kind: "limit", text: `Claude usage limit reached (${scopeLabel(h.scope)}); agents paused until ${fmt(h.until)}.${waitingText(v)}`, title, resumable: true };
}

/** The chip of an agent node waiting for the hold. */
export function usageWaitChip(w: UsageWait | undefined, now: Date = new Date(), fmt: (iso: string) => string = (i) => fmtTime(i, now)): string | null {
  if (!w) return null;
  return new Date(w.until).getTime() > now.getTime() ? `waiting for usage limit · until ${fmt(w.until)}` : "waiting for usage limit";
}

/** The chat status line while a turn is paused. */
export function chatHeldText(heldUntil: string | undefined, now: Date = new Date(), fmt: (iso: string) => string = (i) => fmtTime(i, now)): string | null {
  if (!heldUntil) return null;
  return new Date(heldUntil).getTime() > now.getTime() ? `paused for usage limit until ${fmt(heldUntil)}` : "paused for usage limit";
}

/** Quick choices of "Pause agents until…": in 1 h, in 5 h, tomorrow 9:00 (local). */
export function pauseChoices(now: Date = new Date()): { label: string; until: Date }[] {
  const tomorrow = new Date(now);
  tomorrow.setDate(tomorrow.getDate() + 1);
  tomorrow.setHours(9, 0, 0, 0);
  return [
    { label: "1 hour", until: new Date(now.getTime() + 3600_000) },
    { label: "5 hours", until: new Date(now.getTime() + 5 * 3600_000) },
    { label: "tomorrow 9:00", until: tomorrow },
  ];
}

/** "Resume now" shows for users with the prime role, and only while the hold is in force. */
export function canResume(b: Banner | null, hasPrimeRole: boolean): boolean {
  return !!b && b.resumable && hasPrimeRole;
}
