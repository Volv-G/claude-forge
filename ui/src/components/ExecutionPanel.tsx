import { useEffect, useState } from "react";
import { api } from "../api/client";
import type { Execution, LogEntry, Run, SubRunInfo } from "../api/types";
import { Copyable, JsonView, KV, Section, StatusPill } from "./common";
import { LogText, LogView } from "./LogView";
import { ExecScreenshots } from "./ExecScreenshots";
import { agentHref, placeLabel, workerLabel } from "../util/agents";
import { inputRows, nodeCost } from "../util/runNode";
import { KIND_ICON, KIND_LABEL, elapsed, fmtCost, fmtTime } from "../util/format";
import { execModelText } from "../util/models";
import { execPin, execRef } from "../util/pins";
import type { ScopePins } from "../state/useScopePins";
import { useLogPins } from "../state/useLogPins";
import { PinToggle } from "./PinToggle";
import { runHref } from "../util/routes";
import { subRunText } from "../util/subruns";
import { usageWaitChip } from "../util/usageHold";
import { allowActions } from "../util/permissionDenials";
import { ReviewBox } from "./Review";
import { PersonGlyph } from "./ui/PersonGlyph";

interface Props {
  run: Run;
  exec: Execution;
  entries: LogEntry[];
  loaded: boolean;
  loadLogs: (executionId: string) => void;
  /** All activations of the selected node (graph model v2), oldest first. */
  activations?: Execution[];
  onPick?: (execId: string) => void;
  now: number;
  /** Operator or above: may cancel nodes and message agents. */
  canControl: boolean;
  /** The project's pins, for pinning this execution and its log entries (absent: a run without a project). */
  pinning?: { pins: ScopePins; canPin: boolean; /** `&msg=<seq>` of the link that opened this execution. */ focusSeq: number | null };
}

/** Stands in for the project's pins when the run has none to offer. */
const NO_PINS: ScopePins = { pins: [], pin: async () => {}, unpin: async () => {} };

function isEmpty(v: unknown): boolean {
  return v === null || v === undefined || (typeof v === "object" && Object.keys(v as object).length === 0);
}

