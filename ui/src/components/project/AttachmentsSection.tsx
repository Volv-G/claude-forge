import { useEffect, useState } from "react";
import { api, attachmentUrl } from "../../api/client";
import type { AttachmentList } from "../../api/types";
import { useAction } from "../../state/useAction";
import { Copyable } from "../common";
import { canPreview, fileIcon, formatSize, ICON_BADGE, type AttachmentLimits } from "../../util/attachments";
import { fmtRelative } from "../../util/format";

export const DELETE_ATTACHMENT_CONFIRM = (name: string) => `Delete “${name}”?\n\nThe file is removed from the Forge data directory. Messages that refer to it keep its name, greyed out.`;

/**
 * The files users attached to chat messages and answers of a project (or the overseer's,
 * `_overseer`): where they are stored, their total against the limit, and each file with
 * download, preview (text and PDF) and delete. Admins edit the limits and type lists here.
 * Needs the Prime role (documents may be personal); others see nothing.
 */
export function AttachmentsSection({ chatId, canView, canEditSettings, onChanged }: { chatId: string; canView: boolean; canEditSettings?: boolean; onChanged?: () => void }) {
  const [list, setList] = useState<AttachmentList | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const { working, run } = useAction(setErr);

  const load = () =>
    api
      .attachments(chatId)
      .then((l) => {
        setList(l);
        setErr(null);
      })
      .catch((e) => setErr((e as Error).message));

  useEffect(() => {
    setList(null);
    if (canView && open) void load();
  }, [chatId, canView, open]);

  if (!canView) return null;
  const items = list?.items ?? [];
  const limits = list?.limits;

  const remove = (id: string, name: string) => void run(() => api.deleteAttachment(chatId, id), { confirmText: DELETE_ATTACHMENT_CONFIRM(name), after: () => void load() });

  return (
    <div className="pdetail-section">
      <div className="pdetail-h">
        Attachments
        {list && <span className="muted small"> · {items.length === 1 ? "1 file" : `${items.length} files`} · {formatSize(list.total_bytes)}</span>}
        <div className="spacer" />
        <button className="link small" onClick={() => setOpen((o) => !o)}>
          {open ? "Hide" : "Show"}
        </button>
      </div>
      <div className="muted small">Files users attached to messages and answers. Agents get their local path and read them with their tools.</div>
      {open && (
        <>
          {err && <div className="callout error small">{err}</div>}
          {list && (
            <div className="kv-mini">
              <span className="muted">stored in</span>
              <span className="small">
                <Copyable text={list.dir} /> <span className="muted">(Forge data directory, not the repository)</span>
              </span>
              {limits && (
                <>
                  <span className="muted">limits</span>
                  <span className="small">
                    {formatSize(list.total_bytes)} of {limits.max_project_mb} MB used · {limits.max_file_mb} MB per file · {limits.max_files_per_message} files and {limits.max_message_mb} MB per message
                    {limits.allow && limits.allow.length > 0 && <> · also allowed: {limits.allow.join(", ")}</>}
                    {limits.deny && limits.deny.length > 0 && <> · refused: {limits.deny.join(", ")}</>}
                  </span>
                </>
              )}
            </div>
          )}
          {list && items.length === 0 && <div className="muted small">No attachments.</div>}
          {items.length > 0 && (
            <table className="attach-table small">
              <thead>
                <tr>
                  <th>Name</th>
                  <th>Size</th>
                  <th>Uploaded</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {[...items].reverse().map((a) => (
                  <tr key={a.id}>
                    <td className="attach-name" title={`${a.name} (${a.media_type})`}>
                      <span className={`file-chip-icon ${fileIcon(a.name, a.kind)}`}>{ICON_BADGE[fileIcon(a.name, a.kind)]}</span> {a.name}
                      {!a.sent_at && <span className="muted tiny"> · not sent</span>}
                      {a.page && <span className="tag" title="Uploaded through an interactive page; only that page can send it">page: {a.page.id}</span>}
                    </td>
                    <td>{formatSize(a.size)}</td>
                    <td title={a.uploaded_at}>
                      {a.uploaded_by} · {fmtRelative(a.uploaded_at)}
                    </td>
                    <td className="attach-actions">
                      <a href={attachmentUrl(chatId, a.id)} download={a.name}>
                        Download
                      </a>
                      {canPreview(a.kind) && (
                        <a href={attachmentUrl(chatId, a.id, true)} target="_blank" rel="noreferrer">
                          Preview
                        </a>
                      )}
                      <button className="link small" disabled={working} onClick={() => remove(a.id, a.name)}>
                        Delete
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {canEditSettings && limits && !editing && (
            <button className="link small" onClick={() => setEditing(true)}>
              Change limits and types…
            </button>
          )}
          {canEditSettings && limits && editing && (
            <LimitsForm
              limits={limits}
              onCancel={() => setEditing(false)}
              onSave={(patch) =>
                run(() => api.updateProject(chatId, { attachments: patch }), {
                  after: () => {
                    setEditing(false);
                    void load();
                    onChanged?.();
                  },
                })
              }
            />
          )}
        </>
      )}
    </div>
  );
}

const csv = (v: string) =>
  v
    .split(/[,\s]+/)
    .map((e) => e.trim().replace(/^\./, "").toLowerCase())
    .filter(Boolean);

/** The admin form for the attachment limits and the allow/deny lists. */
function LimitsForm({ limits, onSave, onCancel }: { limits: AttachmentLimits; onSave: (patch: AttachmentLimits) => Promise<unknown>; onCancel: () => void }) {
  const [v, setV] = useState({
    max_file_mb: String(limits.max_file_mb),
    max_message_mb: String(limits.max_message_mb),
    max_files_per_message: String(limits.max_files_per_message),
    max_project_mb: String(limits.max_project_mb),
    max_files_per_page: String(limits.max_files_per_page ?? 50),
    max_page_mb: String(limits.max_page_mb ?? 200),
    allow: (limits.allow ?? []).join(", "),
    deny: (limits.deny ?? []).join(", "),
  });
  const num = (k: keyof typeof v, label: string) => (
    <label className="small">
      <span className="muted">{label}</span>{" "}
      <input type="number" min={1} style={{ width: "6em" }} value={v[k]} onChange={(e) => setV({ ...v, [k]: e.target.value })} />
    </label>
  );
  const save = () =>
    onSave({
      max_file_mb: Number(v.max_file_mb),
      max_message_mb: Number(v.max_message_mb),
      max_files_per_message: Number(v.max_files_per_message),
      max_project_mb: Number(v.max_project_mb),
      max_files_per_page: Number(v.max_files_per_page),
      max_page_mb: Number(v.max_page_mb),
      allow: csv(v.allow),
      deny: csv(v.deny),
    });
  return (
    <div className="attach-limits">
      {num("max_file_mb", "MB per file (max 100)")}
      {num("max_message_mb", "MB per message")}
      {num("max_files_per_message", "files per message")}
      {num("max_project_mb", "MB in total")}
      {num("max_files_per_page", "files per page")}
      {num("max_page_mb", "MB per page")}
      <label className="small">
        <span className="muted">Also allow (extensions, e.g. ps1)</span>
        <input value={v.allow} onChange={(e) => setV({ ...v, allow: e.target.value })} />
      </label>
      <label className="small">
        <span className="muted">Refuse (extensions, e.g. zip)</span>
        <input value={v.deny} onChange={(e) => setV({ ...v, deny: e.target.value })} />
      </label>
      <div className="pv-row">
        <button className="btn primary small" onClick={() => void save()}>
          Save
        </button>
        <button className="btn small" onClick={onCancel}>
          Cancel
        </button>
      </div>
    </div>
  );
}
