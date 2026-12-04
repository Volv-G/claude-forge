export interface Health {
  ok: boolean;
  version: string;
  claude_bin: string | null;
  auth_enabled?: boolean;
  commit?: string;
  self_deploy?: boolean;
}

/** Ordered: viewer < operator < admin. */
export type Role = "viewer" | "operator" | "admin";

export interface Policy {
  inline_pipelines_role: Role;
  /** Minimum role to create projects and chat with Prime. */
  prime_role?: Role;
  workspace_roots: string[];
  default_workspace: string;
  /** Extra folders (--sessions-dir) the server can read Claude Code sessions from. */
  session_dirs?: string[];
}

export interface Me {
  authenticated: boolean;
  auth_enabled: boolean;
  user?: { username: string; role: Role };
  policy?: Policy;
}

export interface UserInfo {
  username: string;
  role: Role;
  disabled: boolean;
  created_at: string;
  last_login?: string;
}
