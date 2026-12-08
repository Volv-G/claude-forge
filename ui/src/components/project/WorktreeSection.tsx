import type { Project } from "../../api/types";

/**
 * Project settings "Worktrees": the per-worktree env vars and the build-folder seeding (`worktree_seed`,
 * docs/worktrees.md). Read-only here: Prime sets them with `update_project`, operators with `PATCH`.
 */
export function WorktreeSection({ p }: { p: Project }) {
  const env = Object.entries(p.worktree_env ?? {});
  const seed = p.worktree_seed ?? [];
  const cleanup = p.worktree_cleanup;
  return (
    <div className="pdetail-section">
      <div className="pdetail-h">Worktrees</div>
      <div className="muted small">
        What runs in a worktree get: env vars, build folders seeded from a template folder, and folders deleted when the worktree goes.
      </div>
      <div className="kv-mini">
        <span className="muted">env</span>
        {env.length ? (
          <span className="small">
            {env.map(([k, v]) => (
              <div key={k}>
                <code>
                  {k}={v}
                </code>
              </div>
            ))}
          </span>
        ) : (
          <span className="muted small">none</span>
        )}
        <span className="muted" title="Copied into a NEW worktree when it is created">
          seed
        </span>
        {seed.length ? (
          <span className="small">
            {seed.map((s, i) => (
              <div key={i}>
                <code>{s.from}</code> → <code>{s.to || "CARGO_TARGET_DIR of the env"}</code>
              </div>
            ))}
          </span>
        ) : (
          <span className="muted small">off</span>
        )}
        <span className="muted">cleanup</span>
        {cleanup ? (
          cleanup.length ? (
            <span className="small">
              {cleanup.map((c) => (
                <div key={c}>
                  <code>{c}</code>
                </div>
              ))}
            </span>
          ) : (
            <span className="muted small">off</span>
          )
        ) : (
          <span className="muted small">default (CARGO_TARGET_DIR of the env)</span>
        )}
      </div>
    </div>
  );
}
