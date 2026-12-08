import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../../api/client";
import type { PinScope, PinView } from "../../api/types";
import { useAction } from "../../state/useAction";
import { usePolling } from "../../state/usePolling";
import { copyText, fmtRelative } from "../../util/format";
import {
  FILTER_FROM,
  PINS_CHANGED,
  absoluteLink,
  detectPinRef,
  filterByLabel,
  isExternal,
  isShotHref,
  labelCounts,
  movedPosition,
  parseLabels,
  pinChip,
  fileActions,
  pinRowGlyph,
  pinKindText,
  safeHref,
} from "../../util/pins";
import { LabelChip } from "../Labels";
import { Modal } from "../ui/Modal";
import { RowMenu } from "../ui/RowMenu";
import "./pins.css";

export const UNPIN_CONFIRM = (title: string) => `Unpin “${title}”?\n\nOnly the pin goes away, not what it points at.`;

/** Edit a pin's title, note and labels. */
export function EditPinModal({ pin, onClose, onSave }: { pin: PinView; onClose: () => void; onSave: (v: { title: string; note: string; labels: string[] }) => Promise<void> }) {
  const [title, setTitle] = useState(pin.title);
  const [note, setNote] = useState(pin.note ?? "");
  const [labels, setLabels] = useState(pin.labels.join(", "));
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const submit = async () => {
    setBusy(true);
    try {
      await onSave({ title: title.trim(), note: note.trim(), labels: parseLabels(labels) });
      onClose();
    } catch (e) {
      setErr((e as Error).message);
      setBusy(false);
    }
  };
  return (
    <Modal title="Edit pin" onClose={onClose}>
      <label className="small muted">Title</label>
      <input autoFocus aria-label="Pin title" value={title} maxLength={200} onChange={(e) => setTitle(e.target.value)} />
      <label className="small muted">Note: why it is pinned</label>
      <textarea aria-label="Pin note" value={note} maxLength={1000} rows={3} onChange={(e) => setNote(e.target.value)} />
      <label className="small muted">Labels (comma separated)</label>
      <input aria-label="Pin labels" value={labels} onChange={(e) => setLabels(e.target.value)} />
      {err && <div className="callout error small">{err}</div>}
      <div className="pv-row">
        <button className="btn primary small" disabled={busy || !title.trim()} onClick={() => void submit()}>
          Save
        </button>
        <button className="btn small" onClick={onClose}>
          Cancel
        </button>
      </div>
    </Modal>
  );
}

/** The "+ pin" box: a URL, a Forge link or a ref, with the kind it was detected as. */
function AddPin({ onAdd, onClose }: { onAdd: (v: { ref: string; title?: string; note?: string; labels?: string[] }) => Promise<void>; onClose: () => void }) {
  const [ref, setRef] = useState("");
  const [title, setTitle] = useState("");
  const [note, setNote] = useState("");
  const [labels, setLabels] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const detected = detectPinRef(ref);
  const submit = async () => {
    setBusy(true);
    setErr(null);
    try {
      await onAdd({ ref: ref.trim(), title: title.trim() || undefined, note: note.trim() || undefined, labels: parseLabels(labels) });
      onClose();
    } catch (e) {
      setErr((e as Error).message);
      setBusy(false);
    }
  };
  return (
    <div className="pin-add">
      <input
        autoFocus
        aria-label="What to pin"
        placeholder="Paste a URL, a Forge link, run:<id> or a file path"
        value={ref}
        onChange={(e) => setRef(e.target.value)}
        onKeyDown={(e) => e.key === "Enter" && ref.trim() && !busy && void submit()}
      />
      {ref.trim() && (
        <div className="muted tiny" data-testid="pin-detected">
          {detected ? <>Detected: {detected.label}</> : <>Not recognised here; Forge will say if it can’t pin it.</>}
        </div>
      )}
      <input aria-label="Pin title" placeholder="Title (optional)" value={title} maxLength={200} onChange={(e) => setTitle(e.target.value)} />
      <input aria-label="Pin note" placeholder="Note: why (optional)" value={note} maxLength={1000} onChange={(e) => setNote(e.target.value)} />
      <input aria-label="Pin labels" placeholder="Labels, comma separated (optional)" value={labels} onChange={(e) => setLabels(e.target.value)} />
      {err && <div className="callout error small">{err}</div>}
      <div className="pv-row">
        <button className="btn primary small" disabled={busy || !ref.trim()} onClick={() => void submit()}>
          Pin
        </button>
        <button className="btn small" onClick={onClose}>
          Cancel
        </button>
      </div>
    </div>
  );
}

