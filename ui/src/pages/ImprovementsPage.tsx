import { useCallback, useEffect, useMemo, useState } from "react";
import { api } from "../api/client";
import type { ImprovementReport, Proposal, ProposalAction, ReportFinding, ReportSummary } from "../api/types";
import { SurfaceHeader } from "../components/ui/SurfaceHeader";
import { useAuth } from "../state/auth";
import { useProjectName } from "../state/projectNames";
import { useAction } from "../state/useAction";
import { backCrumb, projectCrumbs } from "../util/crumbs";
import { fmtCost, fmtRelative } from "../util/format";
import {
  ACTION_LABEL,
  STATUS_LABEL,
  changeTexts,
  evidenceHref,
  headlinePairs,
  improvementsHref,
  measurementText,
  proposalActions,
  savingsText,
  statusTone,
} from "../util/improvements";
import { lineDiff } from "../util/diff";
import "./improvements.css";

/**
 * The reports of the self-improvement analysis (docs/design/self-improvement.md 5.4): the list, one report with its
 * findings and proposals, and the decisions. Reading is for everybody who can read the project; deciding needs the prime
 * role, because proposals change roles and pipelines. `projectId` null is the overseer's tab (all projects).
 */
export function ImprovementsPage({ projectId, reportId }: { projectId: string | null; reportId: string | null }) {
  const { canManagePrime } = useAuth();
  const project = useProjectName(projectId);
  const [reports, setReports] = useState<ReportSummary[] | null>(null);
  const [report, setReport] = useState<ImprovementReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { run, working } = useAction(setError);
  const selected = reportId ?? reports?.[0]?.id ?? null;

  const loadList = useCallback(async () => {
    try {
      setReports((await api.improvements(projectId)).reports);
    } catch (e) {
      setError((e as Error).message);
      setReports([]);
    }
  }, [projectId]);
  const loadReport = useCallback(async () => {
    if (!selected) return setReport(null);
    try {
      setReport(await api.improvement(projectId, selected));
    } catch (e) {
      setError((e as Error).message);
      setReport(null);
    }
  }, [projectId, selected]);
  useEffect(() => void loadList(), [loadList]);
  useEffect(() => void loadReport(), [loadReport]);

  const decide = (p: Proposal, action: ProposalAction) =>
    run(() => api.decideProposal(projectId, report!.id, p.id, action), {
      confirmText: action === "revert" ? `Revert “${p.title}”? The old value is put back, unless it was changed since.` : undefined,
      after: () => void Promise.all([loadReport(), loadList()]),
    });

  const crumbs = projectId
    ? projectCrumbs(projectId, project?.name, project?.deleted, { label: "Improvements", href: improvementsHref(projectId) })
    : backCrumb("Overseer", "#/overseer");
  const open = (reports ?? []).reduce((n, r) => n + r.open, 0);

  return (
    <>
      <SurfaceHeader
        crumbs={crumbs}
        icon={<span aria-hidden="true">↗</span>}
        title={projectId ? "Improvements" : "Improvements of all projects"}
        badges={open > 0 ? <span className="pill st-pending" title="Proposals waiting for a decision">{open} waiting</span> : undefined}
      />
      <div className="page imp">
        {error && <div className="callout error">{error}</div>}
        {reports === null && <div className="muted pad">Loading…</div>}
        {reports?.length === 0 && !error && (
          <div className="callout">
            No reports yet. The built-in <code>self-improve</code> pipeline writes one; ask Prime to schedule it weekly.
          </div>
        )}
        {reports && reports.length > 0 && (
          <div className="imp-cols">
            <nav className="imp-list" aria-label="Reports">
              {reports.map((r) => (
                <a key={r.id} className={`imp-item ${r.id === selected ? "sel" : ""}`} href={improvementsHref(projectId, r.id)}>
                  <span className="strong">{fmtRelative(r.created_at)}</span>
                  <span className="muted small">
                    {r.findings} finding{r.findings === 1 ? "" : "s"} · {r.proposals} proposal{r.proposals === 1 ? "" : "s"}
                  </span>
                  {r.open > 0 && <span className="pill st-pending">{r.open} waiting</span>}
                </a>
              ))}
            </nav>
            {report && <ReportView report={report} canDecide={canManagePrime} working={working} onDecide={decide} showProject={!projectId} />}
          </div>
        )}
      </div>
    </>
  );
}

