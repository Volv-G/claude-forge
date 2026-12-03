import { Icon } from "./Icon";
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { OVERSEER_ID, api, chatImagePath } from "../api/client";
import { TurnChip } from "./TurnChip";
import type { ChatImage, ChatStatus, ExecStatus, JsonValue, LogEntry, NoticeLevel, Project, RunSummary } from "../api/types";
import { hasRole } from "../api/types";
import type { ChatState } from "../state/chatState";
import { useAuth } from "../state/auth";
import { elapsed, fmtCost, fmtShortTime, fmtTime, navigate, useNow } from "../util/format";
import { useIsMobile } from "../util/mobile";
import { contextLabel } from "../util/context";
import { groupNotices, worstLevel } from "../util/notices";
import type { ChatItem, NoticeEntry } from "../util/notices";
import { StatusPill } from "./common";
import { Markdown } from "./Markdown";
import { projectCost, projectCostTitle } from "../util/projectCost";
import { QuestionDialog } from "./QuestionDialog";
import { QuestionEntry } from "./QuestionEntry";
import { imageType, isAcceptedImage, nextImageLabel, prepareImage } from "../util/images";
import { insertQuote, removeImageMarker } from "../util/selection";
import { SelectionMenu } from "./SelectionMenu";
import { distanceFromBottom, isStuck, showJumpButton, unseenCount } from "../util/chatScroll";

type ToolUse = Extract<LogEntry, { kind: "tool_use" }>;
type ToolResult = Extract<LogEntry, { kind: "tool_result" }>;

/** Strip the MCP prefix: `mcp__forge__start_run` → `start_run`, `mcp__x__y` → `x.y`. */
function toolName(name: string): string {
  if (name.startsWith("mcp__forge__")) return name.slice("mcp__forge__".length);
  if (name.startsWith("mcp__overseer__")) return name.slice("mcp__overseer__".length);
  const m = name.match(/^mcp__([^_]+(?:_[^_]+)*)__(.+)$/);
  return m ? `${m[1]}.${m[2]}` : name;
}

/** The most telling input field of a tool call, for the collapsed row. */
function toolSummary(input: JsonValue): string {
  if (!input || typeof input !== "object" || Array.isArray(input)) return "";
  const o = input as Record<string, JsonValue>;
  for (const k of ["pipeline", "name", "run_id", "node_id", "worker", "file_path", "path", "pattern", "command", "query", "url", "text"]) {
    const v = o[k];
    if (typeof v === "string" && v.trim()) {
      const s = v.replace(/\s+/g, " ").trim();
      return s.length > 90 ? `${s.slice(0, 90)}…` : s;
    }
  }
  return "";
}

const NOTICE_ICON: Record<NoticeLevel, string> = { info: "ℹ", success: "✓", warning: "⚠", error: "✕" };
const COUNT_ORDER: ExecStatus[] = ["running", "succeeded", "failed", "pending", "skipped", "cancelled"];

function openRun(id: string) {
  navigate(`#/runs/${encodeURIComponent(id)}`);
}

const ToolRow = memo(function ToolRow({ use, result }: { use: ToolUse; result?: ToolResult }) {
  const [open, setOpen] = useState(false);
  const summary = toolSummary(use.input);
  const state = !result ? "pending" : result.is_error ? "error" : "ok";
  return (
    <div className={`chat-tool ${state}`}>
      <button className="chat-tool-head" onClick={() => setOpen(!open)}>
        <span className="caret">{open ? "▾" : "▸"}</span>
        <span className="chat-tool-icon">{state === "pending" ? "◐" : state === "error" ? "✕" : "✓"}</span>
        <span className="mono chat-tool-name">{toolName(use.name)}</span>
        {summary && <span className="chat-tool-sum muted">{summary}</span>}
      </button>
      {open && (
        <div className="chat-tool-body">
          <div className="muted tiny">input</div>
          <pre className="mono">{JSON.stringify(use.input, null, 2)}</pre>
          {result && (
            <>
              <div className="muted tiny">{result.is_error ? "error" : "result"}</div>
              <pre className="mono">{result.content || "(empty)"}</pre>
            </>
          )}
        </div>
      )}
    </div>
  );
});

