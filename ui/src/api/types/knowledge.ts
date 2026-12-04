export type KnowledgeScope = "project" | "global";
export type KnowledgeStatusName = "active" | "pending_approval" | "rejected" | "archived" | "superseded";

export interface KnowledgeAuthor {
  kind: string;
  name: string;
  worker?: string;
  worktree?: string;
}

export interface KnowledgeSource {
  run_id?: string;
  exec_id?: string;
  project?: string;
}

export interface KnowledgeRefs {
  files: string[];
  commit?: string;
}

/** A note in a list or a search result (the body is only in [KnowledgeNote]). */
export interface KnowledgeHit {
  id: string;
  scope: KnowledgeScope;
  title: string;
  /** Matches of a full-text hit are wrapped in the brackets U+27E6 and U+27E7. */
  snippet: string;
  score: number;
  cosine?: number;
  bm25?: number;
  tags: string[];
  author: KnowledgeAuthor;
  source: KnowledgeSource;
  refs: KnowledgeRefs;
  status: KnowledgeStatusName;
  created_at: string;
  updated_at: string;
  age_days: number;
  recall_count: number;
  /** Feedback of agents (rate_note). */
  used: number;
  irrelevant: number;
  wrong: number;
  stale?: boolean;
}

export interface KnowledgeNote {
  id: string;
  scope: KnowledgeScope;
  title: string;
  body: string;
  tags: string[];
  author: KnowledgeAuthor;
  source: KnowledgeSource;
  refs: KnowledgeRefs;
  status: KnowledgeStatusName;
  created_at: string;
  updated_at: string;
  recall_count: number;
  last_recalled_at?: string;
  used: number;
  irrelevant: number;
  wrong: number;
  last_used_at?: string;
  meta: { approval?: { project: string; question: string }; reject_reason?: string; promoted_from?: string; merged_from?: string[]; archive_reason?: string };
  supersedes?: string;
  superseded_by?: string;
  stale?: boolean;
  age_days: number;
  history?: { id: string; status: KnowledgeStatusName; title: string; updated_at: string }[];
}

export interface KnowledgeCounts {
  active: number;
  pending_approval: number;
  rejected: number;
  archived: number;
  superseded: number;
  vectors: number;
  missing_vectors: number;
  db_bytes: number;
}

export interface KnowledgeStatus {
  model: { state: "not_started" | "downloading" | "ready" | "unavailable"; name?: string; dim?: number; error?: string; search: string };
  global: KnowledgeCounts | null;
  projects: { project: string; counts: KnowledgeCounts }[];
}
