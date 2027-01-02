import { useCallback, useEffect, useRef, useState } from "react";
import { ipc, toAppError, type ModelEntry, type RuntimeStatus, type AppError } from "./ipc";

// Signals carry no model details. Rust is the source of truth, even when an
// operation finishes after the screen that initiated it has unmounted.
const changes = new EventTarget();
export const registryChanged = () => changes.dispatchEvent(new Event("registry"));
export const beforeModelStop = () => changes.dispatchEvent(new Event("stop"));

export function onModelStop(cancel: () => void) {
  changes.addEventListener("stop", cancel);
  return () => changes.removeEventListener("stop", cancel);
}

export function useModelRegistry() {
  const [models, setModels] = useState<ModelEntry[]>([]);
  const [pending, setPending] = useState(true);
  const [failure, setFailure] = useState<AppError | null>(null);
  const read = useRef(0);

  const reload = useCallback(async () => {
    const request = ++read.current;
    setPending(true);
    setFailure(null);
    try {
      const entries = await ipc.listModels();
      if (request === read.current) setModels(entries);
    } catch (e) {
      if (request === read.current) {
        setModels([]);
        setFailure(toAppError(e));
      }
    } finally {
      if (request === read.current) setPending(false);
    }
  }, []);

  useEffect(() => {
    changes.addEventListener("registry", reload);
    return () => {
      ++read.current;
      changes.removeEventListener("registry", reload);
    };
  }, [reload]);
  return { models, pending, failure, reload };
}

export function useRuntimeStatus(stopped: RuntimeStatus) {
  const [runtime, setRuntime] = useState(stopped);
  const read = useRef(0);
  const refreshRuntime = useCallback(async () => {
    const request = ++read.current;
    try {
      const status = await ipc.runtimeStatus();
      if (request === read.current) setRuntime(status);
    } catch (e) {
      if (request === read.current) {
        setRuntime({ ...stopped, state: "error", last_error: toAppError(e) });
      }
    }
  }, [stopped]);
  return { runtime, refreshRuntime };
}
