import { useState } from "react";
import { ipc as desktop, toAppError, type AppError, type Settings } from "../lib/ipc";
import { BrandMark } from "./BrandMark";
import { ErrorBanner } from "./ErrorBanner";

// Share a single settings read between StrictMode's startup effects. Never
// substitute defaults on failure: that could overwrite a user's saved config.
export function useStartup() {
  const [error, setError] = useState<AppError | null>(null);
  const [ipc] = useState(() => {
    let pending: Promise<Settings | null> | null = null;
    return {
      runtimeStatus: () => desktop.runtimeStatus(),
      getSettings() {
        if (pending) return pending;
        setError(null);
        pending = desktop.getSettings()
          .catch((reason) => {
            setError(toAppError(reason));
            return null;
          })
          .finally(() => { pending = null; });
        return pending;
      },
    };
  });
  return { ipc, error };
}

export function Startup({ error, retry }: { error: AppError | null; retry: () => void }) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-4 bg-brand-deep">
      <BrandMark size="lg" />
      {error ? (
        <div role="alert" className="max-w-md space-y-4">
          <ErrorBanner error={error} />
          <button className="rounded-lg border border-brand-border px-4 py-2 text-sm"
            onClick={retry}>
            Retry loading settings
          </button>
        </div>
      ) : <p role="status" className="text-sm text-brand-textMuted">Opening Omnira...</p>}
    </div>
  );
}
