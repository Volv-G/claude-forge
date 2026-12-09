import type { AgentInfo } from "../api/types/index.ts";

/** One "Allow for role" offer for a denied tool call. */
export interface AllowAction {
  /** The rule added to the role's allowed tools, e.g. `Write` or `Bash(mkdir:*)`. */
  rule: string;
  /** Button text. */
  label: string;
  /** Button tooltip. */
  title: string;
}

/** Rules the server refuses for this path (bare/wildcard Bash, permission modes): never offered. */
export function isBroadRule(rule: string): boolean {
  const r = rule.trim();
  if (!r || /bypasspermissions/i.test(r)) return true;
  if (/^(bash|powershell)$/i.test(r)) return true;
  const m = /^(bash|powershell)\((.*)\)$/i.exec(r);
  if (m) {
    const inner = m[2].trim().replace(/(:\*| \*)$/, "").trim();
    return inner === "" || /^[*:]+$/.test(inner) || inner.startsWith("*");
  }
  return /^[*:()]+$/.test(r);
}

/**
 * The buttons for an agent's denied tool calls: one per suggested rule, for the role (worker) that ran.
 * Empty without a role, without suggestions or when the user may not control the run.
 */
export function allowActions(agent: Pick<AgentInfo, "worker" | "denied_rules"> | undefined, canControl: boolean): AllowAction[] {
  const role = agent?.worker;
  if (!canControl || !role) return [];
  return (agent?.denied_rules ?? [])
    .filter((r) => !isBroadRule(r))
    .map((rule) => ({
      rule,
      label: `Allow ${rule} for role ${role}`,
      title: `Adds \`${rule}\` to the allowed tools of role ${role}, so the next turn is not denied`,
    }));
}
