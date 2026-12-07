// The pipeline library: scopes, shared versions, project copies (docs/design/pipeline-library.md).
import type { Diagnostic, InputSpec } from "./runs";

export type LibraryScope = "project" | "shared" | "library" | "builtin";
export type LibraryKind = "pipeline" | "component";
export type SharedOwner = { project: string } | "forge";

/** How a project copy compares to the built-in of the same name. */
export type BuiltinComparison =
  | { status: "same" }
  | { status: "defaults_only"; inputs: string[]; hint?: string }
  | { status: "modified" };

/** One entry of `GET /api/library`. */
export interface LibraryEntry {
  name: string;
  description?: string;
  file: string;
  inputs: InputSpec[];
  diagnostics: Diagnostic[];
  problems: string[];
  scope: LibraryScope;
  kind: LibraryKind;
  /** `project/x`, `shared/x@3`, `library/x`, `builtin/x`. */
  canonical: string;
  version?: number;
  latest?: number;
  pinned?: number;
  owner?: SharedOwner;
  /** A plain reference to the name resolves to this entry. */
  effective: boolean;
  shadowed_by?: LibraryScope;
  compared_to_builtin?: BuiltinComparison;
}

export interface SharedVersionInfo {
  version: number;
  published_at: string;
  published_by: { kind: string; name: string; project?: string };
  notes: string;
  sha256: string;
}

/** `GET /api/library/shared/{name}`. */
export interface SharedMeta {
  name: string;
  kind: LibraryKind;
  owner: SharedOwner;
  latest?: number;
  last_version: number;
  versions: SharedVersionInfo[];
  pinned_by: { project: string; version: number }[];
}

/** The result of a publish. */
export interface Published {
  name: string;
  canonical: string;
  version: number;
  unchanged: boolean;
  warnings: Diagnostic[];
  owner: SharedOwner;
}

/** The project setting `toolchain` (docs/design/pipeline-library.md section 3). */
export interface ToolchainSettings {
  /** Per key: absent = auto-detect, "" = none. */
  commands?: Partial<Record<ToolchainKey, string>>;
  env?: Record<string, string>;
  test_wrapper?: string;
}

export type ToolchainKey = "build" | "test" | "test_full" | "lint" | "format" | "typecheck";

export interface EffectiveCommand {
  key: ToolchainKey;
  command: string | null;
  source: "setting" | "detected" | "none";
  wrapped: boolean;
}

/** `GET /api/projects/{id}/toolchain` (for the main workspace). */
export interface ToolchainInfo {
  settings: ToolchainSettings;
  detected: { ecosystem: string | null; commands: Partial<Record<ToolchainKey, string>> };
  effective: { commands: EffectiveCommand[]; ecosystem: string | null; env: [string, string][] };
}
