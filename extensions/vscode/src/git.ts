// Branch, commit, dirty state and remote from VS Code's built-in git extension (API version 1).
// Without it (disabled, not a repository) every field is simply missing.

import * as vscode from "vscode";

interface Change {
  uri: vscode.Uri;
}
interface RepositoryState {
  HEAD?: { name?: string; commit?: string };
  remotes: { name: string; fetchUrl?: string; pushUrl?: string }[];
  workingTreeChanges: Change[];
  indexChanges: Change[];
  onDidChange: vscode.Event<void>;
}
interface Repository {
  rootUri: vscode.Uri;
  state: RepositoryState;
}
interface GitApi {
  repositories: Repository[];
  getRepository(uri: vscode.Uri): Repository | null;
  onDidOpenRepository: vscode.Event<Repository>;
}

export interface GitInfo {
  branch?: string;
  commit?: string;
  remote?: string;
  dirty?: boolean;
}

let api: GitApi | null | undefined;

async function gitApi(): Promise<GitApi | null> {
  if (api !== undefined) return api;
  try {
    const ext = vscode.extensions.getExtension<{ getAPI(v: 1): GitApi }>("vscode.git");
    if (!ext) return (api = null);
    const exports = ext.isActive ? ext.exports : await ext.activate();
    api = exports.getAPI(1);
  } catch {
    api = null;
  }
  return api;
}

function sameFile(a: vscode.Uri, b: vscode.Uri): boolean {
  return a.toString() === b.toString() || (a.scheme === b.scheme && a.fsPath.toLowerCase() === b.fsPath.toLowerCase());
}

/** What git knows about `uri` (a file or folder); `dirty` is about that file. */
export async function gitInfo(uri: vscode.Uri): Promise<GitInfo> {
  const g = await gitApi();
  const repo = g?.getRepository(uri);
  if (!repo) return {};
  const s = repo.state;
  const origin = s.remotes.find((r) => r.name === "origin") ?? s.remotes[0];
  const dirty = [...s.workingTreeChanges, ...s.indexChanges].some((c) => sameFile(c.uri, uri));
  return { branch: s.HEAD?.name, commit: s.HEAD?.commit, remote: origin?.fetchUrl ?? origin?.pushUrl, dirty };
}

/** Calls `onBranch` when the checked-out branch of any repository changes (or one opens). */
export async function watchBranches(onBranch: () => void): Promise<vscode.Disposable> {
  const g = await gitApi();
  if (!g) return new vscode.Disposable(() => {});
  const subs: vscode.Disposable[] = [];
  const heads = new Map<Repository, string | undefined>();
  const watch = (repo: Repository) => {
    heads.set(repo, repo.state.HEAD?.name);
    subs.push(
      repo.state.onDidChange(() => {
        const head = repo.state.HEAD?.name;
        if (heads.get(repo) !== head) {
          heads.set(repo, head);
          onBranch();
        }
      }),
    );
  };
  g.repositories.forEach(watch);
  subs.push(
    g.onDidOpenRepository((r) => {
      watch(r);
      onBranch();
    }),
  );
  return vscode.Disposable.from(...subs);
}
