import { Icon, WorkerIcon } from "./Icon";
import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import type { ActivityItem, AgentActivity, Execution, InstanceActivity } from "../api/types";
import { hasRole } from "../api/types";
import { useAuth } from "../state/auth";
import { InstanceLabels } from "./Labels";
import { TurnChip } from "./TurnChip";
import { useChatStream } from "../state/chatState";
import { useRunStream } from "../state/runState";
import { PRIME_AGENT, entriesSince, execHref, instanceAnchor, instanceLabel, itemHref, sortInstances, tailEntries } from "../util/agents";
import { elapsed, fmtCost, fmtRelative, fmtShortTime, fmtTime, useNow } from "../util/format";
import { Section, StatusPill } from "./common";
import { LogView } from "./LogView";
import { useProjectName } from "../state/projectNames";
import "./agent.css";

const TAIL = 50;

/** The live transcript of a running execution: the run's own event stream, last entries only. */
function RunTail({ item }: { item: ActivityItem }) {
  const runId = item.run_id!;
  const execId = item.exec_id!;
  const { state, loadLogs } = useRunStream(runId);
  useEffect(() => {
    loadLogs(execId);
  }, [execId, loadLogs]);
  const exec = state.run?.executions[execId];
  const placeholder = { id: execId, kind: "agent", status: "running" } as Execution;
  return (
    <div className="agent-tail">
      <LogView exec={exec ?? placeholder} entries={tailEntries(state.logs[execId] ?? [], TAIL)} loaded={!!state.logsLoaded[execId]} />
    </div>
  );
}

function CurrentActivity({ item, now, primeEntries }: { item: ActivityItem; now: number; primeEntries?: ReturnType<typeof entriesSince> }) {
  const href = itemHref(item);
  const placeholder = { id: "prime", kind: "agent", status: "running" } as Execution;
  return (
    <div className="agent-current">
      <div className="agent-current-head">
        <StatusPill status={item.status as Execution["status"]} waiting={item.awaiting_human} />
        <span className="agent-current-what">
          {item.run_id ? (
            <>
              <a href={execHref(item.run_id)} className="strong">
                {item.run_label || item.run_id}
              </a>
              {item.pipeline && <span className="muted"> · {item.pipeline}</span>}
              <span className="muted"> · </span>
              <a href={href ?? undefined} className="mono" title="Open this node in the run">
                {item.exec_id}
              </a>
            </>
          ) : (
            <span className="strong">working on a turn</span>
          )}
        </span>
        <span className="muted small">
          {item.started_at ? `started ${fmtShortTime(item.started_at)} · ${elapsed(item.started_at, undefined, now)}` : ""}
          {item.run_id ? ` · ${item.turns} turns · ${fmtCost(item.cost_usd)}` : item.steps !== undefined ? ` · ${item.steps} steps` : ""}
        </span>
        {href && (
          <a className="btn small" href={href}>
            Open run ›
          </a>
        )}
      </div>
      {item.run_id ? (
        <RunTail item={item} />
      ) : (
        <div className="agent-tail">
          <LogView exec={placeholder} entries={tailEntries(primeEntries ?? [], TAIL)} loaded />
        </div>
      )}
    </div>
  );
}

function RecentRow({ item, prime }: { item: ActivityItem; prime: boolean }) {
  const href = itemHref(item);
  const body = (
    <>
      <span className="agent-recent-top">
        <StatusPill status={item.status as Execution["status"]} waiting={item.awaiting_human} />
        <span className="agent-recent-what">
          {prime ? (
            <span className="strong">turn</span>
          ) : (
            <>
              <span className="strong">{item.run_label || item.run_id}</span>
              <span className="muted"> · </span>
              <span className="mono">{item.exec_id}</span>
            </>
          )}
        </span>
        <span className="agent-recent-meta muted small" title={item.started_at ? fmtTime(item.started_at) : undefined}>
          {fmtRelative(item.started_at)} · {elapsed(item.started_at, item.ended_at)} · {fmtCost(item.cost_usd)}
          {prime ? ` · ${item.turns} turns · ${item.steps ?? 0} steps` : ""}
        </span>
      </span>
      {item.summary && <span className="agent-recent-summary muted small">{item.summary}</span>}
    </>
  );
  return href ? (
    <a className="agent-recent-row" href={href} title="Open the run at this node">
      {body}
    </a>
  ) : (
    <div className="agent-recent-row">{body}</div>
  );
}