function Thinking({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="chat-thinking">
      <button className="link small" onClick={() => setOpen(!open)}>
        {open ? "▾" : "▸"} thinking
      </button>
      {open && <div className="chat-thinking-body">{text}</div>}
    </div>
  );
}

function RunCard({ runId, pipeline, label, run }: { runId: string; pipeline: string; label?: string; run?: RunSummary }) {
  const now = useNow(run?.status === "running");
  return (
    <div className={`chat-run st-${run?.status ?? "pending"}`}>
      <div className="chat-run-top">
        <span className="chat-run-kind">▣ RUN</span>
        <span className="strong">{label || pipeline}</span>
        {label && <span className="muted small">{pipeline}</span>}
        <div className="spacer" />
        {run ? <StatusPill status={run.status} paused={run.paused} /> : <span className="muted small">starting…</span>}
      </div>
      <div className="chat-run-meta">
        {run && (
          <>
            <span className="counts">
              {COUNT_ORDER.filter((s) => run.counts[s]).map((s) => (
                <span key={s} className={`count st-${s}`} title={s}>
                  {run.counts[s]} {s}
                </span>
              ))}
            </span>
            <span className="muted small">⏱ {elapsed(run.created_at, run.ended_at, now)}</span>
            {run.cost_usd > 0 && <span className="muted small">{fmtCost(run.cost_usd)}</span>}
          </>
        )}
        <div className="spacer" />
        <span className="mono tiny muted">{runId}</span>
        <button className="btn small" onClick={() => openRun(runId)}>
          Open graph →
        </button>
      </div>
      {run?.error && <div className="err-line small" title={run.error}>{run.error}</div>}
    </div>
  );
}

/** The URL of a chat image (relative, so it works under any prefix like /forge/). */
export function chatImageUrl(projectId: string, file: string): string {
  return chatImagePath(projectId, file);
}

/**
 * A user message with its `[image-N]` markers replaced by the images inline.
 * Unknown markers stay as text; images the text doesn't mention follow it.
 */
function UserText({ text, images, projectId }: { text: string; images: ChatImage[]; projectId: string }) {
  const byLabel = new Map(images.map((i) => [i.label, i]));
  const used = new Set<string>();
  // Known markers become markdown images; unknown ones stay text.
  const md = text.replace(/\[(image-\d+)\]/g, (whole, label: string) => {
    const i = byLabel.get(label);
    if (!i) return whole;
    used.add(label);
    return `![${label}](${chatImageUrl(projectId, i.file)})`;
  });
  const rest = images.filter((i) => !used.has(i.label));
  const tail = rest.map((i) => `![${i.label}](${chatImageUrl(projectId, i.file)})`).join("\n\n");
  return <Markdown className="md-user" text={tail ? `${md}\n\n${tail}` : md} />;
}

/** Compact time on phones (full date in the tooltip), the full stamp on desktop. */
function Time({ ts, className }: { ts: string; className?: string }) {
  const mobile = useIsMobile();
  return (
    <span className={className} title={fmtTime(ts)}>
      {mobile ? fmtShortTime(ts) : fmtTime(ts)}
    </span>
  );
}

function Notice({ entry }: { entry: NoticeEntry }) {
  // One line on phones; tap the text for the rest (errors and warnings always show up to 3 lines).
  const [open, setOpen] = useState(false);
  return (
    <div className={`chat-notice lvl-${entry.level}${open ? " expanded" : ""}`}>
      <span className="chat-notice-icon">{NOTICE_ICON[entry.level] ?? "ℹ"}</span>
      <span className="chat-notice-text" onClick={() => setOpen((o) => !o)}>
        {entry.text}
      </span>
      {entry.steer && <span className="muted tiny" title="Delivered into the running turn">delivered mid-turn</span>}
      {entry.run_id && (
        <button className="link small chat-notice-open" onClick={() => openRun(entry.run_id!)}>
          open run
        </button>
      )}
      <Time ts={entry.ts} className="muted tiny chat-notice-time" />
    </div>
  );
}

