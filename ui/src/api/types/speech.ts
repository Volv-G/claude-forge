// Local speech-to-text (docs/design/page-speech-local.md, docs/speech.md).

/** Why the local engine can't be used: the first thing wrong with its setup. */
export type SpeechProblem = "disabled" | "no_binary" | "binary_fails" | "no_model" | "bad_model";

export interface SpeechModelStatus {
  name: string;
  size: number;
  installed: boolean;
  verified: boolean;
  recommended: boolean;
  english_only: boolean;
}

export interface SpeechDownload {
  name: string;
  bytes: number;
  total: number;
  /** Set after a failed download, until the next one starts. */
  error?: string;
}

/** `GET /api/speech` (`local`). No paths. */
export interface LocalSpeechStatus {
  enabled: boolean;
  ready: boolean;
  problem?: SpeechProblem;
  model: string;
  models: SpeechModelStatus[];
  download?: SpeechDownload;
  limits: { max_bytes: number; max_ms: number; per_minute: number };
}

export interface SpeechStatus {
  local: LocalSpeechStatus;
}

/** `GET /api/speech/settings` (admin). */
export interface SpeechSettings {
  enabled: boolean;
  binary: string | null;
  model: string;
  threads: number;
  gpu: boolean;
  /** The program Forge would run. */
  binary_resolved: string | null;
  /** The first thing wrong with the setup, ignoring `enabled`. */
  setup_problem: SpeechProblem | null;
  max_threads: number;
}

export type SpeechSettingsPatch = Partial<Pick<SpeechSettings, "enabled" | "binary" | "model" | "threads" | "gpu">>;

export interface Transcript {
  text: string;
  duration_ms: number;
  model: string;
}