function ReportView({ report, canDecide, working, onDecide, showProject }: { report: ImprovementReport; canDecide: boolean; working: boolean; onDecide: (p: Proposal, a: ProposalAction) => void; showProject: boolean }) {
  const pairs = useMemo(() => headlinePairs(report.headline), [report.headline]);
  return (
    <div className="imp-report">
      <div className="imp-headline">
        {pairs.map(([k, v]) => (
          <span key={k} className="tag" title={k}>
            {k}: {v}
          </span>
        ))}
        <span className="tag" title="What the analysis itself cost">
          analysis {fmtCost(report.cost_usd)}
        </span>
        <span className="muted small">
          {new Date(report.window[0]).toLocaleDateString()} – {new Date(report.window[1]).toLocaleDateString()}
        </span>
      </div>
      <h3>Findings</h3>
      {report.findings.length === 0 && <div className="muted small">None.</div>}
      {report.findings.map((f) => (
        <FindingCard key={f.rank} f={f} />
      ))}
      <h3>Proposals</h3>
      {report.proposals.length === 0 && <div className="muted small">The analysis proposed no change.</div>}
      {report.proposals.map((p) => (
        <ProposalCard key={p.id} p={p} finding={report.findings.find((f) => f.rank === p.finding)} canDecide={canDecide} working={working} onDecide={onDecide} showProject={showProject} />
      ))}
    </div>
  );
}

function FindingCard({ f }: { f: ReportFinding }) {
  const savings = savingsText(f.savings);
  return (
    <div className="imp-card">
      <div className="imp-card-head">
        <span className="strong">
          #{f.rank} {f.title}
        </span>
        {savings && <span className="tag" title={f.savings?.basis}>{savings}</span>}
        <span className="tag" title="How sure the analysis is">{Math.round(f.confidence * 100)}% sure</span>
      </div>
      {f.explanation && <p className="small">{f.explanation}</p>}
      {f.evidence.length > 0 && (
        <div className="small imp-evidence">
          evidence:{" "}
          {f.evidence.map((e, i) => {
            const href = evidenceHref(e);
            return href ? (
              <a key={i} href={href}>
                {i + 1}
              </a>
            ) : (
              <span key={i} className="muted" title="not a link in this app">
                {i + 1}
              </span>
            );
          })}
        </div>
      )}
    </div>
  );
}

function ProposalCard({ p, finding, canDecide, working, onDecide, showProject }: { p: Proposal; finding?: ReportFinding; canDecide: boolean; working: boolean; onDecide: (p: Proposal, a: ProposalAction) => void; showProject: boolean }) {
  const texts = useMemo(() => changeTexts(p.change, p.captured), [p.change, p.captured]);
  const diff = useMemo(() => (p.change.kind === "advice" ? [] : lineDiff(texts.before, texts.after)), [p.change.kind, texts]);
  const actions = canDecide ? proposalActions(p) : [];
  const savings = savingsText(finding?.savings);
  return (
    <div className="imp-card">
      <div className="imp-card-head">
        <span className="strong">
          {p.id} {p.title}
        </span>
        <span className={`pill ${statusTone(p.status)}`}>{STATUS_LABEL[p.status]}</span>
        {showProject && <span className="tag">{p.project}</span>}
        {savings && <span className="tag" title={finding?.savings?.basis}>{savings}</span>}
      </div>
      <div className="muted small">Changes: {texts.label}</div>
      {p.rationale && <p className="small">{p.rationale}</p>}
      {p.creates_project_copy && (
        <div className="callout warn small">This creates a project copy of a built-in pipeline: future fixes to the shipped one won't reach this project. Reverting deletes the copy.</div>
      )}
      {p.risk && <div className="small"><span className="muted">Risk:</span> {p.risk}</div>}
      {p.expected && p.expected.metric && (
        <div className="small muted">
          Expected: {p.expected.metric} of {p.expected.subject || "the subject"} {p.expected.direction} {p.expected.estimate}
        </div>
      )}
      {p.change.kind === "advice" ? (
        <div className="imp-advice small">{texts.after}</div>
      ) : (
        <pre className="imp-diff" aria-label={`Change of ${texts.label}`}>
          {diff.map((l, i) => (
            <div key={i} className={`imp-line ${l.kind}`}>
              <span className="imp-mark" aria-hidden="true">{l.kind === "add" ? "+" : l.kind === "del" ? "−" : " "}</span>
              {l.text || " "}
            </div>
          ))}
        </pre>
      )}
      {p.error && <div className="callout error small">{p.error}</div>}
      {p.status === "applied" && (
        <div className="imp-measure small" title="The proposal's metric before and after it was applied">
          <span className="muted">Measured:</span> {measurementText(p.measurement)}
        </div>
      )}
      {p.decided_by && <div className="muted tiny">{p.status === "reverted" ? "reverted" : "decided"} by {p.decided_by}</div>}
      {actions.length > 0 && (
        <div className="pv-row">
          {actions.map((a) => (
            <button key={a} className={`btn small ${a === "approve" ? "primary" : ""}`} disabled={working} onClick={() => onDecide(p, a)}>
              {ACTION_LABEL[a]}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
