import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { AppInstance, AppSetting } from "../../api/types";
import { instanceLive, instanceStatusLabel, linkInstanceUrl, ownerLabel } from "../../util/screenshots";
import { Stamp } from "../Stamp";
import "../../pages/library.css";

/**
 * Project settings "App": how agents start a throwaway instance of the project's app for previews and
 * screenshots (the `app` setting, docs/screenshots.md), and the instances running now with their log.
 * The setting is read-only here: Prime sets it with `update_project`, admins with `PATCH app`.
 */
export function AppSection({ projectId, app, canManage }: { projectId: string; app?: AppSetting; canManage: boolean }) {
  const [instances, setInstances] = useState<AppInstance[]>([]);
  const [err, setErr] = useState<string | null>(null);
  const [log, setLog] = useState<{ id: string; lines: string[] } | null>(null);
  const [tick, setTick] = useState(0);
  useEffect(() => {
    let alive = true;
    api
      .appInstances(projectId)
      .then((r) => alive && (setInstances(r.instances), setErr(null)))
      .catch((e) => alive && setErr((e as Error).message));
    // Instances change on their own (ready, stopped): look again while any is live.
    const t = window.setTimeout(() => setTick((n) => n + 1), 5000);
    return () => {
      alive = false;
      window.clearTimeout(t);
    };
  }, [projectId, tick]);
  const showLog = (id: string) => api.appInstanceLog(projectId, id).then(setLog, (e) => setErr((e as Error).message));
  const stop = (id: string) => api.stopAppInstance(projectId, id).then(() => setTick((n) => n + 1), (e) => setErr((e as Error).message));
  const linkUrls = linkInstanceUrl(window.location.host);
  const env = Object.entries(app?.env ?? {});
  return (
    <div className="pdetail-section">
      <div className="pdetail-h">App</div>
      <div className="muted small">
        How agents start a throwaway instance of this project's app to look at it (<code>app_start</code>, then <code>screenshot</code>). It builds nothing.
      </div>
      {app?.start ? (
        <div className="kv-mini">
          <span className="muted">start</span>
          <code className="small tc-cmd">{app.start}</code>
          <span className="muted">ready</span>
          <span className="small">
            <code>{app.ready_path ?? "/"}</code> within {app.ready_timeout_secs ?? 60} s
          </span>
          {app.seed && (
            <>
              <span className="muted">seed</span>
              <code className="small tc-cmd">{app.seed}</code>
            </>
          )}
          <span className="muted">runs in</span>
          <span className="small">
            {app.cwd ?? "worktree"} · at most {app.max_instances ?? 2} · {app.max_lifetime_mins ?? 30} min
          </span>
          {env.map(([k, v]) => (
            <span key={k} style={{ display: "contents" }}>
              <span className="muted mono">{k}</span>
              <code className="small tc-cmd">{v}</code>
            </span>
          ))}
        </div>
      ) : (
        <div className="muted small">No app defined.</div>
      )}
      {err && <div className="callout error small">{err}</div>}
      {instances.length > 0 && (
        <div className="kv-mini">
          {instances.map((i) => (
            <span key={i.id} style={{ display: "contents" }}>
              <span className="mono small">{i.id}</span>
              <span className="small">
                {instanceStatusLabel(i)} · {ownerLabel(i.owner)} · {linkUrls && i.status === "ready" ? <a href={i.url} target="_blank" rel="noreferrer">{i.url}</a> : <code>{i.url}</code>}
                {instanceLive(i) && (
                  <>
                    {" "}
                    · until <Stamp ts={i.expires_at} />
                  </>
                )}{" "}
                <button className="btn small" onClick={() => void showLog(i.id)}>
                  Log
                </button>
                {canManage && instanceLive(i) && (
                  <button className="btn small" onClick={() => void stop(i.id)}>
                    Stop
                  </button>
                )}
                {i.error && <div className="err-line small">{i.error.split("\n")[0]}</div>}
              </span>
            </span>
          ))}
        </div>
      )}
      {log && (
        <div className="small">
          <div className="muted">
            Log of {log.id}{" "}
            <button className="btn small" onClick={() => setLog(null)}>
              Close
            </button>
          </div>
          <pre className="mono tiny" style={{ maxHeight: 240, overflow: "auto" }}>
            {log.lines.join("\n") || "(empty)"}
          </pre>
        </div>
      )}
      <div className="muted small">
        Ask Prime to change it (<code>update_project</code> with <code>app</code>), or <code>PATCH /api/projects/{projectId}</code> with <code>app</code>.
      </div>
    </div>
  );
}