/** The secondary actions of a file pin: VS Code, download, copy path (Open is the row's primary action). */
function fileMenuItems(p: PinView) {
  const a = fileActions(p);
  return [
    ...(a.vscode ? [{ key: "vscode", text: "Open in VS Code", onSelect: () => void (window.location.href = a.vscode as string) }] : []),
    ...(a.download && a.preview === "inline" ? [{ key: "download", text: "Download", onSelect: () => void window.open(a.download as string, "_blank", "noopener") }] : []),
    { key: "copy", text: "Reveal: copy path", disabled: !a.path, onSelect: () => copyText(a.path) },
  ];
}

function PinRow({ pin, canManage, menu }: { pin: PinView; canManage: boolean; menu: React.ReactNode }) {
  const file = fileActions(pin);
  const href = pin.target.kind === "file" ? file.open : safeHref(pin.href);
  const chip = pinChip(pin);
  const external = pin.target.kind === "file" ? true : href ? isExternal(href) || isShotHref(href) : false;
  const tip = `pinned by ${pin.pinned_by.name}, ${fmtRelative(pin.pinned_at)}`;
  return (
    <div className={`pin-row${pin.missing ? " pin-missing" : ""}`} title={tip}>
      <div className="pin-top">
        <span className="pin-glyph" aria-hidden="true">
          {pinRowGlyph(pin)}
        </span>
        {href && !pin.missing ? (
          <a className="pin-title strong" href={href} {...(external ? { target: "_blank", rel: "noopener noreferrer" } : {})}>
            {pin.title}
          </a>
        ) : (
          <span className="pin-title strong">{pin.title}</span>
        )}
        {chip && <span className={`tag st-${chip.tone}`}>{chip.text}</span>}
        {file.open && (
          <a className="btn small pin-open" href={file.open} target="_blank" rel="noopener noreferrer" title={file.preview === "inline" ? "Open in a new tab" : "Download; your browser opens it with its default program"}>
            Open
          </a>
        )}
        {canManage && menu}
      </div>
      {pin.target.kind === "screenshot" && href && !pin.missing && (
        <a className="pin-shot" href={href} target="_blank" rel="noreferrer" title="Open the full screenshot">
          <img src={href} alt={`Screenshot: ${pin.title}`} loading="lazy" />
        </a>
      )}
      <div className="pin-sub muted tiny">
        {pinKindText(pin)}
        {pin.meta?.title && pin.meta.title !== pin.title && <> · {pin.meta.title}</>}
      </div>
      {(pin.note || pin.labels.length > 0) && (
        <div className="pin-sub">
          {pin.note && <span className="muted small pin-note">{pin.note}</span>}
          {pin.labels.map((l) => (
            <LabelChip key={l} label={l} />
          ))}
        </div>
      )}
    </div>
  );
}

/**
 * The "Pinned" section of a project panel (and of the overseer page): what matters right now,
 * shared by users and agents (docs/design/pins.md). It loads when opened and reloads on PINS_CHANGED, which
 * the `pins` project change notification (and the chat's own pin actions) fire; there is no polling.
 */