export function ExecutionPanel({ run, exec, entries, loaded, loadLogs, activations = [], onPick, now, canControl, pinning }: Props) {
  const logPinsCtx = useLogPins(pinning?.pins ?? NO_PINS, run.id, exec.id, !!pinning?.canPin, pinning?.focusSeq ?? null);
  useEffect(() => {
    if (!loaded) loadLogs(exec.id);
  }, [exec.id, loaded, loadLogs]);

  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => setErr(null), [exec.id]);

  const cancelNode = async () => {
    if (!confirm(`Cancel ${exec.name}?`)) return;
    setBusy(true);
    try {
      await api.cancelExecution(run.id, exec.id);
    } catch (e) {
      setErr(String((e as Error).message));
    } finally {
      setBusy(false);
    }
  };

  const allow = run.project_id ? allowActions(exec.agent, canControl) : [];
  const allowRule = async (rule: string, retry: boolean) => {
    const role = exec.agent?.worker;
    if (!run.project_id || !role) return;
    setBusy(true);
    setErr(null);
    try {
      const r = await api.allowRoleTool(run.project_id, role, rule, retry ? run.id : undefined);
      if (r.retry_run) location.hash = runHref(r.retry_run);
    } catch (e) {
      setErr(String((e as Error).message));
    } finally {
      setBusy(false);
    }
  };

  const isRoot = exec.kind === "pipeline";
  const outputs = isRoot && isEmpty(exec.outputs) ? run.outputs : exec.outputs;
  const inputs = isRoot && isEmpty(exec.inputs) ? run.arguments : exec.inputs;
  const rows = isRoot ? [] : inputRows(run.graph, exec.node_id, exec.inputs);
  const nodeTotal = activations.length > 1 ? nodeCost(activations) : 0;

  return (
    <div className="panel">
      <div className="panel-head">
        <div className="panel-title">
          <span className={`kind-badge kind-${exec.kind}`}>
            {exec.kind === "human_review" ? <PersonGlyph size={10} /> : KIND_ICON[exec.kind]} {KIND_LABEL[exec.kind] ?? exec.kind}
          </span>
          <span className="panel-name" title={exec.id}>
            {exec.name}
          </span>
          <StatusPill status={exec.status} waiting={exec.awaiting_human} />
          {usageWaitChip(exec.usage_wait) && (
            <span className="tag tag-usage" title="The node waits for the Claude usage limit to reset, then resumes its session">
              {usageWaitChip(exec.usage_wait)}
            </span>
          )}
        </div>
        <div className="panel-actions">
          {pinning?.canPin && !exec.kind.startsWith("pipeline") && (
            <PinToggle what="execution" pinned={execPin(pinning.pins.pins, run.id, exec.id)} onPin={() => void pinning.pins.pin(execRef(run.id, exec.id))} onUnpin={(id) => void pinning.pins.unpin(id)} />
          )}
          {canControl && exec.status === "running" && !isRoot && (
            <button className="btn danger small" disabled={busy} onClick={cancelNode}>
              Cancel node
            </button>
          )}
        </div>
      </div>

      {activations.length > 1 && onPick && (
        <div className="acts">
          <span className="muted small">activation</span>
          {activations.map((a) => (
            <button key={a.id} className={`act-tab st-${a.status} ${a.id === exec.id ? "active" : ""}`} title={`${a.id} · ${a.status}`} onClick={() => onPick(a.id)}>
              #{a.activation ?? a.id}
            </button>
          ))}
        </div>
      )}

      <div className="panel-scroll">
        {exec.error && <div className="callout error">{exec.error}</div>}
        {exec.skip_reason && <div className="callout muted">{exec.status === "superseded" ? exec.skip_reason : `skipped: ${exec.skip_reason}`}</div>}
        {err && <div className="callout error">{err}</div>}
        {exec.subrun && <SubRunBox sub={exec.subrun} />}
        {exec.kind === "human_review" && exec.review && run.project_id && <ReviewBox project={run.project_id} reviewId={exec.review} exec={exec} canDecide={canControl} />}

        <KV
          rows={[
            ["id", <span className="mono">{exec.id}</span>],
            ["activation", exec.activation ? String(exec.activation) : undefined],
            ["component", exec.component],
            ["description", exec.description],
            ["started", exec.started_at ? fmtTime(exec.started_at) : undefined],
            ["duration", exec.started_at ? elapsed(exec.started_at, exec.ended_at, now) : undefined],
            ["attempt", exec.max_attempts > 1 ? `${exec.attempt} / ${exec.max_attempts}` : undefined],
            ["command", exec.task ? <span className="mono wrap"><LogText text={`$ ${exec.task.command_line}`} system /></span> : undefined],
            ["cwd", exec.task?.cwd ?? exec.agent?.cwd],
            ["exit code", exec.task?.exit_code !== undefined && exec.task?.exit_code !== null ? String(exec.task.exit_code) : undefined],
            [
              "worker",
              exec.agent?.worker ? (
                run.project_id ? (
                  <a className="tag tag-worker" href={agentHref(run.project_id, exec.agent.worker, run.worktree ?? "")} title={`Role ${exec.agent.worker} in ${placeLabel(run.worktree ?? "")}: what this worker is doing and has done`}>
                    {workerLabel(exec.agent.worker, run.worktree)}
                  </a>
                ) : (
                  <span className="tag tag-worker">{workerLabel(exec.agent.worker, run.worktree)}</span>
                )
              ) : undefined,
            ],
            ["runtime", exec.agent?.runtime],
            ["session", exec.agent?.session_id ? <Copyable text={exec.agent.session_id} /> : undefined],
            ["model", execModelText(exec.agent)],
            ["permissions", exec.agent?.permission_mode],
            [
              "denied tools",
              exec.agent?.denied_tools?.length ? (
                <span>
                  <span className="tag tag-warn" title={exec.agent.denied_tools.join("\n")}>
                    {exec.agent.denied_tools.length} denied by permissions
                  </span>
                  {allow.map((a) => (
                    <span key={a.rule} className="allow-offer">
                      <button className="btn small" disabled={busy} title={a.title} onClick={() => void allowRule(a.rule, false)}>
                        {a.label}
                      </button>
                      <button className="btn small" disabled={busy} title={`${a.title}, then restarts this run (a running one is cancelled)`} onClick={() => void allowRule(a.rule, true)}>
                        Allow and retry
                      </button>
                    </span>
                  ))}
                </span>
              ) : undefined,
            ],
            [
              "warnings",
              exec.agent?.warnings?.length ? (
                <span className="tag tag-warn" title={exec.agent.warnings.join("\n")}>
                  {exec.agent.warnings.join("; ")}
                </span>
              ) : undefined,
            ],
            ["turns / cost", exec.agent ? `${exec.agent.num_turns} · ${fmtCost(exec.agent.cost_usd)}` : undefined],
            ["all activations", nodeTotal > 0 ? `${activations.length} · ${fmtCost(nodeTotal)}` : undefined],
          ]}
        />

        {isRoot
          ? !isEmpty(inputs) && (
              <Section title="Inputs" defaultOpen={false}>
                <JsonView value={inputs} />
              </Section>
            )
          : rows.length > 0 && (
              <Section title={`Inputs (${rows.length})`} defaultOpen>
                <div className="input-rows">
                  {rows.map((r) => (
                    <div key={r.name} className="input-row">
                      <div className="input-head">
                        <span className="mono strong">{r.name}</span>
                        {r.source && <span className={`mono small ${r.source === "literal" ? "muted" : "input-src"}`}>{r.source === "literal" ? "literal" : `← ${r.source}`}</span>}
                        {!r.required && <span className="muted small">optional</span>}
                      </div>
                      {r.hasValue ? <JsonView value={r.value} collapsedLines={8} /> : <span className="muted small">no value</span>}
                    </div>
                  ))}
                </div>
              </Section>
            )}
        {!isEmpty(outputs) && (
          <Section title="Outputs" defaultOpen={exec.status !== "running"}>
            <JsonView value={outputs} />
          </Section>
        )}

        <ExecScreenshots runId={run.id} execId={exec.id} refreshKey={entries.filter((e) => e.kind === "screenshot").length} />

        <LogView exec={exec} entries={entries} loaded={loaded} pins={pinning ? logPinsCtx : undefined} focusSeq={pinning?.focusSeq ?? null} />
      </div>

      {canControl && exec.agent?.accepts_input && <MessageBox runId={run.id} executionId={exec.id} />}
    </div>
  );
}

