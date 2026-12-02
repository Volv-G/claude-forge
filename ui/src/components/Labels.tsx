import { useState } from "react";

/** Same label, same colour: hue from a hash of the (lower-cased) text. */
function labelColor(label: string): { background: string; color: string; borderColor: string } {
  let h = 0;
  for (const ch of label.toLowerCase()) h = (h * 31 + ch.codePointAt(0)!) >>> 0;
  const hue = h % 360;
  return {
    background: `hsl(${hue} 60% 50% / 0.16)`,
    color: `hsl(${hue} 70% 62%)`,
    borderColor: `hsl(${hue} 60% 50% / 0.4)`,
  };
}

export function LabelChip({ label, onClick, active }: { label: string; onClick?: () => void; active?: boolean }) {
  return (
    <span
      className={`label-chip${onClick ? " clickable" : ""}${active ? " active" : ""}`}
      style={labelColor(label)}
      title={label}
      onClick={onClick}
    >
      {label}
    </span>
  );
}

export function LabelEditor({ initial, onSave, onCancel }: { initial: string[]; onSave: (labels: string[]) => Promise<void>; onCancel: () => void }) {
  const [text, setText] = useState(initial.join(", "));
  const [err, setErr] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const save = async () => {
    setSaving(true);
    setErr(null);
    try {
      await onSave(text.split(",").map((s) => s.trim()).filter(Boolean));
    } catch (e) {
      setErr((e as Error).message);
      setSaving(false);
    }
  };
  return (
    <span className="label-editor">
      <input
        autoFocus
        value={text}
        disabled={saving}
        placeholder="comma-separated labels"
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") void save();
          else if (e.key === "Escape") onCancel();
        }}
      />
      {err && <span className="err-line small">{err}</span>}
    </span>
  );
}

/** Chips of one instance (full width, wrapping) plus the editor when `editing`. Renders nothing when empty. */
export function InstanceLabels({
  labels,
  editing,
  onFilter,
  activeLabel,
  onSave,
  onCancel,
}: {
  labels: string[];
  editing: boolean;
  onFilter?: (label: string) => void;
  activeLabel?: string | null;
  onSave: (labels: string[]) => Promise<void>;
  onCancel: () => void;
}) {
  if (labels.length === 0 && !editing) return null;
  return (
    <div className="worker-labels">
      {labels.map((l) => (
        <LabelChip key={l} label={l} onClick={onFilter ? () => onFilter(l) : undefined} active={activeLabel?.toLowerCase() === l.toLowerCase()} />
      ))}
      {editing && <LabelEditor initial={labels} onSave={onSave} onCancel={onCancel} />}
    </div>
  );
}