export function PinsSection({ scope, canManage }: { scope: PinScope; canManage: boolean }) {
  const [pins, setPins] = useState<PinView[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(true);
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<PinView | null>(null);
  const [label, setLabel] = useState<string | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const key = scope === "overseer" ? "overseer" : scope.project;
  const reload = usePolling(
    () => api.pins(scope),
    { onData: (r) => (setPins(r.pins), setError(null)), onError: (e) => setError(e.message), onReset: () => (setPins(null), setLabel(null)) },
    [key],
  );
  // Pinned or unpinned elsewhere (a chat message's menu): reload.
  useEffect(() => {
    window.addEventListener(PINS_CHANGED, reload);
    return () => window.removeEventListener(PINS_CHANGED, reload);
  }, [reload]);
  const { run } = useAction(setError);

  // Opened through `#/projects/<id>?section=pins`: bring the section into view.
  const wanted = pins !== null && /[?&]section=pins/.test(window.location.hash);
  useEffect(() => {
    if (wanted) {
      setOpen(true);
      root.current?.scrollIntoView({ block: "start" });
    }
  }, [wanted]);

  const ids = useMemo(() => (pins ?? []).map((p) => p.id), [pins]);
  const labels = useMemo(() => labelCounts(pins ?? []), [pins]);
  const shown = filterByLabel(pins ?? [], label);
  const unpin = (p: PinView) => run(async () => (await api.unpin(scope, p.id), await reload()), { confirmText: UNPIN_CONFIRM(p.title), clearError: false });
  const move = (p: PinView, d: -1 | 1) => {
    const pos = movedPosition(ids, p.id, d);
    if (pos !== null) void run(async () => (await api.updatePin(scope, p.id, { position: pos }), await reload()));
  };
  const copyLink = (p: PinView) => copyText(absoluteLink(p.href, window.location));
  const refresh = (p: PinView) => run(async () => (await api.refreshPin(scope, p.id), await reload()), { clearError: false });

  return (
    <div className="pdetail-section pins-section" ref={root}>
      <div className="pdetail-h">
        <button className="pin-fold" aria-expanded={open} aria-label={open ? "Collapse pinned" : "Expand pinned"} onClick={() => setOpen((o) => !o)}>
          {open ? "▾" : "▸"}
        </button>
        <span aria-hidden="true">📌</span> Pinned <span className="muted">{pins?.length ?? 0}</span>
        <div className="spacer" />
        {canManage && (
          <button className="link small" onClick={() => (setOpen(true), setAdding((a) => !a))}>
            + pin
          </button>
        )}
      </div>
      {open && (
        <>
          {error && <div className="callout error small">{error}</div>}
          {adding && (
            <AddPin
              onClose={() => setAdding(false)}
              onAdd={async (v) => {
                await api.pin(scope, v);
                await reload();
              }}
            />
          )}
          {pins !== null && pins.length > FILTER_FROM && labels.length > 0 && (
            <div className="pin-filter">
              <LabelChip label="all" active={label === null} onClick={() => setLabel(null)} />
              {labels.map(([l]) => (
                <LabelChip key={l} label={l} active={label === l} onClick={() => setLabel(label === l ? null : l)} />
              ))}
            </div>
          )}
          {pins?.length === 0 && !adding && <div className="muted small">Nothing pinned. Pin the PR under review, the message where something was decided, the failing run.</div>}
          {shown.map((p) => (
            <PinRow
              key={p.id}
              pin={p}
              canManage={canManage}
              menu={
                <RowMenu
                  label={`Actions for ${p.title}`}
                  items={[
                    { key: "edit", text: "Edit…", onSelect: () => setEditing(p) },
                    { key: "up", text: "Move up", disabled: movedPosition(ids, p.id, -1) === null || label !== null, onSelect: () => move(p, -1) },
                    { key: "down", text: "Move down", disabled: movedPosition(ids, p.id, 1) === null || label !== null, onSelect: () => move(p, 1) },
                    ...(p.target.kind === "github" ? [{ key: "refresh", text: "Refresh from GitHub", onSelect: () => void refresh(p) }] : []),
                    ...(p.target.kind === "file" ? fileMenuItems(p) : [{ key: "copy", text: "Copy link", onSelect: () => copyLink(p) }]),
                    { key: "unpin", text: "Unpin…", danger: true, onSelect: () => void unpin(p) },
                  ]}
                />
              }
            />
          ))}
        </>
      )}
      {editing && (
        <EditPinModal
          pin={editing}
          onClose={() => setEditing(null)}
          onSave={async (v) => {
            await api.updatePin(scope, editing.id, v);
            await reload();
          }}
        />
      )}
    </div>
  );
}