/** Consecutive progress notices of one run as one expandable row: the latest status stays visible. */
function NoticeGroup({ runId, notices, runs }: { runId: string; notices: NoticeEntry[]; runs: Record<string, RunSummary> }) {
  const [open, setOpen] = useState(false);
  const latest = notices[notices.length - 1];
  const level = worstLevel(notices);
  const problems = notices.filter((n) => n.level === "error" || n.level === "warning").length;
  const run = runs[runId];
  const name = run?.label || run?.pipeline_name || runId;
  return (
    <div className={`chat-notice-group lvl-${level}`}>
      <div className={`chat-notice lvl-${level} group-head`}>
        <button className="chat-group-toggle" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
          <span className="chat-notice-icon">{NOTICE_ICON[level]}</span>
          <span className="chat-group-title">
            Run {name}: {notices.length} updates{problems > 0 ? ` · ${level === "error" ? "✕" : "⚠"}${problems}` : ""}
          </span>
          <span className="caret">{open ? "▾" : "▸"}</span>
        </button>
        <button className="link small chat-notice-open" onClick={() => openRun(runId)}>
          open run
        </button>
        <Time ts={latest.ts} className="muted tiny chat-notice-time" />
      </div>
      {!open && (
        <div className={`chat-group-latest lvl-${latest.level}`} title={latest.text}>
          {latest.text}
        </div>
      )}
      {open && (
        <div className="chat-group-body">
          {notices.map((n) => (
            <Notice key={n.seq} entry={n} />
          ))}
        </div>
      )}
    </div>
  );
}

function Entry({
  entry,
  results,
  runs,
  projectId,
}: {
  projectId: string;
  entry: LogEntry;
  results: Map<string, ToolResult>;
  runs: Record<string, RunSummary>;
}) {
  switch (entry.kind) {
    case "user_message":
      return (
        <div className="chat-user">
          <div className="chat-user-meta muted tiny">
            {entry.author ?? "you"} · <Time ts={entry.ts} />
            {entry.steer && (
              <span className="chat-steer-tag" title="Delivered into the turn that was already running"> · steered</span>
            )}
          </div>
          <div className="chat-bubble" data-msg={entry.seq}>
            <UserText text={entry.text} images={entry.images ?? []} projectId={projectId} />
          </div>
        </div>
      );
    case "agent_text":
      return (
        <div className="chat-prime" data-msg={entry.seq}>
          <Icon name={projectId === OVERSEER_ID ? "overseer" : "prime"} size={24} />
          <div className="chat-prime-body">
            <Markdown text={entry.text} />
          </div>
        </div>
      );
    case "agent_thinking":
      return <Thinking text={entry.text} />;
    case "tool_use":
      return <ToolRow use={entry} result={results.get(entry.id)} />;
    case "tool_result":
      // Shown with its tool_use; an orphan result (use not loaded) still renders.
      return null;
    case "notice":
      return <Notice entry={entry} />;
    case "question":
      return <QuestionEntry entry={entry} />;
    case "run_started":
      return <RunCard runId={entry.run_id} pipeline={entry.pipeline} label={entry.label} run={runs[entry.run_id]} />;
    case "agent_result":
      return (
        <div className={`chat-turn ${entry.is_error ? "error" : ""}`}>
          {entry.is_error ? `turn ended: ${entry.subtype}` : "turn"} · {entry.num_turns} steps · {fmtCost(entry.cost_usd)} <TurnChip turn={entry.turn} />
          {entry.is_error && entry.result && <div className="err-line">{entry.result}</div>}
        </div>
      );
    case "system":
    case "stderr":
    case "stdout":
      return <div className={`chat-sys mono ${entry.kind}`}>{entry.text}</div>;
    case "agent_init":
      return null;
  }
}

function hasOrphan(entry: LogEntry, uses: Set<string>): boolean {
  return entry.kind === "tool_result" && !uses.has(entry.tool_use_id);
}

/** An image attached to the draft: uploaded as soon as it is pasted or dropped. */
interface Attached {
  /** `image-1`, ...: the draft's text refers to it as `[image-1]`. */
  label: string;
  /** Local preview (object URL of what is being uploaded). */
  preview: string;
  state: "uploading" | "ready" | "error";
  /** Server file name once uploaded. */
  file?: string;
  error?: string;
}

