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

/** A personal API token as listed (never the token itself). */
export interface ApiTokenInfo {
  id: string;
  name: string;
  /** The first 12 characters of the token, to recognise it. */
  prefix: string;
  created_at: string;
  expires_at: string | null;
  last_used_at: string | null;
}

/** `POST /api/auth/tokens`: the full token, returned only once. */
export interface CreatedApiToken {
  token: string;
  info: ApiTokenInfo;
}

/** `GET /api/vscode`: the VS Code extension this Forge ships (`url` is relative to the UI's base). */
export interface VscodeExtensionInfo {
  available: boolean;
  version: string;
  file_name: string;
  url: string;
  size: number | null;
}
