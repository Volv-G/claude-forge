// Branch, commit, dirty state and remote from VS Code's built-in git extension (API version 1).
// Without it (disabled, not a repository) every field is simply missing. Also the probe of a
// review's checkout (plain git and fs, below).

import { execFile } from "node:child_process";
import * as fs from "node:fs";
import * as vscode from "vscode";
import { checkoutOf, readMarker, type MarkerFs, type Probe, type Read } from "./review";
import type { ReviewDetail } from "./types";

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

// ---- the review probe (design: human review, 9.5) ----------------------------------------------
// Is a review's checkout this very checkout? Read its marker straight from the file system and
// ask git with `-c safe.directory=<path>`, so a checkout that belongs to another account (Forge
// running as a service user) is still readable. `placement` in review.ts decides.

const markerFs: MarkerFs = {
  kind(path) {
    const s = fs.statSync(path);
    return s.isDirectory() ? "dir" : s.isFile() ? "file" : "other";
  },
  readText(path) {
    return fs.readFileSync(path, "utf8");
  },
};

/** Run git in `dir`, trusting that one directory for this call only. */
function runGit(dir: string, args: string[]): Promise<Read> {
  const safe = [...new Set([dir, dir.replace(/\\/g, "/")])].flatMap((d) => ["-c", `safe.directory=${d}`]);
  return new Promise((resolve) => {
    execFile("git", [...safe, "-C", dir, ...args], { timeout: 15_000, windowsHide: true }, (err, stdout, stderr) => {
      if (err) {
        const code = (err as NodeJS.ErrnoException).code;
        resolve({ ok: false, error: (String(stderr).trim() || err.message).trim(), code: code === undefined ? undefined : String(code) });
      } else {
        resolve({ ok: true, value: String(stdout).trim() });
      }
    });
  });
}

/** The path exists (or exists but this account may not look at it: the marker read then says why). */
function present(path: string): boolean {
  try {
    fs.statSync(path);
    return true;
  } catch (e) {
    const code = (e as NodeJS.ErrnoException).code;
    return code === "EACCES" || code === "EPERM";
  }
}

/** Gather what `placement` needs about a review's checkout (`local_path` for a document's file). */
export async function probeReview(r: ReviewDetail): Promise<Probe> {
  const checkout = checkoutOf(r);
  const exists = present(checkout) && (r.subject.kind !== "document" || present(r.local_path));
  if (!exists) return { exists, marker: { ok: false, error: "missing", code: "ENOENT" } };
  const marker = readMarker(checkout, markerFs);
  if (!marker.ok || marker.value !== r.forge_instance || r.subject.kind !== "change") return { exists, marker };
  const branch = await runGit(checkout, ["rev-parse", "--abbrev-ref", "HEAD"]);
  const mergeBase = branch.ok ? await runGit(checkout, ["merge-base", "HEAD", r.subject.base_commit]) : undefined;
  return { exists, marker, branch, mergeBase };
}
