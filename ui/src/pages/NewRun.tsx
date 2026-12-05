import { useEffect, useMemo, useState } from "react";
import { api, ApiError } from "../api/client";
import type { Diagnostic, GraphView, InputSpec, JsonObject, JsonValue, PipelineListItem, Project, WorktreeInfo } from "../api/types";
import { Diagnostics } from "../components/common";
import { RunCrumb } from "../components/RunCrumb";
import { PipelineGraphView } from "../graph/PipelineGraphView";
import { useAuth } from "../state/auth";
import { hasRole } from "../api/types";
import { navigate, openInNewTab } from "../util/nav";
import { pipelineHref } from "../util/routes";

type Mode = "pipeline" | "yaml";

function initialValue(i: InputSpec): string | boolean {
  const ty = i.type ?? "any";
  if (ty === "boolean") return i.default === true;
  if (i.default === undefined || i.default === null) return "";
  if (typeof i.default === "string") return i.default;
  return ty === "object" || ty === "array" ? JSON.stringify(i.default, null, 2) : String(i.default);
}

/** Convert form strings to typed argument values; returns an error per bad field. */
function buildArguments(inputs: InputSpec[], values: Record<string, string | boolean>) {
  const args: JsonObject = {};
  const errors: Record<string, string> = {};
  for (const i of inputs) {
    const raw = values[i.name];
    const ty = i.type ?? "any";
    if (ty === "boolean") {
      args[i.name] = !!raw;
      continue;
    }
    const s = typeof raw === "string" ? raw : "";
    if (s.trim() === "") {
      if (!i.optional && i.default === undefined) errors[i.name] = "required";
      continue; // let the server apply the default
    }
    try {
      let v: JsonValue;
      switch (ty) {
        case "number":
          v = Number(s);
          if (Number.isNaN(v)) throw new Error("not a number");
          break;
        case "integer":
          v = Number(s);
          if (!Number.isInteger(v)) throw new Error("not an integer");
          break;
        case "object":
        case "array":
          v = JSON.parse(s) as JsonValue;
          if (ty === "array" ? !Array.isArray(v) : typeof v !== "object" || v === null || Array.isArray(v))
            throw new Error(`not a JSON ${ty}`);
          break;
        default:
          v = s;
      }
      args[i.name] = v;
    } catch (e) {
      errors[i.name] = (e as Error).message;
    }
  }
  return { args, errors };
}

function InputsForm({
  inputs,
  values,
  errors,
  onChange,
}: {
  inputs: InputSpec[];
  values: Record<string, string | boolean>;
  errors: Record<string, string>;
  onChange: (name: string, v: string | boolean) => void;
}) {
  if (!inputs.length) return <div className="muted small">This pipeline takes no inputs.</div>;
  return (
    <div className="form">
      {inputs.map((i) => {
        const ty = i.type ?? "any";
        const v = values[i.name];
        const long = ty === "object" || ty === "array" || (typeof v === "string" && (v.length > 60 || v.includes("\n"))) || ty === "any" || ty === "string";
        return (
          <label key={i.name} className={`field ${errors[i.name] ? "invalid" : ""}`}>
            <span className="field-label">
              <span className="mono">{i.name}</span>
              <span className="field-type">{ty}</span>
              {i.optional ? <span className="field-opt">optional</span> : i.default === undefined ? <span className="field-req">required</span> : null}
            </span>
            {i.description && <span className="field-desc">{i.description}</span>}
            {ty === "boolean" ? (
              <input type="checkbox" checked={!!v} onChange={(e) => onChange(i.name, e.target.checked)} />
            ) : long ? (
              <textarea
                className={ty === "object" || ty === "array" ? "mono" : ""}
                rows={ty === "object" || ty === "array" ? 5 : 3}
                value={typeof v === "string" ? v : ""}
                placeholder={i.default !== undefined ? `default: ${JSON.stringify(i.default)}` : ""}
                onChange={(e) => onChange(i.name, e.target.value)}
              />
            ) : (
              <input
                type={ty === "number" || ty === "integer" ? "number" : "text"}
                step={ty === "integer" ? 1 : "any"}
                value={typeof v === "string" ? v : ""}
                placeholder={i.default !== undefined ? `default: ${JSON.stringify(i.default)}` : ""}
                onChange={(e) => onChange(i.name, e.target.value)}
              />
            )}
            {errors[i.name] && <span className="field-error">{errors[i.name]}</span>}
          </label>
        );
      })}
    </div>
  );
}

/** A pipeline in the picker: project-owned ones shadow global ones of the same name. */
type PickerItem = PipelineListItem & { fromProject: boolean };

