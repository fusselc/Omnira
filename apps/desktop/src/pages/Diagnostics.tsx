import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { RefreshCw, Download } from "lucide-react";
import {
  ipc,
  toAppError,
  type AppError,
  type DiagnosticsSnapshot,
  type ModelEntry,
} from "../lib/ipc";
import { ErrorBanner } from "../components/ErrorBanner";
import { DiagnosticsRuntimePanel } from "../components/DiagnosticsRuntimePanel";
import { DiagnosticsImagePanel } from "../components/DiagnosticsImagePanel";
import { DiagnosticsLocalApiPanel } from "../components/DiagnosticsLocalApiPanel";

/**
 * Advanced Diagnostics: the only screen that names the accelerator, ports,
 * process state, and technical detail (docs/design-principles.md).
 */
export function Diagnostics() {
  const [snap, setSnap] = useState<DiagnosticsSnapshot | null>(null);
  const [models, setModels] = useState<ModelEntry[]>([]);
  const [error, setError] = useState<AppError | null>(null);
  const [includePaths, setIncludePaths] = useState(false);
  const [exportedTo, setExportedTo] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);
  const [refreshError, setRefreshError] = useState<AppError | null>(null);
  const requestId = useRef(0);

  const refresh = useCallback(async () => {
    const request = ++requestId.current;
    try {
      const snapshot = await ipc.diagnosticsSnapshot();
      if (request !== requestId.current) return;
      const entries = snapshot.runtime.model_id ? await ipc.listModels() : [];
      if (request !== requestId.current) return;
      // Commit the engine and its model details together, never from mixed polls.
      setModels(entries);
      setSnap(snapshot);
      setRefreshError(null);
    } catch (e) {
      if (request === requestId.current) setRefreshError(toAppError(e));
    }
  }, []);

  // Checking the image engine can start `sd-cli`, and a failed check is not
  // cached, so it runs once per visit or Refresh. The poll only reads the
  // last known result from the snapshot.
  const checkImageRuntime = useCallback(async () => {
    try {
      await ipc.imageRuntimeStatus();
      await refresh();
    } catch (e) {
      setError(toAppError(e));
    }
  }, [refresh]);

  useEffect(() => {
    void refresh();
    void checkImageRuntime();
    const t = setInterval(() => void refresh(), 5000);
    return () => clearInterval(t);
  }, [refresh, checkImageRuntime]);

  const exportReport = async () => {
    if (exporting) return;
    setExporting(true);
    // Opt-in covers this export only, even if writing the report fails.
    setIncludePaths(false);
    setError(null);
    setExportedTo(null);
    try {
      setExportedTo(await ipc.diagnosticsExport(includePaths));
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setExporting(false);
    }
  };

  const displayErrors = useMemo(() => {
    if (!snap) return [];
    const errors = [...snap.recent_errors];
    const last = snap.runtime.last_error;
    if (
      snap.runtime.state === "error" &&
      last &&
      !errors.some((e) => e.code === last.code && e.message === last.message)
    ) {
      errors.unshift(last);
    }
    return errors;
  }, [snap]);

  if (!snap) {
    return (
      <div className="mx-auto max-w-4xl space-y-4 px-8 py-6">
        <h1 className="text-xl font-semibold">Advanced Diagnostics</h1>
        {refreshError ? (
          <div role="alert">
            <ErrorBanner error={refreshError} />
            <button className="mt-3 rounded-lg border border-brand-border px-3 py-2 text-sm"
              onClick={() => void refresh()}>
              Retry
            </button>
          </div>
        ) : (
          <p role="status" className="text-sm text-brand-textMuted">Reading local diagnostics...</p>
        )}
      </div>
    );
  }

  return (
    <div className="mx-auto flex h-full max-w-4xl flex-col gap-4 overflow-y-auto px-8 py-6">
      <header className="flex items-center justify-between">
        <div>
          <h1 className="text-xl font-semibold">Advanced Diagnostics</h1>
          <p className="mt-1 text-sm text-brand-textMuted">
            Technical details about the local runtime. Omnira v{snap.app_version}.
          </p>
        </div>
        <button
          onClick={() => {
            void refresh();
            void checkImageRuntime();
          }}
          className="flex items-center gap-2 rounded-lg border border-brand-border px-3 py-1.5 text-xs hover:bg-brand-hover"
        >
          <RefreshCw size={13} />
          Refresh
        </button>
      </header>

      {refreshError && (
        <div role="alert">
          <p className="mb-2 text-sm">Showing the last successful snapshot. Refresh to try again.</p>
          <ErrorBanner error={refreshError} />
        </div>
      )}
      {error && <ErrorBanner error={error} onDismiss={() => setError(null)} />}

      <DiagnosticsRuntimePanel runtime={snap.runtime} models={models} onError={setError} />
      <DiagnosticsLocalApiPanel port={snap.runtime.port} state={snap.runtime.state} />
      <DiagnosticsImagePanel status={snap.image_runtime} />

      <section className="rounded-xl border border-brand-border bg-brand-card p-4">
        <h2 className="text-sm font-semibold">Support information</h2>
        <p className="mt-0.5 text-xs text-brand-textMuted">
          Paths and version details for troubleshooting. Everything stays on this
          computer unless you export a report yourself.
        </p>
        <dl className="mt-4 space-y-2 text-sm">
          <PathRow label="App version" value={snap.app_version} mono />
          <PathRow label="Omnira data" value={snap.data_dir} mono />
          <PathRow label="Settings" value={snap.config_path} mono />
          <PathRow label="Conversations database" value={snap.db_path} mono />
          <PathRow label="Generated images" value={snap.images_dir} mono />
          <PathRow label="Logs" value={snap.log_dir} mono />
        </dl>
      </section>

      {displayErrors.length > 0 && (
        <section className="rounded-xl border border-brand-border bg-brand-card p-4">
          <h2 className="mb-2 text-sm font-semibold">Recent runtime errors</h2>
          <ul className="space-y-2 select-text">
            {displayErrors.map((e, i) => (
              <li key={i} className="text-xs">
                <span className="font-mono text-accent-danger">{e.code}</span>{" "}
                <span className="text-brand-textMuted">{e.message}</span>
                {e.detail && (
                  <p className="mt-0.5 break-all font-mono text-[11px] text-brand-textMuted">{e.detail}</p>
                )}
              </li>
            ))}
          </ul>
        </section>
      )}

      <section className="flex min-h-56 shrink-0 grow flex-col rounded-xl border border-brand-border bg-brand-card p-4">
        <h2 className="mb-2 text-sm font-semibold">Recent local logs</h2>
        <p className="mb-2 text-xs text-zinc-600">
          Logs never contain your prompts or responses.
        </p>
        <pre tabIndex={0} aria-label="Recent local logs" className="min-h-32 max-h-80 flex-1 select-text overflow-auto rounded-lg bg-brand-deep p-3 font-mono text-[11px] leading-relaxed text-zinc-400">
          {snap.recent_log_lines.length
            ? snap.recent_log_lines.join("\n")
            : "No log entries yet."}
        </pre>
      </section>

      <section className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-brand-border bg-brand-card p-4">
        <div className="min-w-0 flex-1 basis-80">
          <h2 className="text-sm font-semibold">Export diagnostics</h2>
          <p className="mt-0.5 text-xs text-brand-textMuted">
            Saves a report you can attach to a bug report. Redacted by default.
          </p>
          <label className="mt-2 flex items-center gap-2 text-xs text-brand-textMuted">
            <input
              type="checkbox"
              checked={includePaths}
              disabled={exporting}
              onChange={(e) => setIncludePaths(e.target.checked)}
              className="accent-accent-primary"
            />
            Include full file paths (opt-in)
          </label>
          {exportedTo && (
            <p role="status" className="mt-2 select-text break-all font-mono text-[11px] text-accent-success">
              Saved: {exportedTo}
            </p>
          )}
        </div>
        <button
          onClick={() => void exportReport()}
          disabled={exporting}
          className="flex items-center gap-2 rounded-lg bg-accent-primary px-4 py-2 text-sm font-medium text-white hover:bg-accent-primary/90"
        >
          <Download size={15} />
          {exporting ? "Saving..." : "Export"}
        </button>
      </section>
    </div>
  );
}

function PathRow({
  label,
  value,
  mono,
}: {
  label: string;
  value: string;
  mono?: boolean;
}) {
  return (
    <div>
      <dt className="text-xs text-brand-textMuted">{label}</dt>
      <dd className={`mt-0.5 select-text break-all ${mono ? "font-mono text-xs text-zinc-500" : ""}`}>
        {value}
      </dd>
    </div>
  );
}
