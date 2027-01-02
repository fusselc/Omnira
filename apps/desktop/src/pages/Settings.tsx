import { useEffect, useState } from "react";
import {
  ipc,
  toAppError,
  type AppError,
  type DiagnosticsSnapshot,
  type Settings as SettingsType,
} from "../lib/ipc";
import { ErrorBanner } from "../components/ErrorBanner";
import { resolveTheme } from "../lib/theme";
import { clearConversationHistory } from "../lib/conversationHistory";

// Writes can outlive the Settings screen. Serialize read/merge/write across
// visits so a slower request cannot roll back a newer edit.
let writes = Promise.resolve();
let revision = 0;

export function Settings({
  settings,
  onSettingsSaved,
}: {
  settings: SettingsType;
  /** Lets App apply cross-screen settings (theme) the moment they change. */
  onSettingsSaved: (settings: SettingsType) => void;
}) {
  const [snapshot, setSnapshot] = useState<DiagnosticsSnapshot | null>(null);
  const [pathDraft, setPathDraft] = useState<string | null>(null);
  const [pathsFailed, setPathsFailed] = useState(false);
  const [pathAttempt, setPathAttempt] = useState(0);
  const [error, setError] = useState<AppError | null>(null);
  const [cleared, setCleared] = useState(false);
  const [confirmClear, setConfirmClear] = useState(false);
  const [clearing, setClearing] = useState(false);

  useEffect(() => {
    if (!cleared) return;
    const timer = setTimeout(() => setCleared(false), 3000);
    return () => clearTimeout(timer);
  }, [cleared]);

  useEffect(() => {
    let live = true;
    setPathsFailed(false);
    void ipc.diagnosticsSnapshot().then(
      (result) => { if (live) setSnapshot(result); },
      () => { if (live) setPathsFailed(true); },
    );
    return () => { live = false; };
  }, [pathAttempt]);

  const update = (patch: Partial<SettingsType>) => {
    const request = ++revision;
    setError(null);
    onSettingsSaved({ ...settings, ...patch });
    writes = writes.then(async () => {
      let previous = settings;
      try {
        previous = await ipc.getSettings();
        const next = { ...previous, ...patch };
        await ipc.saveSettings(next);
        if (request === revision) onSettingsSaved(next);
      } catch (e) {
        if (request === revision) onSettingsSaved(previous);
        setError(toAppError(e));
      }
    });
  };

  const commitPath = () => {
    if (pathDraft === null) return;
    const path = pathDraft.trim() || null;
    setPathDraft(null);
    if (path !== settings.runtime_path_override) update({ runtime_path_override: path });
  };

  const clearAll = async () => {
    if (!confirmClear) {
      setConfirmClear(true);
      return;
    }
    setClearing(true);
    setConfirmClear(false);
    setError(null);
    try {
      await clearConversationHistory();
      setCleared(true);
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setClearing(false);
    }
  };

  return (
    <div className="mx-auto flex h-full max-w-3xl flex-col gap-6 overflow-y-auto px-8 py-6">
      <header>
        <h1 className="text-xl font-semibold">Settings</h1>
      </header>

      {error && <ErrorBanner error={error} onDismiss={() => setError(null)} />}

      <Section title="Privacy">
        <p className="text-sm text-brand-textMuted">
          Omnira is local-first. Your conversations, settings, and model list
          stay on this computer. There is no telemetry, no account, no cloud
          sync, and no network access by default. Omnira works fully offline.
        </p>
      </Section>

      <Section title="Appearance">
        <label className="flex items-center justify-between text-sm">
          Theme
          <select
            value={resolveTheme(settings.theme)}
            onChange={(e) => void update({ theme: e.target.value })}
            aria-label="Theme"
            className="rounded-lg border border-brand-border bg-brand-card px-3 py-1.5 text-sm outline-none focus:border-accent-primary/50"
          >
            <option value="dark">Dark</option>
            <option value="light">Light</option>
          </select>
        </label>
      </Section>

      <Section title="Where your data lives">
        {pathsFailed && (
          <p role="alert" className="mb-2 text-sm">
            Data locations are unavailable.{" "}
            <button className="underline" onClick={() => setPathAttempt((n) => n + 1)}>
              Retry
            </button>
          </p>
        )}
        <dl className="space-y-2 text-sm">
          <PathRow label="All Omnira data" value={snapshot?.data_dir} />
          <PathRow label="Conversations database" value={snapshot?.db_path} />
          <PathRow label="Settings file" value={snapshot?.config_path} />
          <PathRow label="Logs" value={snapshot?.log_dir} />
        </dl>
        <p className="mt-2 text-xs text-zinc-600">
          Model files are never stored here -- Omnira references them where they
          already are.
        </p>
      </Section>

      <Section title="Advanced runtime">
        <details className="mb-4 border-b border-brand-border pb-4 text-sm">
          <summary className="cursor-pointer rounded focus-visible:outline-accent-primary">
            Chat history limit
          </summary>
          <label className="mt-3 flex flex-wrap items-center justify-between gap-2">
            Context size
            <select
              aria-describedby="context-help"
              value={settings.chat_context_tokens}
              onChange={(e) => update({ chat_context_tokens: Number(e.target.value) })}
              className="max-w-full rounded-lg border border-brand-border bg-brand-card px-3 py-1.5 focus-visible:outline-accent-primary"
            >
              {[2048, 4096, 8192, 16384, 32768, 65536, 131072].map((tokens) => (
                <option key={tokens} value={tokens}>
                  {tokens.toLocaleString()} tokens{tokens === 8192 ? " (default)" : ""}
                </option>
              ))}
            </select>
          </label>
          <p id="context-help" className="mt-2 text-xs leading-relaxed text-brand-textMuted">
            This limits how much of a conversation the model can use, not how much is saved.
            Larger limits use more memory. Omnira caps the limit at what the model supports,
            or 8,192 tokens if unknown. Unload and reload the model to apply a change.
          </p>
        </details>
        <label className="block text-sm">
          <span className="text-brand-textMuted">
            Custom runtime path (optional). Leave empty to use the engine that
            ships with Omnira. Press Enter or leave this field to save.
          </span>
          <input
            type="text"
            value={pathDraft ?? settings.runtime_path_override ?? ""}
            onChange={(e) => setPathDraft(e.target.value)}
            onBlur={commitPath}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return;
              if (e.key === "Escape") setPathDraft(null);
              if (e.key === "Enter") e.currentTarget.blur();
            }}
            placeholder="C:\path\to\llama-server.exe"
            className="mt-2 w-full rounded-lg border border-brand-border bg-brand-card px-3 py-2 text-sm outline-none placeholder:text-zinc-700 focus:border-accent-primary/50"
          />
        </label>
      </Section>

      <Section title="Your data">
        <div className="flex items-center justify-between">
          <p className="text-sm text-brand-textMuted">
            Delete all conversations stored on this computer.
          </p>
          <button
            onClick={() => void clearAll()}
            disabled={clearing || cleared}
            onKeyDown={(e) => {
              if (e.key === "Escape") setConfirmClear(false);
            }}
            className={`rounded-lg px-4 py-2 text-sm font-medium ${
              confirmClear
                ? "bg-accent-danger text-white hover:bg-accent-danger/90"
                : "border border-accent-danger/40 text-accent-danger hover:bg-accent-danger/10"
            }`}
          >
            {clearing ? "Clearing..." : cleared
              ? "Cleared"
              : confirmClear
                ? "Click again to confirm"
                : "Clear all conversations"}
          </button>
        </div>
      </Section>
    </div>
  );
}

function Section({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="rounded-xl border border-brand-border bg-brand-card p-5">
      <h2 className="mb-3 text-sm font-semibold">{title}</h2>
      {children}
    </section>
  );
}

function PathRow({ label, value }: { label: string; value?: string }) {
  return (
    <div className="flex items-baseline justify-between gap-4">
      <dt className="shrink-0 text-brand-textMuted">{label}</dt>
      <dd className="select-text truncate font-mono text-xs text-zinc-500" title={value}>
        {value ?? "..."}
      </dd>
    </div>
  );
}
