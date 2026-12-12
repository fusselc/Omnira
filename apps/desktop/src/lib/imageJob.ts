/**
 * Image job event plumbing (Phase 7 Step 5): the `image-job:{job_id}`
 * listener and an exhaustive job-event reducer. No screen imports this
 * yet (the hidden dev-only Create route lands in Step 6).
 */
import { listen } from "@tauri-apps/api/event";
import type { AppError, ImageJobEvent } from "./ipc";
import { isMockMode, subscribeMockImageJob } from "./mock";

export type ImageJobStatus =
  | "idle"
  | "queued"
  | "loading"
  | "running"
  | "completed"
  | "cancelled"
  | "failed";

export interface ImageJobUiState {
  status: ImageJobStatus;
  step: number;
  total: number;
  imageId: string | null;
  error: AppError | null;
}

export function initialImageJobState(): ImageJobUiState {
  return { status: "idle", step: 0, total: 0, imageId: null, error: null };
}

/** Fold one `image-job:{job_id}` event into UI state (exhaustive on kind). */
export function reduceImageJobEvent(
  state: ImageJobUiState,
  event: ImageJobEvent,
): ImageJobUiState {
  switch (event.kind) {
    case "queued":
      return { ...state, status: "queued" };
    case "loading":
      return { ...state, status: "loading" };
    case "progress":
      return {
        ...state,
        status: "running",
        step: event.step,
        total: event.total,
      };
    case "completed":
      return { ...state, status: "completed", imageId: event.image_id };
    case "cancelled":
      return { ...state, status: "cancelled" };
    case "failed":
      return { ...state, status: "failed", error: event.error };
    default: {
      const unreachable: never = event;
      throw new Error(`unknown image job event: ${JSON.stringify(unreachable)}`);
    }
  }
}

export type UnlistenImageJob = () => void;

/**
 * Subscribe to `image-job:{jobId}` events. In mock (browser-dev) mode this
 * subscribes to the mock backend's emitter instead of Tauri events.
 */
export async function listenImageJob(
  jobId: string,
  onEvent: (event: ImageJobEvent) => void,
): Promise<UnlistenImageJob> {
  if (isMockMode) {
    return subscribeMockImageJob(jobId, onEvent);
  }
  const unlisten = await listen<ImageJobEvent>(`image-job:${jobId}`, (e) => {
    onEvent(e.payload);
  });
  return () => unlisten();
}
