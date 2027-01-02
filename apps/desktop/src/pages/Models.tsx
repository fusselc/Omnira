import { useEffect, useRef, useState } from "react";
import { FilePlus, Play, Trash2, AlertTriangle, Pencil } from "lucide-react";
import { pickGgufFile } from "../lib/dialog";
import {
  ipc,
  toAppError,
  type AppError,
  type ModelEntry,
  type RuntimeStatus,
} from "../lib/ipc";
import { acquire, release } from "../lib/singleFlight";
import { ErrorBanner } from "../components/ErrorBanner";
import { UnloadRuntimeButton } from "../components/UnloadRuntimeButton";
import { formatBytes, formatWhen } from "../lib/format";
import { beforeModelStop, registryChanged, useModelRegistry } from "../lib/modelSession";

export function Models({
  runtime,
  refreshRuntime,
}: {
  runtime: RuntimeStatus;
  refreshRuntime: () => Promise<void>;
}) {
  const { models, pending, failure, reload } = useModelRegistry();
  const [error, setError] = useState<AppError | null>(null);
  const [busy, setBusy] = useState(false);
  const [loadingId, setLoadingId] = useState<string | null>(null);
  const startLockRef = useRef(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editName, setEditName] = useState("");

  useEffect(() => {
    void reload();
  }, [reload]);

  const addModel = async () => {
    setError(null);
    try {
      const selected = await pickGgufFile();
      if (!selected) return;
      await ipc.addModel(selected);
      registryChanged();
    } catch (e) {
      setError(toAppError(e));
    }
  };

  const useModel = async (id: string) => {
    if (!acquire(startLockRef)) return;
    setError(null);
    setBusy(true);
    setLoadingId(id);
    try {
      if (runtime.state === "ready" && id !== runtime.model_id) beforeModelStop();
      await ipc.startRuntime(id);
    } catch (e) {
      setError(toAppError(e));
    } finally {
      registryChanged();
      release(startLockRef);
      setBusy(false);
      setLoadingId(null);
      await refreshRuntime();
    }
  };

  const removeModel = async (id: string) => {
    if (!acquire(startLockRef)) return;
    setBusy(true);
    setError(null);
    try {
      // The core unloads the engine if this model is the one running.
      if (runtime.model_id === id) beforeModelStop();
      await ipc.removeModel(id);
    } catch (e) {
      setError(toAppError(e));
    } finally {
      registryChanged();
      await refreshRuntime();
      release(startLockRef);
      setBusy(false);
    }
  };

  const startRename = (model: ModelEntry, e: React.MouseEvent | React.KeyboardEvent) => {
    e.stopPropagation();
    if (busy) return;
    setEditingId(model.id);
    setEditName(model.name);
  };

  const cancelRename = () => {
    setEditingId(null);
    setEditName("");
  };

  const saveRename = async (id: string) => {
    const trimmed = editName.trim();
    if (!trimmed) {
      cancelRename();
      return;
    }
    const original = models.find((m) => m.id === id)?.name;
    if (trimmed === original) {
      cancelRename();
      return;
    }
    try {
      await ipc.renameModel(id, trimmed);
      registryChanged();
      cancelRename();
    } catch (e) {
      setError(toAppError(e));
    }
  };

  return (
    <div className="mx-auto flex h-full max-w-4xl flex-col gap-4 overflow-y-auto px-8 py-6">
      <header className="flex items-center justify-between gap-4">
        <div>
          <h1 className="text-xl font-semibold">Models</h1>
          <p className="mt-1 text-sm text-brand-textMuted">
            Omnira uses model files you already have, right where they are. Your
            files are never copied or moved.
          </p>
        </div>
        <button
          onClick={() => void addModel()}
          className="flex shrink-0 items-center gap-2 rounded-lg bg-accent-primary px-4 py-2 text-sm font-medium text-white hover:bg-accent-primary/90"
        >
          <FilePlus size={16} />
          Add model
        </button>
      </header>

      {error && <ErrorBanner error={error} onDismiss={() => setError(null)} />}

      {failure ? (
        <div>
          <ErrorBanner error={failure} />
          <button className="mt-2 text-sm underline" onClick={() => void reload()}>
            Retry loading models
          </button>
        </div>
      ) : pending && models.length === 0 ? (
        <p role="status">Checking local models...</p>
      ) : models.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 rounded-2xl border border-dashed border-brand-border py-16 text-center">
          <h2 className="text-lg font-medium">No models added yet</h2>
          <p className="max-w-md text-sm text-brand-textMuted">
            Add a .gguf model file from your computer to start chatting. Omnira
            does not download models. If you already have a GGUF file on disk,
            choose it here — the file stays where it is.
          </p>
          <button
            onClick={() => void addModel()}
            className="mt-2 flex items-center gap-2 rounded-lg bg-accent-primary px-4 py-2 text-sm font-medium text-white hover:bg-accent-primary/90"
          >
            <FilePlus size={16} />
            Choose a .gguf file
          </button>
        </div>
      ) : (
        <ul className="flex flex-col gap-3">
          {models.map((m) => {
            const active = runtime.model_id === m.id && runtime.state === "ready";
            const starting =
              loadingId === m.id ||
              (runtime.state === "starting" && runtime.model_id === m.id);
            return (
              <li
                key={m.id}
                className="flex flex-wrap items-center gap-4 rounded-xl border border-brand-border bg-brand-card px-5 py-4"
                onKeyDown={(e) => {
                  if (e.key === "F2" && editingId !== m.id) startRename(m, e);
                }}
              >
                <div className="min-w-0 flex-1 basis-52">
                  <div className="flex items-center gap-2">
                    {editingId === m.id ? (
                      <input
                        autoFocus
                        value={editName}
                        onChange={(e) => setEditName(e.target.value)}
                        onBlur={() => void saveRename(m.id)}
                        onKeyDown={(e) => {
                          e.stopPropagation();
                          if (e.key === "Enter") {
                            e.preventDefault();
                            void saveRename(m.id);
                          } else if (e.key === "Escape") {
                            e.preventDefault();
                            cancelRename();
                          }
                        }}
                        className="min-w-0 flex-1 rounded border border-brand-border bg-brand-deep px-2 py-1 text-sm font-medium outline-none focus:border-accent-primary"
                        aria-label="Model display name"
                      />
                    ) : (
                      <h3
                        className="truncate font-medium"
                        onDoubleClick={(e) => startRename(m, e)}
                        title="Double-click or press F2 to rename"
                      >
                        {m.name}
                      </h3>
                    )}
                    {active && (
                      <span
                        className="rounded-full bg-accent-success/15 px-2 py-0.5 text-[11px] text-accent-success"
                        title={
                          runtime.engine_label
                            ? `Engine: ${runtime.engine_label}`
                            : undefined
                        }
                      >
                        In use{runtime.engine_label ? ` · ${runtime.engine_label}` : ""}
                      </span>
                    )}
                    {starting && (
                      <span className="rounded-full bg-accent-warning/15 px-2 py-0.5 text-[11px] text-accent-warning">
                        Loading...
                      </span>
                    )}
                    {m.status !== "ok" && (
                      <span className="flex items-center gap-1 rounded-full bg-accent-warning/15 px-2 py-0.5 text-[11px] text-accent-warning">
                        <AlertTriangle size={11} />
                        {m.status === "missing" ? "File missing" : "Invalid file"}
                      </span>
                    )}
                  </div>
                  <p className="mt-0.5 truncate text-xs text-zinc-600" title={m.path}>
                    {m.path}
                  </p>
                  <p className="mt-1 text-xs text-brand-textMuted">
                    {formatBytes(m.file_size_bytes)} - Last used {formatWhen(m.last_used_at)}
                  </p>
                  {m.status === "invalid" && (
                    <p className="mt-1 text-xs text-accent-warning">
                      This file does not look like a valid GGUF model. Choose a different .gguf file.
                    </p>
                  )}
                  {m.status === "missing" && (
                    <p className="mt-1 text-xs text-accent-warning">
                      This file has moved or been deleted. Put it back, or remove
                      this entry.
                    </p>
                  )}
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  {editingId !== m.id && (
                    <button
                      onClick={(e) => startRename(m, e)}
                      disabled={busy}
                      className="rounded-lg border border-brand-border p-2 text-brand-textMuted hover:bg-brand-hover hover:text-zinc-100 disabled:opacity-40"
                      title="Rename display name (file path unchanged)"
                      aria-label="Rename model"
                    >
                      <Pencil size={13} />
                    </button>
                  )}
                  {!active && <button
                    onClick={() => void useModel(m.id)}
                    disabled={pending || m.status !== "ok" || busy || starting || runtime.state === "starting"}
                    className="flex items-center gap-1.5 rounded-lg border border-brand-border px-3 py-1.5 text-xs hover:bg-brand-hover disabled:opacity-40"
                  >
                    <Play size={13} />
                    Use
                  </button>}
                  {(active || starting) && (
                    <UnloadRuntimeButton
                      runtime={starting ? { ...runtime, state: "starting" } : runtime}
                      refreshRuntime={refreshRuntime}
                      onBeforeStop={beforeModelStop}
                      onError={setError}
                    />
                  )}
                  <button
                    onClick={() => void removeModel(m.id)}
                    disabled={busy || pending || starting}
                    aria-label={"Remove " + m.name + " from Omnira"}
                    className="rounded-lg border border-brand-border p-2 text-brand-textMuted hover:bg-brand-hover hover:text-accent-danger"
                    title="Remove from Omnira (your file is not deleted)"
                  >
                    <Trash2 size={13} />
                  </button>
                </div>
              </li>
            );
          })}
        </ul>
      )}

      <p className="pb-2 text-center text-xs text-zinc-600">
        Removing a model from Omnira only removes it from this list. Your model
        file stays exactly where it is. Renaming changes the display name only.
      </p>
    </div>
  );
}
