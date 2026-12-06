import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { ToolchainInfo } from "../../api/types";
import { toolchainSourceText } from "../../util/library";
import "../../pages/library.css";

/**
 * Project settings "Toolchain": the build/test/lint/format/typecheck commands runs get
 * (`FORGE_CMD_*`), where each comes from (setting, detected, none), and the env and wrapper.
 * Read-only: Prime sets them with `update_project`, admins with `PATCH toolchain`.
 */
export function ToolchainSection({ projectId, refreshKey }: { projectId: string; /** Changes when the project changes: reload. */ refreshKey?: unknown }) {
  const [info, setInfo] = useState<ToolchainInfo | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    api
      .toolchain(projectId)
      .then((i) => {
        setInfo(i);
        setErr(null);
      })
      .catch((e) => setErr((e as Error).message));
  }, [projectId, refreshKey]);
  const env = Object.entries(info?.settings.env ?? {});
  return (
    <div className="pdetail-section">
      <div className="pdetail-h">Toolchain</div>
      <div className="muted small">
        The commands the built-in pipelines (dev-loop, feature) use when their inputs are empty; every run gets them as <code>FORGE_CMD_*</code>.
        Unset commands are detected from the repository{info?.effective.ecosystem ? ` (${info.effective.ecosystem})` : ""}.
      </div>
      {err && <div className="callout error small">{err}</div>}
      {info && (
        <div className="kv-mini">
          {info.effective.commands.map((c) => (
            <span key={c.key} style={{ display: "contents" }}>
              <span className="muted">{c.key}</span>
              <span className="small">
                {c.command ? <code className="tc-cmd">{c.command}</code> : <span className="muted">none</span>}{" "}
                <span className={`tc-src tc-${c.source}`} title={c.source === "setting" ? "set in the project's toolchain settings" : c.source === "detected" ? "detected from the repository's files" : "no command"}>
                  {toolchainSourceText(c, info.effective.ecosystem)}
                </span>
                {c.wrapped && (
                  <span className="tc-src" title={`wrapped by the test_wrapper: ${info.settings.test_wrapper ?? ""}`}>
                    wrapped
                  </span>
                )}
              </span>
            </span>
          ))}
          {info.settings.test_wrapper && (
            <span style={{ display: "contents" }}>
              <span className="muted">wrapper</span>
              <code className="small tc-cmd">{info.settings.test_wrapper}</code>
            </span>
          )}
          {env.map(([k, v]) => (
            <span key={k} style={{ display: "contents" }}>
              <span className="muted mono">{k}</span>
              <code className="small tc-cmd">{v}</code>
            </span>
          ))}
        </div>
      )}
      <div className="muted small">
        Ask Prime to change them (<code>update_project</code> with <code>toolchain</code>), or <code>PATCH /api/projects/{projectId}</code> with{" "}
        <code>toolchain</code>.
      </div>
    </div>
  );
}
