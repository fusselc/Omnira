import { useRef, useState } from "react";

/** Both model lists use blur as the single commit path. Move keyboard
 * focus to the row, not to the document body or a destructive action. */
export function ModelNameInput({ label, value, onChange, onCancel, onSave }: {
  label: string;
  value: string;
  onChange: (name: string) => void;
  onCancel: () => void;
  onSave: () => Promise<void>;
}) {
  const discard = useRef(false);
  const [saving, setSaving] = useState(false);
  return (
    <input
      autoFocus
      aria-label={label}
      readOnly={saving}
      value={value}
      onFocus={(event) => event.currentTarget.select()}
      onChange={(event) => onChange(event.target.value)}
      onBlur={() => {
        if (discard.current) {
          onCancel();
        } else if (!saving) {
          setSaving(true);
          void onSave().finally(() => setSaving(false));
        }
      }}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.nativeEvent.isComposing) return;
        if (event.key !== "Enter" && event.key !== "Escape") return;
        event.preventDefault();
        discard.current = !saving && event.key === "Escape";
        event.currentTarget.closest("li")?.focus();
      }}
      className="w-full min-w-0 flex-1 rounded border border-brand-border bg-brand-deep px-2 py-1 text-sm font-medium outline-none focus:border-accent-primary"
    />
  );
}