function Composer({
  projectId,
  status,
  canChat,
  roleNeeded,
  archived,
  quoteRef,
}: {
  projectId: string;
  status: ChatStatus | null;
  canChat: boolean;
  roleNeeded: string;
  archived: boolean;
  /** Filled with a function that quotes markdown into the draft (null while the composer is unavailable). */
  quoteRef: React.RefObject<((md: string) => void) | null>;
}) {
  const who = projectId === OVERSEER_ID ? "the overseer" : "Prime";
  const [text, setText] = useState("");
  const [images, setImages] = useState<Attached[]>([]);
  const [sending, setSending] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const mobile = useIsMobile();
  const ref = useRef<HTMLTextAreaElement>(null);
  // Latest draft state for handlers that run several times before a re-render
  // (a paste with several images), and the caret to restore after an insert.
  const textRef = useRef("");
  const labelsRef = useRef<string[]>([]);
  const sel = useRef({ start: 0, end: 0 });
  const restoreCaret = useRef(false);
  const caretKnown = useRef(false);
  const projectRef = useRef(projectId);
  projectRef.current = projectId;

  const revoke = (list: Attached[]) => list.forEach((i) => URL.revokeObjectURL(i.preview));

  useEffect(() => {
    setText("");
    textRef.current = "";
    labelsRef.current = [];
    caretKnown.current = false;
    sel.current = { start: 0, end: 0 };
    setImages((old) => {
      revoke(old);
      return [];
    });
    setErr(null);
  }, [projectId]);

  // Put the caret after an inserted marker.
  useLayoutEffect(() => {
    if (restoreCaret.current && ref.current) {
      restoreCaret.current = false;
      ref.current.setSelectionRange(sel.current.start, sel.current.end);
    }
  }, [text]);

  const readSelection = () => {
    const ta = ref.current;
    if (ta && document.activeElement === ta) {
      sel.current = { start: ta.selectionStart, end: ta.selectionEnd };
      caretKnown.current = true;
    }
  };

  /** Insert `[image-N]` at the caret, replacing the selection, and put the caret after it. */
  const insertMarker = (label: string) => {
    const marker = `[${label}]`;
    const cur = textRef.current;
    const start = Math.min(sel.current.start, cur.length);
    const end = Math.min(Math.max(sel.current.end, start), cur.length);
    const next = cur.slice(0, start) + marker + cur.slice(end);
    textRef.current = next;
    sel.current = { start: start + marker.length, end: start + marker.length };
    restoreCaret.current = true;
    caretKnown.current = true;
    setText(next);
  };

  const patch = (label: string, p: Partial<Attached>) => setImages((old) => old.map((i) => (i.label === label ? { ...i, ...p } : i)));

  const addImage = (blob: Blob) => {
    if (!isAcceptedImage(blob as Blob & { name?: string })) {
      const t = imageType(blob as Blob & { name?: string });
      setErr(`Unsupported image type${t ? ` (${t})` : ""}: use PNG, JPEG, GIF or WebP.`);
      return;
    }
    setErr(null);
    const label = nextImageLabel(labelsRef.current);
    labelsRef.current = [...labelsRef.current, label];
    const preview = URL.createObjectURL(blob);
    setImages((old) => [...old, { label, preview, state: "uploading" }]);
    insertMarker(label);
    const forProject = projectId;
    void (async () => {
      try {
        const ready = await prepareImage(blob);
        const up = await api.uploadChatImage(forProject, ready);
        if (projectRef.current === forProject) patch(label, { state: "ready", file: up.file });
      } catch (e) {
        if (projectRef.current === forProject) patch(label, { state: "error", error: (e as Error).message });
      }
    })();
  };

  /** Insert a blockquote at the caret, put the caret after it and focus the composer. */
  const quote = (md: string) => {
    const ta = ref.current;
    if (!ta) return;
    const cur = textRef.current;
    // The caret last seen in the textarea (it keeps no reliable one once the user selected text elsewhere);
    // a draft the user never put the caret in: the quote goes at the start of an empty draft, else at the end (on a new line).
    const end = cur.trim() === "" ? 0 : cur.length;
    const at = caretKnown.current ? sel.current : { start: end, end: cur.trim() === "" ? cur.length : end };
    const r = insertQuote(cur, at.start, at.end, md);
    textRef.current = r.value;
    sel.current = { start: r.caret, end: r.caret };
    restoreCaret.current = true;
    caretKnown.current = true;
    setText(r.value);
    ta.focus();
  };
  quoteRef.current = canChat && !archived ? quote : null;
  useEffect(() => () => void (quoteRef.current = null), [quoteRef]);

  const removeImage = (label: string) => {
    setImages((old) => {
      const gone = old.find((i) => i.label === label);
      if (gone) URL.revokeObjectURL(gone.preview);
      return old.filter((i) => i.label !== label);
    });
    labelsRef.current = labelsRef.current.filter((l) => l !== label);
    // Its marker goes too (the text no longer refers to an image that is not sent).
    const cur = textRef.current;
    const next = removeImageMarker(cur, label);
    if (next !== cur) {
      textRef.current = next;
      sel.current = { start: Math.min(sel.current.start, next.length), end: Math.min(sel.current.end, next.length) };
      setText(next);
    }
  };

  const onPaste = (e: React.ClipboardEvent) => {
    const files = [...e.clipboardData.items].filter((i) => i.kind === "file" && i.type.startsWith("image/")).map((i) => i.getAsFile());
    const imgs = files.filter((f): f is File => !!f);
    // Text on the clipboard too (e.g. copied from a document): let it paste as text.
    if (imgs.length === 0 || e.clipboardData.getData("text/plain")) return;
    e.preventDefault();
    readSelection();
    imgs.forEach(addImage);
  };

  const fileInput = useRef<HTMLInputElement>(null);
  const onPick = (e: React.ChangeEvent<HTMLInputElement>) => {
    const files = [...(e.target.files ?? [])];
    e.target.value = ""; // allow picking the same photo again
    if (files.length === 0) return;
    // Keep the caret the textarea had (sel); a draft never focused gets the markers appended on a new line.
    if (!caretKnown.current) {
      const cur = textRef.current;
      if (cur && !cur.endsWith("\n")) {
        textRef.current = cur + "\n";
        setText(textRef.current);
      }
      sel.current = { start: textRef.current.length, end: textRef.current.length };
    }
    files.forEach(addImage);
  };

  const onDrop = (e: React.DragEvent) => {
    setDragging(false);
    const files = [...e.dataTransfer.files].filter((f) => f.type.startsWith("image/") || /\.(png|jpe?g|gif|webp)$/i.test(f.name));
    if (files.length === 0) return;
    e.preventDefault();
    readSelection();
    files.forEach(addImage);
  };

  const uploading = images.some((i) => i.state === "uploading");
  const hasError = images.some((i) => i.state === "error");
  const ready = images.filter((i) => i.state === "ready" && i.file);
  const canSend = (!!text.trim() || ready.length > 0) && !sending && !uploading && !hasError;

  const send = async () => {
    const t = text.trim();
    if (!canSend) return;
    setSending(true);
    setErr(null);
    try {
      await api.sendChat(projectId, t, ready.map((i) => ({ label: i.label, file: i.file! })));
      setText("");
      textRef.current = "";
      labelsRef.current = [];
      caretKnown.current = false;
      sel.current = { start: 0, end: 0 };
      setImages((old) => {
        revoke(old);
        return [];
      });
      ref.current?.focus();
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setSending(false);
    }
  };

  if (archived) {
    return (
      <div className="chat-composer disabled">
        <span className="muted small">This project is archived (read-only). Restore it in the project panel to chat with Prime.</span>
      </div>
    );
  }
  if (!canChat) {
    return (
      <div className="chat-composer disabled">
        <span className="muted small">Read-only: chatting with Prime requires the {roleNeeded} role (Prime can run arbitrary pipelines).</span>
      </div>
    );
  }
  return (
    <div
      className={`chat-composer ${dragging ? "dragging" : ""}`}
      onDragOver={(e) => {
        if ([...e.dataTransfer.types].includes("Files")) {
          e.preventDefault();
          setDragging(true);
        }
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={onDrop}
    >
      {err && <div className="callout error">{err}</div>}
      {images.length > 0 && (
        <div className="chat-thumbs">
          {images.map((i) => (
            <div key={i.label} className={`chat-thumb ${i.state}`} title={i.error ?? i.label}>
              <img src={i.preview} alt={i.label} />
              <span className="chat-thumb-label">{i.label}</span>
              {i.state === "uploading" && <span className="chat-thumb-state">uploading…</span>}
              {i.state === "error" && <span className="chat-thumb-state err">{i.error ?? "failed"}</span>}
              <button className="chat-thumb-x" aria-label={`Remove ${i.label}`} onClick={() => removeImage(i.label)}>
                ✕
              </button>
            </div>
          ))}
        </div>
      )}
      <div className="chat-composer-row">
        <textarea
          ref={ref}
          rows={Math.min(8, Math.max(mobile ? 1 : 2, text.split("\n").length))}
          value={text}
          placeholder={
            mobile
              ? status?.busy
                ? `Steer ${who}…`
                : `Message ${who}…`
              : status?.busy
                ? `${who} is working — your message will be delivered into the current turn…`
                : `Message ${who}…  (Enter to send, Shift+Enter for a new line; paste or drop images)`
          }
          onChange={(e) => {
            textRef.current = e.target.value;
            sel.current = { start: e.target.selectionStart, end: e.target.selectionEnd };
            caretKnown.current = true;
            setText(e.target.value);
          }}
          onSelect={readSelection}
          onPaste={onPaste}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              void send();
            }
          }}
        />
        <input ref={fileInput} type="file" accept="image/*" multiple hidden onChange={onPick} />
        <button type="button" className="btn attach-btn" aria-label="Attach images" title="Attach images" onClick={() => fileInput.current?.click()}>
          <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48" />
          </svg>
        </button>
        <button className="btn primary" disabled={!canSend} title={uploading ? "Waiting for the images to upload" : hasError ? "Remove the failed image first" : undefined} onClick={() => void send()}>
          {sending ? "…" : status?.busy ? "Steer" : "Send"}
        </button>
      </div>
    </div>
  );
}