function InstanceCard({
  inst,
  prime,
  now,
  primeEntries,
  onEditLabels,
  focused,
  projectId,
}: {
  projectId: string;
  focused?: boolean;
  inst: InstanceActivity;
  prime: boolean;
  now: number;
  primeEntries?: ReturnType<typeof entriesSince>;
  /** Save this instance's labels (workers only; absent = read-only). */
  onEditLabels?: (labels: string[]) => Promise<void>;
}) {
  const [editing, setEditing] = useState(false);
  const labels = inst.labels ?? [];
  return (
    <section id={instanceAnchor(inst.worktree)} className={`agent-instance${inst.busy ? " busy" : ""}${focused ? " focused" : ""}`}>
      <header className="agent-instance-head">
        <span className={`worker-dot ${inst.busy ? "busy" : inst.session_id ? "mem" : "fresh"}`} />
        <span className="strong mono agent-instance-name">{prime ? "conversation" : instanceLabel(inst.worktree)}</span>
        <span className={`tag ${inst.busy ? "st-running" : ""}`}>{inst.busy ? "working" : "idle"}</span>
        {!inst.busy && <TurnChip turn={inst.last_turn} projectId={projectId} />}
        <span className="muted small agent-instance-totals">
          {inst.totals.executions} {prime ? "turns" : "executions"} · today {fmtCost(inst.totals.cost_today_usd)} · all time {fmtCost(inst.totals.cost_total_usd)}
        {onEditLabels && !editing && (
          <button className="link small" onClick={() => setEditing(true)} title="Edit the labels of this instance (what it is dedicated to)">
            edit labels
          </button>
        )}
        </span>
      </header>
      {onEditLabels && (
        <InstanceLabels
          labels={labels}
          editing={editing}
          onCancel={() => setEditing(false)}
          onSave={async (l) => {
            await onEditLabels(l);
            setEditing(false);
          }}
        />
      )}
      {!onEditLabels && labels.length > 0 && <InstanceLabels labels={labels} editing={false} onSave={async () => {}} onCancel={() => {}} />}
      {inst.current ? (
        <CurrentActivity item={inst.current} now={now} primeEntries={primeEntries} />
      ) : (
        <div className="muted small agent-idle">{inst.busy ? "Starting…" : "Nothing running right now."}</div>
      )}
      <h4 className="agent-h">Recent</h4>
      {inst.recent.length === 0 ? (
        <div className="muted small agent-idle">No {prime ? "turns" : "executions"} yet.</div>
      ) : (
        <div className="agent-recent">
          {inst.recent.map((r, i) => (
            <RecentRow key={`${r.run_id ?? "turn"}/${r.exec_id ?? i}/${r.started_at ?? i}`} item={r} prime={prime} />
          ))}
        </div>
      )}
    </section>
  );
}

