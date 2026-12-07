/** Formatting of screenshots and app instances for the UI (docs/screenshots.md). */
import type { AppInstance, AppOwner, ShotMeta, ShotTarget } from "../api/types/screenshots.ts";

/** What a shot shows: the Forge route, or `<instance><path>`. */
export function shotTargetLabel(t: ShotTarget): string {
  return "route" in t ? t.route : `${t.instance}${t.path}`;
}

/** The caption: the caller's title, else the target. */
export function shotCaption(shot: ShotMeta): string {
  return shot.title?.trim() || shotTargetLabel(shot.target);
}

/** `1280×1600 · 177 KB` */
export function shotSize(shot: Pick<ShotMeta, "width" | "height" | "bytes">): string {
  const kb = Math.max(1, Math.round(shot.bytes / 1024));
  return `${shot.width}×${shot.height} · ${kb} KB`;
}

/** `2 requests blocked`, or "" when none. */
export function blockedLabel(shot: Pick<ShotMeta, "blocked">): string {
  const n = shot.blocked?.length ?? 0;
  return n === 0 ? "" : `${n} request${n === 1 ? "" : "s"} blocked`;
}

/** The pin ref of a shot: its image URL as a Forge link (pins recognise links). */
export function shotLink(origin: string, url: string): string {
  return `${origin.replace(/\/+$/, "")}/${url.replace(/^\/+/, "")}`;
}

/** The label of an instance's status. */
export function instanceStatusLabel(i: Pick<AppInstance, "status" | "reason">): string {
  switch (i.status) {
    case "starting":
      return "starting…";
    case "seeding":
      return "seeding…";
    case "ready":
      return "ready";
    case "stopped":
      return i.reason ? `stopped (${i.reason})` : "stopped";
    case "failed":
      return "failed";
  }
}

export function instanceLive(i: Pick<AppInstance, "status">): boolean {
  return i.status === "starting" || i.status === "seeding" || i.status === "ready";
}

/** Who started an instance. */
export function ownerLabel(o: AppOwner): string {
  switch (o.kind) {
    case "exec":
      return `${o.run_id} / ${o.exec_id}`;
    case "chat":
      return o.chat_id === "_overseer" ? "overseer" : "Prime";
    case "rest":
      return o.username;
  }
}

/** Instance URLs are loopback URLs: link them only when the UI itself is served from loopback. */
export function linkInstanceUrl(pageHost: string): boolean {
  const h = pageHost.replace(/:\d+$/, "").toLowerCase();
  return h === "127.0.0.1" || h === "localhost" || h === "[::1]";
}

/** The screenshots of one execution (from a run's list), oldest first like its log. */
export function shotsOfExec<T extends { shot: Pick<ShotMeta, "exec_id" | "created_at"> }>(items: T[], execId: string): T[] {
  return items.filter((i) => i.shot.exec_id === execId).sort((a, b) => a.shot.created_at.localeCompare(b.shot.created_at));
}
