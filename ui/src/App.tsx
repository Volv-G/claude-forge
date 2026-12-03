import { Icon } from "./components/Icon";
import { PageView } from "./components/PageView";
import { useEffect, useState } from "react";
import { api, MOCK } from "./api/client";
import type { Health } from "./api/types";
import { RunsList } from "./pages/RunsList";
import { NewRun } from "./pages/NewRun";
import { RunView } from "./pages/RunView";
import { Login } from "./pages/Login";
import { Users } from "./pages/Users";
import { ProjectsPage } from "./pages/ProjectsPage";
import { OverseerPage } from "./pages/OverseerPage";
import { KnowledgePage, knowledgeRoute } from "./pages/KnowledgePage";
import { AgentView } from "./components/AgentView";
import { ActivityIndicator } from "./components/ActivityIndicator";
import { UserMenu } from "./components/UserMenu";
import { AuthProvider, useAuth } from "./state/auth";
import { navigate, useHashRoute } from "./util/format";
import { useVisualViewportVar } from "./util/mobile";

function useHealth() {
  const [health, setHealth] = useState<Health | null>(null);
  const [down, setDown] = useState(false);
  useEffect(() => {
    let alive = true;
    const load = () =>
      api
        .health()
        .then((h) => {
          if (alive) {
            setHealth(h);
            setDown(false);
          }
        })
        .catch(() => alive && setDown(true));
    void load();
    const t = setInterval(load, 10000);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, []);
  return { health, down };
}

function HealthBadge({ state }: { state: { health: Health | null; down: boolean } }) {
  const { health, down } = state;
  if (down) return <span className="health bad">server unreachable</span>;
  if (!health) return null;
  return (
    <span className={`health ${health.claude_bin ? "good" : "warn"}`} title={health.claude_bin ?? "Claude Code binary not found"}>
      v{health.version}{health.commit ? ` (${health.commit})` : ""} · {health.claude_bin ? "claude ✓" : "claude not found"}
    </span>
  );
}

export function App() {
  return (
    <AuthProvider>
      <Shell />
    </AuthProvider>
  );
}

function Shell() {
  const { me, error } = useAuth();
  const route = useHashRoute();
  const [path, query = ""] = route.replace(/^#/, "").split("?");
  const params = new URLSearchParams(query);
  let page;
  const m = path.match(/^\/runs\/(.+)$/);
  const pm = path.match(/^\/projects\/([^/]+)$/);
  const am = path.match(/^\/projects\/([^/]+)\/agents\/([^/]+)$/);
  const pg = path.match(/^\/projects\/([^/]+)\/pages\/([^/]+)$/);
  const overseerHome = path === "" || path === "/" || path === "/overseer";
  const section = overseerHome
    ? "overseer"
    : path.startsWith("/runs")
      ? "runs"
      : path === "/users"
        ? "users"
        : path === "/knowledge"
          ? "knowledge"
          : "projects";
  if (me === null) {
    page = error ? (
      <div className="page">
        <div className="callout error">Can't reach the Forge server: {error}</div>
      </div>
    ) : (
      <div className="muted pad">Loading…</div>
    );
  } else if (me.auth_enabled && !me.authenticated) page = <Login />;
  else if (path === "/users") page = <Users />;
  else if (knowledgeRoute(path)) page = <KnowledgePage key={path} projectId={knowledgeRoute(path)!.projectId} />;
  else if (path === "/runs/new") page = <NewRun initialPipeline={params.get("pipeline")} projectId={params.get("project")} />;
  else if (m) {
    const runId = decodeURIComponent(m[1]);
    page = <RunView key={runId} runId={runId} initialFocus={params.get("focus")} initialExec={params.get("exec")} />;
  }
  else if (pg) page = <PageView key={pg[1] + pg[2]} projectId={decodeURIComponent(pg[1])} pageId={decodeURIComponent(pg[2])} />;
  else if (path === "/runs") page = <RunsList />;
  else if (am) page = <AgentView key={am[1] + am[2]} projectId={decodeURIComponent(am[1])} name={decodeURIComponent(am[2])} focusInstance={params.get("instance")} />;
  else if (overseerHome) page = <OverseerPage />;
  else page = <ProjectsPage projectId={pm ? decodeURIComponent(pm[1]) : null} focusPages={params.get("section") === "pages"} />;

  useVisualViewportVar();
  const healthState = useHealth();
  return (
    <div className="app">
      <header className="topbar">
        <a className="brand" onClick={() => navigate("#/")}>
          <Icon name="logo" size={24} /> <span className="brand-long">Claude </span>Forge
        </a>
        {me && (!me.auth_enabled || me.authenticated) && (
          <nav className="topnav">
            <a className={`topnav-item ${section === "overseer" ? "active" : ""}`} href="#/overseer">
              <Icon name="overseer" size={16} /> Overseer
            </a>
            <a className={`topnav-item ${section === "projects" ? "active" : ""}`} href="#/projects">
              Projects
            </a>
            <a className={`topnav-item ${section === "runs" ? "active" : ""}`} href="#/runs">
              <Icon name="runs" size={16} /> Runs
            </a>
            <a className={`topnav-item ${section === "knowledge" ? "active" : ""}`} href="#/knowledge">
              <Icon name="knowledge" size={16} /> Knowledge
            </a>
          </nav>
        )}
        {MOCK && <span className="mock-badge">mock data</span>}
        <div className="spacer" />
        {me && (!me.auth_enabled || me.authenticated) && <ActivityIndicator />}
        <HealthBadge state={healthState} />
        <UserMenu extra={<HealthBadge state={healthState} />} />
      </header>
      <main className="main">{page}</main>
    </div>
  );
}
