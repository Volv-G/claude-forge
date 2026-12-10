import { Icon } from "./components/Icon";
import { PageView } from "./components/PageView";
import { useEffect, useState } from "react";
import { api, MOCK } from "./api/client";
import type { Health } from "./api/types";
import { RunsList } from "./pages/RunsList";
import { NewRun } from "./pages/NewRun";
import { PipelinePage } from "./pages/PipelinePage";
import { RunView } from "./pages/RunView";
import { Login } from "./pages/Login";
import { Users } from "./pages/Users";
import { GrantsPage } from "./pages/GrantsPage";
import { GrantsIndicator } from "./components/grants/GrantsIndicator";
import { GrantPairConfirm } from "./components/grants/GrantPairConfirm";
import { useGrants } from "./state/grants";
import { ProjectsPage } from "./pages/ProjectsPage";
import { OverseerPage } from "./pages/OverseerPage";
import { BacklogView } from "./pages/BacklogView";
import { ImprovementsPage } from "./pages/ImprovementsPage";
import { KnowledgePage } from "./pages/KnowledgePage";
import { LibraryPage } from "./pages/LibraryPage";
import { AgentView } from "./components/AgentView";
import { ActivityIndicator } from "./components/ActivityIndicator";
import { ActiveProjectsBadge } from "./components/ActiveProjectsBadge";
import { useActivity } from "./state/activity";
import { activityProjects, countActiveProjects } from "./util/activity";
import { UserMenu } from "./components/UserMenu";
import { UsageHoldBanner } from "./components/UsageHoldBanner";
import { useUsageHold } from "./state/usageHold";
import { AuthProvider, useAuth } from "./state/auth";
import { navigate, useHashRoute } from "./util/nav";
import { parseRoute } from "./util/routes";
import { ToastHost } from "./components/ui/ToastHost";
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

/** Active projects on the "Projects" nav item, from the shared activity snapshot (the same poll as the activity dot). */
function ProjectsNavBadge() {
  return <ActiveProjectsBadge count={countActiveProjects(activityProjects(useActivity()))} />;
}

export function App() {
  return (
    <AuthProvider>
      <Shell />
    </AuthProvider>
  );
}

function Shell() {
  const { me, error, can } = useAuth();
  const { route, path, section } = parseRoute(useHashRoute());
  let page;
  if (me === null) {
    page = error ? (
      <div className="page">
        <div className="callout error">Can't reach the Forge server: {error}</div>
      </div>
    ) : (
      <div className="muted pad">Loading…</div>
    );
  } else if (me.auth_enabled && !me.authenticated) page = <Login />;
  else {
    switch (route.kind) {
      case "users":
        page = <Users />;
        break;
      case "grants":
        page = <GrantsPage key={path} initialTab={route.audit ? "audit" : "grants"} />;
        break;
      case "grantsPair":
        page = <GrantPairConfirm key={path} code={route.code} secret={route.secret} />;
        break;
      case "knowledge":
        page = <KnowledgePage key={path} projectId={route.projectId} initialNote={route.note} />;
        break;
      case "improvements":
        page = <ImprovementsPage key={path} projectId={route.projectId} reportId={route.report} />;
        break;
      case "backlog":
        page = <BacklogView key={path} projectId={route.projectId} id={route.backlog} />;
        break;
      case "newRun":
        page = <NewRun initialPipeline={route.pipeline} projectId={route.projectId} />;
        break;
      case "run":
        page = <RunView key={route.runId} runId={route.runId} initialFocus={route.focus} initialExec={route.exec} initialMsg={route.msg} initialReview={route.review} />;
        break;
      case "page":
        page = <PageView key={path} projectId={route.projectId} pageId={route.pageId} />;
        break;
      case "pipeline":
        page = <PipelinePage key={path} projectId={route.projectId} name={route.name} via={route.via} />;
        break;
      case "runs":
        page = <RunsList />;
        break;
      case "library":
        page = <LibraryPage key={path + (route.projectId ?? "")} projectId={route.projectId} initialName={route.name} />;
        break;
      case "agent":
        page = <AgentView key={path} projectId={route.projectId} name={route.name} focusPlace={route.place} />;
        break;
      case "overseer":
        page = <OverseerPage msg={route.msg} />;
        break;
      case "projects":
        page = <ProjectsPage projectId={route.projectId} focusPages={route.focusPages || route.focusPins} msg={route.msg} />;
        break;
    }
  }

  useVisualViewportVar();
  const healthState = useHealth();
  const signedIn = !!me && (!me.auth_enabled || me.authenticated);
  const usage = useUsageHold(signedIn);
  const grants = useGrants(signedIn && can("operator"));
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
              <ProjectsNavBadge />
            </a>
            <a className={`topnav-item ${section === "runs" ? "active" : ""}`} href="#/runs">
              <Icon name="runs" size={16} /> Runs
            </a>
            <a className={`topnav-item ${section === "knowledge" ? "active" : ""}`} href="#/knowledge">
              <Icon name="knowledge" size={16} /> Knowledge
            </a>
            <a className={`topnav-item ${section === "library" ? "active" : ""}`} href="#/library">
              <Icon name="pipelines" size={16} /> Library
            </a>
          </nav>
        )}
        {MOCK && <span className="mock-badge">mock data</span>}
        <div className="spacer" />
        {me && (!me.auth_enabled || me.authenticated) && <GrantsIndicator grants={grants.data?.grants} />}
        {me && (!me.auth_enabled || me.authenticated) && <ActivityIndicator />}
        <HealthBadge state={healthState} />
        <UserMenu extra={<HealthBadge state={healthState} />} onUsageChanged={usage.reload} />
      </header>
      {signedIn && <UsageHoldBanner view={usage.view} reload={usage.reload} />}
      <main className="main">{page}</main>
      <ToastHost />
    </div>
  );
}