export function ChatPanel({ project, chat, switcher }: { project: Project; chat: ChatState; switcher?: React.ReactNode }) {
  const { me } = useAuth();
  const mobile = useIsMobile();
  const [menuOpen, setMenuOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!menuOpen) return;
    const close = (e: Event) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) setMenuOpen(false);
    };
    document.addEventListener("mousedown", close);
    return () => document.removeEventListener("mousedown", close);
  }, [menuOpen]);
  const roleNeeded = me?.policy?.prime_role ?? "admin";
  const canChat = !me?.auth_enabled || hasRole(me?.user?.role, roleNeeded);
  const status = chat.status;
  const archived = !!project.archived_at;
  const isOverseer = project.id === OVERSEER_ID;
  const who = isOverseer ? "the overseer" : "Prime";
  const scroller = useRef<HTMLDivElement>(null);
  const atBottom = useRef(true);
  const [showJump, setShowJump] = useState(false);
  // Entry count when the user was last at the bottom; the difference is the unseen badge.
  const [seenCount, setSeenCount] = useState(chat.entries.length);
  const [actionErr, setActionErr] = useState<string | null>(null);
  const quoteRef = useRef<((md: string) => void) | null>(null);
  const entriesRef = useRef(chat.entries);
  entriesRef.current = chat.entries;
  /** The markdown source of the message with this seq (user and Prime messages). */
  const sourceOf = (seq: number) => {
    const e = entriesRef.current.find((x) => x.seq === seq);
    return e && (e.kind === "user_message" || e.kind === "agent_text") ? e.text : undefined;
  };

  const { results, uses } = useMemo(() => {
    const results = new Map<string, ToolResult>();
    const uses = new Set<string>();
    for (const e of chat.entries) {
      if (e.kind === "tool_result") results.set(e.tool_use_id, e);
      else if (e.kind === "tool_use") uses.add(e.id);
    }
    return { results, uses };
  }, [chat.entries]);

  // Stick to the bottom while the user hasn't scrolled up.
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && atBottom.current) {
      el.scrollTop = el.scrollHeight;
      setSeenCount(chat.entries.length);
    }
  }, [chat.entries, status?.busy]);
  useEffect(() => {
    atBottom.current = true;
    setShowJump(false);
  }, [project.id]);

  const act = async (fn: () => Promise<unknown>, confirmText?: string) => {
    if (confirmText && !confirm(confirmText)) return;
    setActionErr(null);
    try {
      await fn();
    } catch (e) {
      setActionErr((e as Error).message);
    }
  };

  const resetChat = () =>
    act(
      () => api.resetChat(project.id),
      isOverseer ? "Start a new conversation with the overseer? It will forget this conversation (the projects are unaffected)." : "Start a new conversation with Prime? It will forget this conversation (workers keep their memory).",
    );
  // Compacting is its own turn: offered only while idle, with an optional one-line focus.
  const compactChat = () => {
    const focus = window.prompt(
      `Compact ${who}'s context: it summarizes the conversation and continues with a shorter context (the transcript here stays).\n\nOptional focus, e.g. "keep the open run ids and decisions" (leave empty for a plain compact):`,
      "",
    );
    if (focus === null) return;
    void act(() => api.compactChat(project.id, focus.trim().replace(/\s+/g, " ")));
  };
  const compactTitle = status?.busy ? `${status.compacting ? "Compacting…" : `Compact when ${who} is idle`}` : "Compact the context (the conversation continues, shorter)";
  const ctx = contextLabel(status?.context_tokens);
  // The overseer shows its own cost; a project's chat shows the project total (Prime + all runs).
  const pc = projectCost(status, chat.runs);
  const cost = isOverseer ? (status && status.total_cost_usd > 0 ? fmtCost(status.total_cost_usd) : null) : pc.total > 0 ? fmtCost(pc.total) : null;
  const costTitle = isOverseer ? `Cost of ${who} (all turns)` : projectCostTitle(pc, fmtCost);
  const items = mobile ? groupNotices(chat.entries) : chat.entries.map((entry): ChatItem => ({ type: "entry", entry }));

  const renderEntry = (e: LogEntry) =>
    hasOrphan(e, uses) && e.kind === "tool_result" ? (
      <div key={e.seq} className={`chat-sys mono ${e.is_error ? "stderr" : ""}`}>
        {e.content}
      </div>
    ) : (
      <Entry key={e.seq} entry={e} results={results} runs={chat.runs} projectId={project.id} />
    );

  return (
    <div className="chat">
      <div className="chat-head">
        <span className="chat-title">
          {isOverseer ? (
            <>
              <Icon name="overseer" size={24} /> <span className="chat-title-name">Overseer</span>
            </>
          ) : (
            <span className={`chat-status ${project.status ? "" : "muted"}`} title={project.status || "No status set yet (Prime sets it with set_status)"}>
              {project.status || "No status"}
            </span>
          )}
        </span>
        {archived && <span className="tag">archived</span>}
        {!status?.busy && <TurnChip turn={status?.last_turn} projectId={isOverseer ? undefined : project.id} />}
        {project.paused_at && <span className="tag st-paused" title="Paused: no new Prime turns or runs; messages queue">paused</span>}
        <span className={`conn ${chat.connected ? "on" : "off"}`} title={chat.connected ? "Live" : "Disconnected — retrying"}>
          ●
        </span>
        {cost && (
          <span className="muted small desk-only" title={costTitle}>
            {cost}
          </span>
        )}
        {ctx && (
          <span className={`muted small desk-only ${ctx.hint ? "ctx-hint" : ""}`} title={`Approximate size of ${who}'s context (input of its last model call)${ctx.hint ? ": large, consider compacting" : ""}`}>
            {ctx.text}
          </span>
        )}
        <div className="spacer" />
        {canChat && status?.busy && (
          <button className="btn danger small chat-stop" aria-label="Stop" onClick={() => act(() => api.stopChat(project.id))}>
            ■<span className="desk-only"> Stop</span>
          </button>
        )}
        {canChat && !archived && (
          <button className="btn ghost small desk-only" disabled={!!status?.busy || !status?.session_id} title={compactTitle} onClick={compactChat}>
            Compact
          </button>
        )}
        {canChat && !archived && (
          <button
            className="btn ghost small desk-only"
            disabled={!!status?.busy}
            title={status?.busy ? `Stop ${who} first` : "Start a new conversation (history stays visible)"}
            onClick={() => void resetChat()}
          >
            New conversation
          </button>
        )}
        {switcher}
        <div className="head-menu mob-only" ref={menuRef}>
          <button className="head-menu-btn" aria-label="More" aria-expanded={menuOpen} onClick={() => setMenuOpen((o) => !o)}>
            ⋯
          </button>
          {menuOpen && (
            <div className="menu">
              <div className="menu-info">Cost: {cost ?? "$0.00"}</div>
              {ctx && <div className="menu-info">Context: {ctx.text}</div>}
              {canChat && !archived && (
                <button
                  className="menu-item"
                  disabled={!!status?.busy || !status?.session_id}
                  title={compactTitle}
                  onClick={() => {
                    setMenuOpen(false);
                    compactChat();
                  }}
                >
                  Compact context
                </button>
              )}
              {canChat && !archived && (
                <button
                  className="menu-item"
                  disabled={!!status?.busy}
                  title={status?.busy ? `Stop ${who} first` : undefined}
                  onClick={() => {
                    setMenuOpen(false);
                    void resetChat();
                  }}
                >
                  New conversation
                </button>
              )}
            </div>
          )}
        </div>
      </div>
      {actionErr && <div className="callout error chat-callout">{actionErr}</div>}
      {status?.last_error && !status.busy && <div className="callout error chat-callout">{status.last_error}</div>}

      <div className="chat-scroll-wrap">
      <div
        className="chat-scroll"
        ref={scroller}
        onScroll={(e) => {
          const d = distanceFromBottom(e.currentTarget);
          atBottom.current = isStuck(d);
          setShowJump(showJumpButton(d));
          if (atBottom.current) setSeenCount(entriesRef.current.length);
        }}
      >
        <div className="chat-log">
          {!chat.loaded && <div className="muted pad">Connecting…</div>}
          {chat.loaded && chat.entries.length === 0 && (
            <div className="chat-empty">
              <div className="chat-empty-title">{isOverseer ? "Talk to the overseer" : "Talk to Prime"}</div>
              {isOverseer ? (
                <>
                  <p className="muted">
                    The overseer watches all your projects and dispatches work to their Primes. It answers the questions projects ask when
                    it can, and passes the rest on to you.
                  </p>
                  <ul className="muted small">
                    <li>“What is going on in all my projects?”</li>
                    <li>“Tell webshop to fix the failing checkout tests, and docs to update the changelog.”</li>
                    <li>“Pause everything except api until I say otherwise.”</li>
                  </ul>
                </>
              ) : (
                <>
                  <p className="muted">
                    Prime runs this project. Describe what you want and it designs a workflow, runs it with ephemeral or permanent
                    worker agents, and reports progress here.
                  </p>
                  <ul className="muted small">
                    <li>“Build a coder → reviewer → tester loop that implements the TODOs in src/, until review and tests are green.”</li>
                    <li>“Run the test suite nightly-style and summarize failures.”</li>
                    <li>“What workflows and workers does this project have?”</li>
                  </ul>
                </>
              )}
            </div>
          )}
          {items.map((it) =>
            it.type === "group" ? (
              <NoticeGroup key={`g${it.notices[0].seq}`} runId={it.runId} notices={it.notices} runs={chat.runs} />
            ) : (
              renderEntry(it.entry)
            ),
          )}
          {status?.busy && (
            <div className="chat-working">
              <span className="dots">
                <i />
                <i />
                <i />
              </span>
              {isOverseer ? "The overseer" : "Prime"} is working…
              {status.queued > 0 && <span className="muted small"> · {status.queued} queued</span>}
            </div>
          )}
          {!status?.busy && status && status.queued > 0 && <div className="chat-working muted">{status.queued} message(s) queued</div>}
        </div>
      </div>
      {showJump && (
        <button
          className="chat-jump"
          title="Scroll to latest"
          aria-label="Scroll to latest message"
          onClick={() => scroller.current?.scrollTo({ top: scroller.current.scrollHeight, behavior: "smooth" })}
        >
          <span aria-hidden="true">↓</span>
          {unseenCount(chat.entries.length, seenCount) > 0 && (
            <span className="chat-jump-badge">{unseenCount(chat.entries.length, seenCount)}</span>
          )}
        </button>
      )}
      </div>
      <Composer projectId={project.id} status={status} canChat={canChat} roleNeeded={roleNeeded} archived={archived} quoteRef={quoteRef} />
      <SelectionMenu sourceOf={sourceOf} onQuote={(md) => quoteRef.current?.(md)} canQuote={canChat && !archived} />
      <QuestionDialog
        questions={chat.questions}
        base={isOverseer ? (q) => (q.project && q.project !== OVERSEER_ID ? { project: q.project } : { overseer: true }) : { project: project.id }}
        canAnswer={canChat}
        showProject={isOverseer}
      />
    </div>
  );
}