/** What an agent (a worker, or Prime as `@prime`) is doing and has done, per place it works. */
export function AgentView({ projectId, name, focusInstance }: { projectId: string; name: string; focusInstance?: string | null }) {
  const prime = name === PRIME_AGENT;
  const project = useProjectName(projectId);
  const { me } = useAuth();
  const canManage = !prime && (!me?.auth_enabled || hasRole(me?.user?.role, me?.policy?.prime_role ?? "admin"));
  const [data, setData] = useState<AgentActivity | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [workerType, setWorkerType] = useState<string | null>(null);
  useEffect(() => {
    if (prime) return;
    let alive = true;
    api.project(projectId).then((d) => alive && setWorkerType(d.project.workers[name]?.type ?? null), () => undefined);
    return () => {
      alive = false;
    };
  }, [projectId, name, prime]);
  const load = useCallback(async () => {
    try {
      setData(await (prime ? api.primeActivity(projectId) : api.workerActivity(projectId, name)));
      setError(null);
    } catch (e) {
      setError((e as Error).message);
    }
  }, [projectId, name, prime]);

  useEffect(() => {
    setData(null);
    void load();
  }, [load]);

  // The chat stream carries status / run / project-changed events: refetch (coalesced) when anything moved.
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const refresh = useCallback(() => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(() => void load(), 500);
  }, [load]);
  useEffect(() => () => void (timer.current && clearTimeout(timer.current)), []);
  const chat = useChatStream(projectId, refresh);
  // A finished turn is a transcript entry, not a status event of its own.
  const lastResult = chat.entries.filter((e) => e.kind === "agent_result").length;
  const seen = useRef(lastResult);
  useEffect(() => {
    if (seen.current !== lastResult) {
      seen.current = lastResult;
      refresh();
    }
  }, [lastResult, refresh]);
  // Safety net for a missed event.
  useEffect(() => {
    const t = setInterval(() => void load(), 20000);
    return () => clearInterval(t);
  }, [load]);

  const instances = data ? sortInstances(data.instances) : [];
  const anyBusy = instances.some((i) => i.busy);
  const now = useNow(anyBusy);
  const primeEntries = prime ? entriesSince(chat.entries, instances[0]?.current?.started_at) : undefined;
  const title = prime ? "Prime" : name;
  const focusKey = focusInstance === "main" ? "" : focusInstance;
  const scrolled = useRef(false);
  useEffect(() => {
    if (!data || focusKey == null || scrolled.current) return;
    scrolled.current = true;
    document.getElementById(instanceAnchor(focusKey))?.scrollIntoView({ block: "start", behavior: "smooth" });
  }, [data, focusKey]);

  return (
    <div className="page agent-page">
      <nav className="crumb" aria-label="Breadcrumb">
        <a className="crumb-project" href={`#/projects/${encodeURIComponent(projectId)}`}>
          ‹ {project?.name ?? projectId}
        </a>
        <span className="crumb-sep">›</span>
        <span className="crumb-last">{prime ? "Prime" : `Agent ${name}`}</span>
      </nav>
      {error && <div className="callout error">{error}</div>}
      {!data && !error && <div className="muted pad">Loading…</div>}
      {data && (
        <>
          <header className="agent-head">
            <span className="agent-title">
              {prime ? <Icon name="prime" size={28} /> : <WorkerIcon name={name} type={workerType} size={28} />}{" "}
              {title}
            </span>
            {anyBusy && <span className="tag st-running">working</span>}
            {data.model && <span className="muted small">{data.model}</span>}
            <span className="agent-head-cost muted small" title="All executions of this agent">
              total {fmtCost(data.total_cost_usd)}
            </span>
          </header>
          {data.role && (
            <Section title="Role" defaultOpen={false}>
              <div className="agent-role">{data.role}</div>
            </Section>
          )}
          {instances.length === 0 && <div className="muted pad">No activity yet.</div>}
          {instances.map((inst) => (
            <InstanceCard
              projectId={projectId}
              key={inst.worktree}
              inst={inst}
              focused={focusKey != null && inst.worktree === focusKey}
              prime={prime}
              now={now}
              primeEntries={primeEntries}
              onEditLabels={
                canManage
                  ? async (labels) => {
                      await api.setInstanceLabels(projectId, name, labels, inst.worktree || undefined);
                      await load();
                    }
                  : undefined
              }
            />
          ))}
        </>
      )}
    </div>
  );
}
