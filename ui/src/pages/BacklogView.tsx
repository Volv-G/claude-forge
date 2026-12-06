import { useEffect, useMemo, useState } from "react";
import { api } from "../api/client";
import type { BacklogItem, BacklogItemAction, ReviewPolicy, RunSummary, WorktreeInfo } from "../api/types";
import { BacklogGraph } from "../components/project/BacklogGraph";
import { BacklogItemDrawer } from "../components/project/BacklogItemDrawer";
import { BacklogLedger } from "../components/project/BacklogLedger";
import { BacklogSettingsModal } from "../components/project/BacklogSettingsModal";
import { ProgressBar } from "../components/project/BacklogsSection";
import { LabelChip } from "../components/Labels";
import { RowMenu } from "../components/ui/RowMenu";
import { SurfaceHeader } from "../components/ui/SurfaceHeader";
import { useAuth } from "../state/auth";
import { useBacklog } from "../state/backlogState";
import { useProjectName } from "../state/projectNames";
import { useAction } from "../state/useAction";
import { usePolling } from "../state/usePolling";
import { useUsageHold } from "../state/usageHold";
import { bannerFor } from "../util/usageHold";
import {
  STATUS_LABEL,
  activeText,
  attemptText,
  canReorder,
  concurrencyText,
  costText,
  countsOf,
  currentRun,
  depsText,
  groupItems,
  itemActions,
  openTarget,
  placeText,
  policyText,
  progressOf,
  progressText,
  reorderedIds,
  runLine,
  runStatusText,
  runTone,
  worktreeChip,
  stateLabel,
  stateTone,
  statusTone,
  workText,
} from "../util/backlog";
import { projectCrumbs } from "../util/crumbs";
import { fmtCost, fmtRelative } from "../util/format";
import { projectHref, runHref } from "../util/routes";
import { navigate } from "../util/nav";
import { backlogPolicy, itemReview, policyChipText, sourceLabel } from "../util/reviews";
import { PersonGlyph } from "../components/ui/PersonGlyph";
import "../components/review.css";
import "../components/project/backlog.css";

