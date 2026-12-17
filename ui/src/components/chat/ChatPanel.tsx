import { SurfaceHeader } from "../ui/SurfaceHeader";
import { ProjectRefMenu } from "../ui/ProjectRefMenu";
import { Icon } from "../Icon";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { OVERSEER_ID, api } from "../../api/client";
import { TurnChip } from "../TurnChip";
import { ProjectStateBadge } from "../ProjectStateBadge";
import { latestRunAt, latestRunStatus } from "../../util/projectState";
import type { ChatState } from "../../state/chatState";
import { useAction } from "../../state/useAction";
import { useAuth } from "../../state/auth";
import { useOutsideClick } from "../../state/useOutsideClick";
import { fmtCost } from "../../util/format";
import { chatHeldText } from "../../util/usageHold";
import { contextLabel } from "../../util/context";
import { projectCost, projectCostTitle } from "../../util/projectCost";
import { QuestionDialog } from "../QuestionDialog";
import { SelectionMenu } from "../SelectionMenu";
import { distanceFromBottom, isStuck, showJumpButton, unseenCount } from "../../util/chatScroll";
import { resolveFocus } from "../../util/messages";
import type { ChatTarget } from "../../util/chatTarget";
import { Composer } from "./Composer";
import { ChatPinsContext, MessageActions, focusMessage, useChatPins } from "./ChatPins";
import { Transcript } from "./Transcript";

export function ChatPanel({ target, chat, switcher, focusMsg = null }: { target: ChatTarget; chat: ChatState; switcher?: React.ReactNode; focusMsg?: number | null }) {
  const { canManagePrime: canChat, primeRole: roleNeeded, can } = useAuth();
  const [menuOpen, setMenuOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);
  useOutsideClick(menuRef, menuOpen, () => setMenuOpen(false));
  const status = chat.status;
  const { archived, who } = target;
  const isOverseer = target.kind === "overseer";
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
  }, [target.id]);

  // `?msg=<seq>`: scroll to that message once the transcript is here (and stop following new entries).
  const [missingMsg, setMissingMsg] = useState<number | null>(null);
  useEffect(() => {
    if (focusMsg === null || !chat.loaded) {
      setMissingMsg(null);
      return;
    }
    const f = resolveFocus(chat.entries, focusMsg);
    if (f.status === "missing") {
      setMissingMsg(focusMsg);
      return;
    }
    setMissingMsg(null);
    atBottom.current = false;
    return focusMessage(scroller.current, f.seq);
    // Entries arriving later must not pull the view back: only a new link or chat re-focuses.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focusMsg, chat.loaded, target.id]);

  // Pins of this chat's messages. Writes are operator-level (the overseer's list: the prime role).
  const canPin = isOverseer ? canChat : can("operator") && !archived;
  const pins = useChatPins(target.id, isOverseer ? "overseer" : { project: target.id }, canPin, focusMsg, setActionErr);

  const { run } = useAction(setActionErr);
  const act = (fn: () => Promise<unknown>, confirmText?: string) => run(fn, { confirmText });

  const resetChat = () =>
    act(
      () => api.resetChat(target.id),
      isOverseer ? "Start a new conversation with the overseer? It will forget this conversation (the projects are unaffected)." : "Start a new conversation with Prime? It will forget this conversation (the roles' workers keep their memory).",
    );
  // Compacting is its own turn: offered only while idle, with an optional one-line focus.
  const compactChat = () => {
    const focus = window.prompt(
      `Compact ${who}'s context: it summarizes the conversation and continues with a shorter context (the transcript here stays).\n\nOptional focus, e.g. "keep the open run ids and decisions" (leave empty for a plain compact):`,
      "",
    );
    if (focus === null) return;
    void act(() => api.compactChat(target.id, focus.trim().replace(/\s+/g, " ")));
  };
  const compactTitle = status?.busy ? `${status.compacting ? "Compacting…" : `Compact when ${who} is idle`}` : "Compact the context (the conversation continues, shorter)";
  const ctx = contextLabel(status?.context_tokens);
  // The overseer shows its own cost; a project's chat shows the project total (Prime + all runs).
  const pc = projectCost(status, chat.runs);
  const cost = isOverseer ? (status && status.total_cost_usd > 0 ? fmtCost(status.total_cost_usd) : null) : pc.total > 0 ? fmtCost(pc.total) : null;
  const costTitle = isOverseer ? `Cost of ${who} (all turns)` : projectCostTitle(pc, fmtCost);
  return (
    <div className="chat">
      <SurfaceHeader
        className="chat-head"
        icon={<Icon name={isOverseer ? "overseer" : "prime"} size={22} />}
        title={isOverseer ? "Overseer" : target.name}
        subtitle={
          isOverseer ? undefined : (
            <span className={`chat-status ${target.statusLine ? "" : "muted"}`} title={target.statusLine || "No status set yet (Prime sets it with set_status)"}>
              {target.statusLine || "No status"}
            </span>
          )
        }
        badges={
          <>
            {!isOverseer && <ProjectRefMenu name={target.name} id={target.id} />}
            {archived && <span className="tag">archived</span>}
            {isOverseer ? (
              !status?.busy && <TurnChip turn={status?.last_turn} />
            ) : (
              <ProjectStateBadge
                projectId={target.id}
                activity={{
                  lastTurn: status?.last_turn,
                  openQuestions: chat.questions.filter((q) => q.status === "open" && q.triage !== "overseer").length,
                  paused: target.paused || !!status?.held_until,
                  busyWorkers: target.busyWorkers,
                  activeRuns: Object.values(chat.runs).filter((r) => r.status === "running").length,
                  primeBusy: status?.busy,
                  lastRunStatus: latestRunStatus(Object.values(chat.runs)),
                  lastRunAt: latestRunAt(Object.values(chat.runs)),
                }}
              />
            )}
            {target.paused && <span className="tag st-paused" title="Paused: no new Prime turns or runs; messages queue">paused</span>}
            {chatHeldText(status?.held_until) && (
              <span className="tag tag-usage" title="The turn waits for the Claude usage limit to reset; your messages are kept">
                {chatHeldText(status?.held_until)}
              </span>
            )}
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
          </>
        }
        actions={
          <>
        {canChat && status?.busy && (
          <button className="btn danger small chat-stop" aria-label="Stop" onClick={() => act(() => api.stopChat(target.id))}>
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
          </>
        }
      />
      {actionErr && <div className="callout error chat-callout">{actionErr}</div>}
      {missingMsg !== null && (
        <div className="callout small chat-callout" role="status">
          Message #{missingMsg} not found in this chat.
        </div>
      )}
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
                    <li>“What pipelines and roles does this project have?”</li>
                  </ul>
                </>
              )}
            </div>
          )}
          <ChatPinsContext.Provider value={pins}>
            <Transcript key={target.id} entries={chat.entries} runs={chat.runs} target={target} focusSeq={focusMsg} />
          </ChatPinsContext.Provider>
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
      <Composer target={target} status={status} canChat={canChat} roleNeeded={roleNeeded} quoteRef={quoteRef} />
      <SelectionMenu sourceOf={sourceOf} onQuote={(md) => quoteRef.current?.(md)} canQuote={canChat && !archived} onPin={canPin ? (seq) => void pins.pin(seq) : undefined} />
      <MessageActions ctx={pins} />
      <QuestionDialog
        questions={chat.questions}
        base={isOverseer ? (q) => (q.project && q.project !== OVERSEER_ID ? { project: q.project } : { overseer: true }) : { project: target.id }}
        canAnswer={canChat}
        showProject={isOverseer}
      />
    </div>
  );
}