/** A sub-pipeline execution's sub-run: what it is doing, a link to open it, earlier attempts. */
function SubRunBox({ sub }: { sub: SubRunInfo }) {
  return (
    <div className="callout subrun-box">
      <div className="subrun-line">
        <span className="wrap">{subRunText(sub)}</span>
        <span className="muted small">{fmtCost(sub.cost_usd)}</span>
        <a className="btn small" href={runHref(sub.run_id)} title="Open the sub-run (or double-click the node)">
          Open ↗
        </a>
      </div>
      {sub.attempts && sub.attempts.length > 0 && (
        <div className="muted small">
          earlier attempts:{" "}
          {sub.attempts.map((id, i) => (
            <span key={id}>
              {i > 0 && ", "}
              <a className="mono" href={runHref(id)}>
                {id}
              </a>
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

function MessageBox({ runId, executionId }: { runId: string; executionId: string }) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const send = async () => {
    const t = text.trim();
    if (!t) return;
    setBusy(true);
    setErr(null);
    try {
      await api.sendMessage(runId, executionId, t);
      setText("");
    } catch (e) {
      setErr(String((e as Error).message));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="msgbox">
      {err && <div className="callout error">{err}</div>}
      <textarea
        value={text}
        placeholder="Send a follow-up message to this agent session…  (Ctrl+Enter)"
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) void send();
        }}
        rows={2}
      />
      <button className="btn primary" disabled={busy || !text.trim()} onClick={() => void send()}>
        Send
      </button>
    </div>
  );
}