/** One backlog: its header, the brief and the items grouped by what they are doing (docs/design/backlog.md, section 11). */
export function BacklogView({ projectId, id }: { projectId: string; id: string }) {
  const { can } = useAuth();
  const project = useProjectName(projectId);
  const { backlog, connected, error, setError, reload } = useBacklog(projectId, id);
  const { run, working } = useAction(setError);
  const [drawer, setDrawer] = useState<{ item: BacklogItem | null } | null>(null);
  const [settings, setSettings] = useState(false);
  const [editBrief, setEditBrief] = useState<string | null>(null);
  const [briefOpen, setBriefOpen] = useState(false);
  const [dragging, setDragging] = useState<string | null>(null);
  const [tab, setTab] = useState<"list" | "graph" | "ledger">("list");
  const [runs, setRuns] = useState<Record<string, RunSummary>>({});
  const [trees, setTrees] = useState<Record<string, WorktreeInfo>>({});
  const canWrite = can("operator");
  // While a usage hold is in force no item starts (docs/design/usage-limits.md section 6.6).
  const hold = bannerFor(useUsageHold(true).view);
  const items = useMemo(() => Object.values(backlog?.items ?? {}), [backlog]);
  const groups = useMemo(() => groupItems(items), [items]);
  const crumbs = projectCrumbs(projectId, project?.name, false, { label: "Backlogs", href: projectHref(projectId) });
  // The project's human review policy: what the backlog's runs get when the backlog sets none.
  const [projectPolicy, setProjectPolicy] = useState<ReviewPolicy | null | undefined>(undefined);
  useEffect(() => {
    let alive = true;
    api
      .project(projectId)
      .then((d) => alive && setProjectPolicy(d.project.human_review ?? null))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [projectId]);

  // The live status of the inner runs and the worktrees of the items, polled while the page is open.
  const anyRun = items.some((i) => i.attempts.length > 0);
  const anyTree = items.some((i) => i.worktree);
  usePolling(() => api.runs(), { onData: (rs) => setRuns(Object.fromEntries(rs.filter((r) => r.project_id === projectId).map((r) => [r.id, r]))), intervalMs: 4000, enabled: anyRun }, [projectId, anyRun]);
  usePolling(() => api.worktrees(projectId), { onData: (r) => setTrees(Object.fromEntries(r.worktrees.map((w) => [w.id, w]))), intervalMs: 8000, enabled: anyTree }, [projectId, anyTree]);

  if (!backlog) {
    return (
      <>
        <SurfaceHeader crumbs={crumbs} icon={<span aria-hidden="true">☰</span>} title={id} />
        <div className="page">{error ? <div className="callout error">{error}</div> : <div className="muted pad">Loading…</div>}</div>
      </>
    );
  }

  const state = backlog.derived_state ?? backlog.state;
  const rev = backlog.rev;
  const control = (s: "active" | "paused" | "stopped") => run(async () => (await api.patchBacklog(projectId, id, { state: s }), await reload()));
  const act = (item: BacklogItem, action: string) => {
    const spec = itemActions(item).find((a) => a.key === action);
    if (action === "remove") return run(async () => (await api.removeBacklogItem(projectId, id, item.id), await reload()), { confirmText: spec?.confirm });
    return run(async () => (await api.backlogItemAction(projectId, id, item.id, action as BacklogItemAction), await reload()), { confirmText: spec?.confirm });
  };
  const drop = (over: string) => {
    const order = dragging ? reorderedIds(items, dragging, over) : null;
    setDragging(null);
    if (order) void run(async () => (await api.reorderBacklog(projectId, id, order, rev), await reload()));
  };
  const progress = progressOf(countsOf(items));
  const reviewPolicy = projectPolicy === undefined && !backlog.settings.human_review ? null : backlogPolicy(backlog.settings.human_review, projectPolicy, id);

  return (
    <>
      <SurfaceHeader
        crumbs={crumbs}
        icon={<span aria-hidden="true">☰</span>}
        title={backlog.title}
        badges={
          <>
            <span className={`pill ${stateTone(state)}`}>{stateLabel(state)}</span>
            <span className="tag" title="Items running / items at once">{concurrencyText(backlog)}</span>
            <span className="tag" title="Cost so far / budget">{costText(backlog, fmtCost)}</span>
            {reviewPolicy && (
              <span
                className="tag tag-review"
                title={`The human review policy of this backlog's runs, from ${sourceLabel(reviewPolicy.source)} (a run or an item's arguments can override it; change it in Settings)`}
              >
                <PersonGlyph size={10} /> {policyChipText(reviewPolicy)}
              </span>
            )}
            {!connected && <span className="tag st-pending" title="The live stream is reconnecting">offline</span>}
          </>
        }
        subtitle={progressText(progress)}
        actions={
          canWrite && (
            <>
              {state === "paused" ? (
                <button className="btn small" disabled={working} onClick={() => void control("active")}>
                  Resume
                </button>
              ) : state === "stopped" ? (
                <button className="btn small" disabled={working} onClick={() => void control("active")}>
                  Resume
                </button>
              ) : (
                <button className="btn small" disabled={working} onClick={() => void control("paused")} title="Nothing new starts; running items carry on">
                  Pause
                </button>
              )}
              {state !== "stopped" && (
                <button className="btn small danger" disabled={working} onClick={() => confirm("Stop the backlog?\n\nRunning items are cancelled. Resume starts it again.") && void control("stopped")}>
                  Stop
                </button>
              )}
              <button className="btn small" onClick={() => setSettings(true)}>
                Settings
              </button>
              <button className="btn primary small" onClick={() => setDrawer({ item: null })}>
                + Add item
              </button>
            </>
          )
        }
      />
      <div className="page bl-page">
        {error && <div className="callout error small">{error}</div>}
        {hold && (hold.kind === "limit" || hold.kind === "manual") && <div className="callout small">Waiting for the Claude usage limit: no items start until the hold ends. {hold.text}</div>}
        {backlog.warnings?.map((w) => (
          <div key={w} className="callout small">{w}</div>
        ))}
        <ProgressBar counts={countsOf(items)} />

        <section className="bl-brief">
          <div className="bl-brief-h">
            <button className="pin-fold" aria-expanded={briefOpen} aria-label={briefOpen ? "Collapse the brief" : "Expand the brief"} onClick={() => setBriefOpen((o) => !o)}>
              {briefOpen ? "▾" : "▸"}
            </button>
            <span className="strong">Brief</span>
            <span className="muted small bl-brief-line">{backlog.brief ? backlog.brief.replace(/\s+/g, " ").slice(0, 120) : "none: the shared context of all items"}</span>
            <div className="spacer" />
            {canWrite && editBrief === null && (
              <button className="link small" onClick={() => (setBriefOpen(true), setEditBrief(backlog.brief))}>
                Edit
              </button>
            )}
          </div>
          {briefOpen &&
            (editBrief !== null ? (
              <div className="bl-brief-edit">
                <textarea aria-label="Brief" rows={6} maxLength={4096} value={editBrief} onChange={(e) => setEditBrief(e.target.value)} />
                <div className="pv-row">
                  <button className="btn primary small" disabled={working} onClick={() => void run(async () => (await api.patchBacklog(projectId, id, { brief: editBrief, expected_rev: rev }), setEditBrief(null), await reload()))}>
                    Save
                  </button>
                  <button className="btn small" onClick={() => setEditBrief(null)}>
                    Cancel
                  </button>
                </div>
              </div>
            ) : (
              <pre className="bl-brief-text">{backlog.brief || "(empty)"}</pre>
            ))}
        </section>

        <div className="bl-tabs" role="tablist" aria-label="View">
          {(["list", "graph", "ledger"] as const).map((t) => (
            <button key={t} role="tab" aria-selected={tab === t} className="bl-tab" onClick={() => setTab(t)}>
              {t === "list" ? "List" : t === "graph" ? "Graph" : "Ledger"}
            </button>
          ))}
        </div>

        {tab === "graph" && (
          <BacklogGraph
            items={items}
            runs={runs}
            selectedId={drawer?.item?.id ?? null}
            onSelect={(sel) => setDrawer(sel && backlog.items[sel] ? { item: backlog.items[sel] } : null)}
            onOpen={(sel) => {
              const item = backlog.items[sel];
              if (!item) return;
              const target = openTarget(item);
              if (target.kind === "run") navigate(target.href);
              else setDrawer({ item });
            }}
            onConnect={
              canWrite
                ? (dep, item) => void run(async () => (await api.editBacklogItem(projectId, id, item, { deps: { add: [{ item: dep, on_fail: "wait" }] } }, rev), await reload()))
                : undefined
            }
          />
        )}
        {tab === "ledger" && <BacklogLedger backlog={backlog} />}
        {tab === "list" && items.length === 0 && <div className="muted">No items yet. Add one, or ask Prime to plan the work into this backlog.</div>}
        {tab === "list" &&
          groups.map((g) => (
            <section className="bl-group" key={g.key} aria-label={g.label}>
              <h2 className="bl-group-h">
                {g.label} <span className="muted">{g.items.length}</span>
              </h2>
              {g.items.map((item) => (
                <ItemRow
                  key={item.id}
                  projectId={projectId}
                  item={item}
                  runSummary={(currentRun(item) && runs[currentRun(item)!]) || undefined}
                  worktree={item.worktree ? trees[item.worktree] : undefined}
                  canWrite={canWrite}
                  draggable={canWrite && canReorder(item)}
                  dragging={dragging === item.id}
                  onDragStart={() => setDragging(item.id)}
                  onDragEnd={() => setDragging(null)}
                  onDrop={() => drop(item.id)}
                  onOpen={() => setDrawer({ item })}
                  onAction={(a) => (a === "edit" ? setDrawer({ item }) : void act(item, a))}
                />
              ))}
            </section>
          ))}
      </div>

      {drawer && (
        <BacklogItemDrawer
          key={drawer.item?.id ?? "new"}
          projectId={projectId}
          item={drawer.item ? (backlog.items[drawer.item.id] ?? drawer.item) : null}
          runs={runs}
          otherIds={items.map((i) => i.id).filter((i) => i !== drawer.item?.id)}
          onClose={() => setDrawer(null)}
          onAdd={async (input) => {
            await api.addBacklogItems(projectId, id, [input], rev);
            await reload();
          }}
          onSave={async (itemId, patch) => {
            if (Object.keys(patch).length > 0) await api.editBacklogItem(projectId, id, itemId, patch, rev);
            await reload();
          }}
        />
      )}
      {settings && (
        <BacklogSettingsModal
          backlog={backlog}
          onClose={() => setSettings(false)}
          onSave={async (s) => {
            await api.patchBacklog(projectId, id, { settings: s as Record<string, unknown>, expected_rev: rev });
            await reload();
          }}
        />
      )}
    </>
  );
}

function ItemRow({
  projectId,
  item,
  runSummary,
  worktree,
  canWrite,
  draggable,
  dragging,
  onDragStart,
  onDragEnd,
  onDrop,
  onOpen,
  onAction,
}: {
  projectId: string;
  item: BacklogItem;
  runSummary?: RunSummary;
  worktree?: WorktreeInfo;
  canWrite: boolean;
  draggable: boolean;
  dragging: boolean;
  onDragStart: () => void;
  onDragEnd: () => void;
  onDrop: () => void;
  onOpen: () => void;
  onAction: (action: string) => void;
}) {
  const run = currentRun(item);
  const deps = depsText(item);
  const attempt = attemptText(item);
  const at = item.status === "running" ? activeText(runSummary) : "";
  const waiting = item.status === "waiting_for_human" || item.status === "merge_conflict";
  const review = itemReview(item);
  return (
    <div
      className={`bl-item${dragging ? " dragging" : ""}`}
      draggable={draggable}
      onDragStart={(e) => (e.dataTransfer.setData("text/plain", item.id), onDragStart())}
      onDragEnd={onDragEnd}
      onDragOver={(e) => draggable && e.preventDefault()}
      onDrop={(e) => (e.preventDefault(), onDrop())}
      data-item={item.id}
    >
      <div className="bl-item-top">
        {draggable && (
          <span className="bl-grip" aria-hidden="true" title="Drag to reorder">
            ⋮⋮
          </span>
        )}
        <button className="link strong bl-item-title" onClick={onOpen} title={`#${item.id}`}>
          {item.title}
        </button>
        <span className={`pill ${statusTone(item.status)}`}>{STATUS_LABEL[item.status]}</span>
        {review &&
          (review.href ? (
            <a className="tag tag-review-wait" href={review.href} title="Open the review in its run">
              ⏳ {review.text}
            </a>
          ) : (
            <span className="tag tag-review-wait">⏳ {review.text}</span>
          ))}
        {at && (
          <span className="tag bl-at" title="The node of the inner pipeline working now">
            at {at}
          </span>
        )}
        {item.lane && <LabelChip label={item.lane} />}
        {attempt && <span className="muted tiny">{attempt}</span>}
        <div className="spacer" />
        {run && (
          <a className="btn small bl-openrun" href={runHref(run)} title={`Open the run of the latest attempt (${run.slice(0, 8)})`}>
            Open run
            {runSummary && <span className={`pill ${runTone(runSummary.status)}`}>{runStatusText(runSummary)}</span>}
            {runSummary?.usage_held && (
              <span className="tag tag-usage" title="The run waits for the Claude usage limit to reset">
                usage limit
              </span>
            )}
          </a>
        )}
        {canWrite && (
          <RowMenu
            label={`Actions for ${item.title}`}
            items={itemActions(item).map((a) => ({ key: a.key, text: a.text, danger: a.danger, onSelect: () => onAction(a.key) }))}
          />
        )}
      </div>
      <div className="bl-item-sub muted tiny">
        <span>#{item.id}</span>
        {deps && <span>{deps}</span>}
        <span>{workText(item.work)}</span>
        <span>{placeText(item.place)}</span>
        {item.priority !== 0 && <span>priority {item.priority}</span>}
        {item.on_failure != null && <span>on failure: {policyText(item.on_failure)}</span>}
        {item.merge != null && <span>merge: {policyText(item.merge)}</span>}
        {run && (
          <a className={`bl-runline ${runSummary ? runTone(runSummary.status) : ""}`} href={runHref(run)} title="The run of the latest attempt">
            {runSummary ? runLine(runSummary, fmtCost) : `run ${run.slice(0, 8)}`}
          </a>
        )}
        {item.worktree && (
          <a className="tag" href={`${projectHref(projectId)}?section=workers`} title={worktreeChip(item.worktree, worktree).title}>
            {worktreeChip(item.worktree, worktree).text}
          </a>
        )}
        {item.attempts.length > 0 && item.attempts[item.attempts.length - 1].ended_at && <span>{fmtRelative(item.attempts[item.attempts.length - 1].ended_at)}</span>}
      </div>
      {item.blocked_by && (item.status === "blocked" || item.status === "merge_conflict") && <div className="bl-item-note small">{item.status === "blocked" ? `blocked: ${item.blocked_by}` : item.blocked_by}</div>}
      {waiting && !item.blocked_by && <div className="bl-item-note small">Waiting for your answer in the question dialog, or use the menu.</div>}
      {item.summary && item.status !== "queued" && <div className="bl-item-summary small">{item.summary}</div>}
    </div>
  );
}