export function NewRun({ initialPipeline, projectId }: { initialPipeline?: string | null; projectId?: string | null } = {}) {
  const { me, can } = useAuth();
  const policy = me?.policy;
  const authOn = !!me?.auth_enabled;
  // Pasted YAML runs arbitrary commands: gated by the server's policy role.
  const canYaml = !authOn || hasRole(me?.user?.role, policy?.inline_pipelines_role ?? "admin");
  const isAdmin = can("admin");
  const roots = policy?.workspace_roots ?? [];
  const showWorkspace = isAdmin || roots.length > 0;
  const [mode, setMode] = useState<Mode>("pipeline");
  const [pipelines, setPipelines] = useState<PickerItem[] | null>(null);
  const [project, setProject] = useState<Project | null>(null);
  const [loadErr, setLoadErr] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(initialPipeline ?? null);

  const [yaml, setYaml] = useState("");
  const [yamlInputs, setYamlInputs] = useState<InputSpec[]>([]);
  const [yamlDiags, setYamlDiags] = useState<Diagnostic[]>([]);
  const [yamlErr, setYamlErr] = useState<string | null>(null);
  const [yamlGraph, setYamlGraph] = useState<GraphView | null>(null);
  const [validating, setValidating] = useState(false);

  const [values, setValues] = useState<Record<string, string | boolean>>({});
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({});
  const [workspace, setWorkspace] = useState("");
  const [worktree, setWorktree] = useState("");
  const [worktrees, setWorktrees] = useState<WorktreeInfo[]>([]);
  const [label, setLabel] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [submitErr, setSubmitErr] = useState<{ message: string; diagnostics: Diagnostic[] } | null>(null);

  useEffect(() => {
    let alive = true;
    Promise.all([api.pipelines(), projectId ? api.project(projectId) : Promise.resolve(null)])
      .then(([global, detail]) => {
        if (!alive) return;
        const own: PickerItem[] = (detail?.pipelines ?? []).map((p) => ({ ...p, fromProject: true }));
        const ownNames = new Set(own.map((p) => p.name));
        const all = [...own, ...global.filter((p) => !ownNames.has(p.name)).map((p) => ({ ...p, fromProject: false }))];
        setProject(detail?.project ?? null);
        setWorktrees(detail?.worktrees ?? []);
        setPipelines(all);
        setSelected((cur) => (cur && all.some((p) => p.name === cur) ? cur : all[0]?.name ?? null));
      })
      .catch((e) => alive && setLoadErr((e as Error).message));
    return () => {
      alive = false;
    };
  }, [projectId]);

  const pipeline = pipelines?.find((p) => p.name === selected);
  const inputs = useMemo(() => (mode === "pipeline" ? pipeline?.inputs ?? [] : yamlInputs), [mode, pipeline, yamlInputs]);

  // Reset form values when the input set changes.
  const inputsKey = inputs.map((i) => `${i.name}:${i.type ?? ""}`).join(",");
  useEffect(() => {
    const v: Record<string, string | boolean> = {};
    for (const i of inputs) v[i.name] = initialValue(i);
    setValues(v);
    setFieldErrors({});
    setSubmitErr(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [inputsKey, mode, selected]);

  // Debounced validation of pasted YAML.
  useEffect(() => {
    if (mode !== "yaml") return;
    if (!yaml.trim()) {
      setYamlDiags([]);
      setYamlErr(null);
      setYamlInputs([]);
      setYamlGraph(null);
      return;
    }
    const t = setTimeout(() => {
      setValidating(true);
      api
        .validate(yaml)
        .then((r) => {
          setYamlDiags(r.diagnostics ?? []);
          setYamlErr(r.error ?? null);
          setYamlInputs(r.spec?.inputs ?? []);
          setYamlGraph(r.graph ?? null);
        })
        .catch((e) => setYamlErr((e as Error).message))
        .finally(() => setValidating(false));
    }, 400);
    return () => clearTimeout(t);
  }, [yaml, mode]);

  const loadIntoEditor = async (name: string) => {
    try {
      const d = await api.pipeline(name);
      setYaml(d.yaml);
      setMode("yaml");
    } catch (e) {
      setYamlErr((e as Error).message);
    }
  };

  const start = async () => {
    const { args, errors } = buildArguments(inputs, values);
    setFieldErrors(errors);
    if (Object.keys(errors).length) return;
    setSubmitting(true);
    setSubmitErr(null);
    try {
      const run = await api.startRun({
        ...(mode === "pipeline" ? { pipeline: selected ?? undefined } : { yaml }),
        arguments: args,
        workspace: worktree ? undefined : workspace.trim() || undefined,
        worktree: worktree || undefined,
        label: label.trim() || undefined,
        project: projectId || undefined,
      });
      navigate(`#/runs/${encodeURIComponent(run.id)}`);
    } catch (e) {
      const ae = e as ApiError;
      setSubmitErr({ message: ae.message, diagnostics: ae.diagnostics ?? [] });
    } finally {
      setSubmitting(false);
    }
  };

  const canStart =
    !submitting && (mode === "pipeline" ? !!selected : !!yaml.trim() && !yamlErr && !yamlDiags.some((d) => !d.message.startsWith("loop has no `until`")));

  return (
    <div className="page">
      <div className="page-head">
        {projectId ? (
          <RunCrumb projectId={projectId} last="New run" />
        ) : (
          <button className="btn ghost" onClick={() => navigate("#/runs")}>
            ← Runs
          </button>
        )}
        <h1>New run</h1>
        <div className="tabs">
          <button className={`tab ${mode === "pipeline" ? "active" : ""}`} onClick={() => setMode("pipeline")}>
            Pipeline
          </button>
          {canYaml && (
            <button className={`tab ${mode === "yaml" ? "active" : ""}`} onClick={() => setMode("yaml")}>
              YAML
            </button>
          )}
        </div>
      </div>

      <div className="newrun">
        <div className="newrun-left">
          {mode === "pipeline" ? (
            <>
              {loadErr && <div className="callout error">{loadErr}</div>}
              {pipelines === null && !loadErr && <div className="muted">Loading pipelines…</div>}
              {pipelines?.length === 0 && (
                <div className="muted">No pipelines found. Put .yaml files in the server's pipelines directory, or use the YAML tab.</div>
              )}
              <div className="pipeline-list">
                {pipelines?.map((p) => (
                  <div
                    key={p.name}
                    className={`pipeline-card ${p.name === selected ? "active" : ""}`}
                    onClick={() => setSelected(p.name)}
                  >
                    <div className="pipeline-card-head">
                      <span className="strong">{p.name}</span>
                      {p.fromProject && <span className="tag tag-project">project</span>}
                      {p.diagnostics.length > 0 && <span className="warn small">⚠ {p.diagnostics.length}</span>}
                    </div>
                    {p.description && <div className="muted small">{p.description}</div>}
                    <div className="mono tiny muted">{p.file}</div>
                    {p.name === selected && (
                      <>
                        <Diagnostics items={p.diagnostics} />
                        {canYaml && (
                        <button
                          className="link small"
                          onClick={(e) => {
                            e.stopPropagation();
                            void loadIntoEditor(p.name);
                          }}
                        >
                          edit as YAML
                        </button>
                        )}
                      </>
                    )}
                  </div>
                ))}
              </div>
            </>
          ) : (
            <div className="yaml-editor">
              <textarea
                className="mono"
                spellCheck={false}
                value={yaml}
                onChange={(e) => setYaml(e.target.value)}
                placeholder={"name: my-pipeline\ninputs:\n  - name: goal\nnodes:\n  work:\n    agent:\n      prompt: \"{{ inputs.goal }}\""}
              />
              <div className="yaml-status">
                {validating ? (
                  <span className="muted small">validating…</span>
                ) : yamlErr ? (
                  <div className="callout error">{yamlErr}</div>
                ) : yaml.trim() && yamlDiags.length === 0 ? (
                  <span className="ok small">✓ valid</span>
                ) : null}
                <Diagnostics items={yamlDiags} />
              </div>
              {yamlGraph && (
                <div className="yaml-graph">
                  <PipelineGraphView graph={yamlGraph} height={420} onOpenPipeline={(inner) => openInNewTab(pipelineHref(projectId ?? null, inner))} />
                </div>
              )}
            </div>
          )}
        </div>

        <div className="newrun-right">
          <h2>Inputs</h2>
          <InputsForm
            inputs={inputs}
            values={values}
            errors={fieldErrors}
            onChange={(n, v) => setValues((s) => ({ ...s, [n]: v }))}
          />
          <h2>Run settings</h2>
          <div className="form">
            {worktrees.length > 0 && (
              <label className="field">
                <span className="field-label">worktree</span>
                <span className="field-desc">
                  Run in one of the project's git worktrees instead of the main workspace: every node starts there and agent nodes with a role run as that role's worker in this worktree (its own memory). Only the
                  owning role should edit; reviewers and testers can work there too.
                </span>
                <select value={worktree} onChange={(e) => setWorktree(e.target.value)}>
                  <option value="">main workspace</option>
                  {worktrees.map((t) => (
                    <option key={t.id} value={t.id} disabled={!t.exists}>
                      {t.id} ({t.branch} ← {t.base})
                    </option>
                  ))}
                </select>
              </label>
            )}
            {showWorkspace && !worktree && (
              <label className="field">
                <span className="field-label">workspace</span>
                <span className="field-desc">
                  Working directory for tasks and agents. Defaults to {project ? "the project's" : "the server's"} workspace.
                  {!isAdmin && roots.length > 0 && (
                    <>
                      {" "}Must be inside:{" "}
                      {roots.map((r) => (
                        <code key={r} className="mono">
                          {r}{" "}
                        </code>
                      ))}
                    </>
                  )}
                </span>
                <input
                  type="text"
                  className="mono"
                  value={workspace}
                  onChange={(e) => setWorkspace(e.target.value)}
                  placeholder={project?.workspace || policy?.default_workspace || "C:\\path\\to\\repo"}
                />
              </label>
            )}
            <label className="field">
              <span className="field-label">label</span>
              <input type="text" value={label} onChange={(e) => setLabel(e.target.value)} placeholder="optional name for this run" />
            </label>
          </div>
          {submitErr && (
            <div className="callout error">
              {submitErr.message}
              <Diagnostics items={submitErr.diagnostics} />
            </div>
          )}
          <button className="btn primary big" disabled={!canStart} onClick={() => void start()}>
            {submitting ? "Starting…" : "▶ Start run"}
          </button>
        </div>
      </div>
    </div>
  );
}
