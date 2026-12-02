// Page activity: what the page's target agents are doing and what became of the
// events sent from the page. Pure helpers shared by the sandboxed runtime's slim
// header and Forge's in-app page view. Input = the SSE events `activity`,
// `agents` and `delivery` of the page stream (minimal, non-sensitive fields).

export type Agent = { target: string; state: "working" | "idle"; queued: number };
export type DeliveryStatus = "sent" | "delivered" | "working" | "done" | "failed";
export type Delivery = { id: string; type: string; target: string; status: DeliveryStatus; how: string | null; sent: string; updated: string };
/** An event this viewer sent (also those without targets, which have no deliveries). */
export type LocalEvent = { id: string; type: string; at: number };

export type Activity = {
  agents: Agent[];
  deliveries: Delivery[];
  local: LocalEvent[];
  /** ms since epoch of the last state/source update by someone else. */
  lastUpdate: number | null;
};

export const emptyActivity: Activity = { agents: [], deliveries: [], local: [], lastUpdate: null };

const KEEP = 40;

/** Apply one SSE event to the activity. Unknown names and bad payloads leave it unchanged. */
export function applyActivity(a: Activity, name: string, data: any, now = Date.now()): Activity {
  if (name === "activity" && data && typeof data === "object") {
    return { ...a, agents: Array.isArray(data.agents) ? data.agents : a.agents, deliveries: Array.isArray(data.deliveries) ? data.deliveries : a.deliveries };
  }
  if (name === "agents" && data && Array.isArray(data.agents)) return { ...a, agents: data.agents };
  if (name === "delivery" && data && typeof data.id === "string" && typeof data.target === "string") {
    const rest = a.deliveries.filter((d) => !(d.id === data.id && d.target === data.target));
    // keep the original position of an existing record
    const i = a.deliveries.findIndex((d) => d.id === data.id && d.target === data.target);
    const list = i < 0 ? [...rest, data as Delivery] : a.deliveries.map((d, j) => (j === i ? (data as Delivery) : d));
    return { ...a, deliveries: list.slice(-KEEP) };
  }
  if (name === "state" || name === "source") return { ...a, lastUpdate: now };
  return a;
}

export function noteSent(a: Activity, id: string, type: string, now = Date.now()): Activity {
  return { ...a, local: [...a.local.filter((e) => e.id !== id), { id, type, at: now }].slice(-KEEP) };
}

/** `prime` → `Prime`, `worker:coder` → `coder`, `worker:coder@wt/a` → `coder (wt/a)`. */
export function agentName(target: string): string {
  if (target === "prime") return "Prime";
  const w = target.replace(/^worker:/, "");
  const [name, wt] = w.split("@");
  return wt ? `${name} (${wt})` : name;
}

/** `Prime · working`, `Prime · idle`, `Prime · working · queued (2)`. */
export function agentText(a: Agent): string {
  return [agentName(a.target), a.state, ...(a.queued > 0 ? [`queued (${a.queued})`] : [])].join(" · ");
}

/** True when any target agent is working. */
export function anyWorking(agents: Agent[]): boolean {
  return agents.some((a) => a.state === "working");
}

/** One delivery in words: `delivered to Prime (queued)`, `Prime is working`, `done`. */
export function deliveryText(d: Delivery): string {
  const who = agentName(d.target);
  switch (d.status) {
    case "sent":
      return "sent";
    case "delivered":
      return `delivered to ${who}${d.how ? ` (${d.how === "started" ? "started a turn" : d.how === "steered" ? "steered in" : "queued"})` : ""}`;
    case "working":
      return `${who} is working`;
    case "done":
      return "done";
    case "failed":
      return `${who} failed`;
  }
}

export type EventRow = { id: string; type: string; at: number; status: DeliveryStatus; text: string; deliveries: Delivery[] };

/** The status of one event over all its targets: failed > working > delivered > sent, done when all are. */
export function overallStatus(ds: Delivery[]): DeliveryStatus {
  if (ds.length === 0) return "sent";
  if (ds.some((d) => d.status === "failed")) return "failed";
  if (ds.every((d) => d.status === "done")) return "done";
  if (ds.some((d) => d.status === "working")) return "working";
  if (ds.some((d) => d.status === "delivered")) return "delivered";
  return ds.some((d) => d.status === "done") ? "working" : "sent";
}

/** Text of an event's overall status, naming the target when there is one. */
export function eventText(ds: Delivery[]): string {
  if (ds.length === 0) return "sent";
  const st = overallStatus(ds);
  if (ds.length === 1) return deliveryText(ds[0]);
  if (st === "done") return "done";
  if (st === "failed") return `failed (${ds.filter((d) => d.status === "failed").map((d) => agentName(d.target)).join(", ")})`;
  const busy = ds.filter((d) => d.status === "working").map((d) => agentName(d.target));
  if (st === "working") return `${busy.join(", ")} working`;
  return st;
}

/** The last `limit` events, newest first: server records merged with this viewer's own sends. */
export function eventRows(a: Activity, limit = 10): EventRow[] {
  const byId = new Map<string, EventRow>();
  for (const e of a.local) byId.set(e.id, { id: e.id, type: e.type, at: e.at, status: "sent", text: "sent", deliveries: [] });
  for (const d of a.deliveries) {
    const row = byId.get(d.id) ?? { id: d.id, type: d.type, at: Date.parse(d.sent) || 0, status: "sent" as DeliveryStatus, text: "sent", deliveries: [] };
    row.deliveries.push(d);
    byId.set(d.id, row);
  }
  const rows = [...byId.values()];
  for (const r of rows) {
    r.status = overallStatus(r.deliveries);
    r.text = eventText(r.deliveries);
  }
  return rows.sort((x, y) => y.at - x.at).slice(0, limit);
}

/** The status line for an event id (`sending…` until the id is known), for inline use. */
export function phase(a: Activity, id: string | null | undefined): { status: DeliveryStatus | "sending"; text: string } {
  if (!id) return { status: "sending", text: "sending…" };
  const ds = a.deliveries.filter((d) => d.id === id);
  return { status: overallStatus(ds), text: eventText(ds) };
}

export function isActive(s: DeliveryStatus | "sending"): boolean {
  return s === "sending" || s === "sent" || s === "delivered" || s === "working";
}

/** `just now`, `3 s ago`, `2 min ago`. */
export function ago(ms: number, now = Date.now()): string {
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 2) return "just now";
  if (s < 60) return `${s} s ago`;
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  return `${Math.floor(s / 3600)} h ago`;
}
