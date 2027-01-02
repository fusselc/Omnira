/**
 * In-memory mock backend, used automatically when the app runs outside Tauri
 * (plain `vite dev` in a browser). Exists for UI development and for
 * validating screens, first-run flow, empty states, and copy without a
 * runtime (roadmap Phase 2). Never active inside the packaged app.
 */
import type {
  AppError,
  Conversation,
  DiagnosticsSnapshot,
  ErrorCode,
  ImageEntry,
  ImageGenerateRequest,
  ImageJobEvent,
  ImageModelEntry,
  ImageRuntimeStatus,
  Message,
  ModelEntry,
  RuntimeStatus,
  Settings,
} from "./ipc";
import { validateImageDimensions } from "./imageBounds";

export const isMockMode =
  typeof window !== "undefined" &&
  !("__TAURI_INTERNALS__" in window);

let settings: Settings = {
  theme: "dark",
  chat_context_tokens: 8192,
  runtime_path_override: null,
  preferred_runtime_variant: null,
  preferred_image_runtime_variant: null,
  onboarding_complete: false,
  last_conversation_id: null,
};

const models: ModelEntry[] = [];
const conversations: Conversation[] = [];
const messages: Message[] = [];
let runtime: RuntimeStatus = {
  state: "stopped",
  engine_label: null,
  variant: null,
  cuda_available: false,
  accelerator_label: null,
  fallback_reason: null,
  model_id: null,
  port: null,
  context_size: null,
  last_error: null,
};

const now = () => new Date().toISOString();
const id = () => crypto.randomUUID();
const stoppedRuntime = (): RuntimeStatus => ({
  state: "stopped",
  engine_label: null,
  variant: null,
  cuda_available: false,
  accelerator_label: null,
  fallback_reason: null,
  model_id: null,
  port: null,
  context_size: null,
  last_error: null,
});

// -- Mock image provider (Phase 7 Step 5 plumbing) -------------------------

const imageModels: ImageModelEntry[] = [];
const mockImages: ImageEntry[] = [];
const imageRuntimeStatus: ImageRuntimeStatus = {
  storage_reconciled: true,
  available: true,
  variant: "cpu",
  fallback_reason: null,
  last_error: null,
};

type MockImageJobListener = (event: ImageJobEvent) => void;
const mockImageJobListeners = new Map<string, Set<MockImageJobListener>>();

/** Subscribe to mock `image-job:{jobId}` events (browser-dev mode). */
export function subscribeMockImageJob(
  jobId: string,
  listener: MockImageJobListener,
): () => void {
  let set = mockImageJobListeners.get(jobId);
  if (!set) {
    set = new Set();
    mockImageJobListeners.set(jobId, set);
  }
  set.add(listener);
  return () => {
    set?.delete(listener);
  };
}

function emitMockImageJob(jobId: string, event: ImageJobEvent): void {
  mockImageJobListeners.get(jobId)?.forEach((listener) => listener(event));
}

interface ActiveMockImageJob {
  jobId: string;
  modelId: string;
  timers: ReturnType<typeof setTimeout>[];
}

let activeMockImageJob: ActiveMockImageJob | null = null;

/** Every mock job id ever started this session (mirrors the Rust core:
 *  a finished id's stream already carried its terminal, so it stays
 *  burned and can never be reused, cancelled-into, or re-emitted on). */
const usedMockImageJobIds = new Set<string>();

const CANONICAL_UUID_RE =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

function mockAppError(code: ErrorCode, detail: string): AppError {
  return {
    code,
    message: "Something unexpected went wrong.",
    suggested_action: "Try again; details are in Advanced Diagnostics.",
    detail,
  };
}

function cancelMockImageJob(jobId: string): void {
  if (!activeMockImageJob || activeMockImageJob.jobId !== jobId) return;
  const job = activeMockImageJob;
  activeMockImageJob = null; // clear before emitting, mirroring the Rust guard
  job.timers.forEach((t) => clearTimeout(t));
  emitMockImageJob(job.jobId, { kind: "cancelled" });
}

// 1x1 transparent PNG for mock image_read responses.
const MOCK_PNG_DATA_URL =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8Xw8AAwMCAO+ip1sAAAAASUVORK5CYII=";

export async function mockInvoke(cmd: string, args?: Record<string, unknown>): Promise<unknown> {
  switch (cmd) {
    case "get_settings":
      return settings;
    case "save_settings":
      settings = args!.settings as Settings;
      return;
    case "set_last_conversation":
      settings = { ...settings, last_conversation_id: (args!.id as string) ?? null };
      return;

    case "list_models":
      return [...models];
    case "add_model": {
      const path = args!.path as string;
      const m: ModelEntry = {
        id: id(),
        name: path.split(/[\\/]/).pop()?.replace(/\.gguf$/, "") ?? "Model",
        path,
        file_size_bytes: 491_400_032,
        trained_context_length: 32768,
        last_used_at: null,
        added_at: now(),
        status: "ok",
      };
      models.unshift(m);
      return m;
    }
    case "remove_model": {
      const idx = models.findIndex((m) => m.id === args!.id);
      if (idx >= 0) models.splice(idx, 1);
      if (runtime.model_id === args!.id) runtime = stoppedRuntime();
      return;
    }
    case "rename_model": {
      const m = models.find((m) => m.id === args!.id);
      if (m) m.name = (args!.name as string).trim();
      return;
    }

    case "list_conversations":
      return [...conversations].sort((a, b) => b.updated_at.localeCompare(a.updated_at));
    case "create_conversation": {
      const c: Conversation = {
        id: id(),
        title: args!.title as string,
        model_id: (args!.modelId as string) ?? null,
        created_at: now(),
        updated_at: now(),
      };
      conversations.push(c);
      return c;
    }
    case "rename_conversation": {
      const c = conversations.find((c) => c.id === args!.id);
      if (c) c.title = args!.title as string;
      return;
    }
    case "set_conversation_model": {
      const c = conversations.find((c) => c.id === args!.id);
      if (c) c.model_id = args!.modelId as string;
      return;
    }
    case "delete_conversation": {
      const idx = conversations.findIndex((c) => c.id === args!.id);
      if (idx >= 0) conversations.splice(idx, 1);
      if (settings.last_conversation_id === args!.id) {
        settings = { ...settings, last_conversation_id: null };
      }
      return;
    }
    case "clear_conversations":
      conversations.length = 0;
      settings = { ...settings, last_conversation_id: null };
      messages.length = 0;
      return;

    case "list_messages":
      return messages.filter((m) => m.conversation_id === args!.conversationId);
    case "add_message": {
      const m: Message = {
        id: id(),
        conversation_id: args!.conversationId as string,
        role: args!.role as Message["role"],
        content: args!.content as string,
        status: args!.status as Message["status"],
        created_at: now(),
      };
      messages.push(m);
      const c = conversations.find((c) => c.id === m.conversation_id);
      if (c) c.updated_at = now();
      return m;
    }

    case "runtime_status":
      return runtime;
    case "start_runtime": {
      if (runtime.state === "ready" && runtime.model_id === args!.modelId) return runtime;
      const m = models.find((m) => m.id === args!.modelId);
      const trained = m?.trained_context_length;
      runtime = {
        state: "ready",
        engine_label: "llama.cpp",
        variant: "cpu",
        cuda_available: false,
        accelerator_label: "CPU",
        fallback_reason:
          "Vulkan unavailable: mock preview — GPU acceleration could not start in browser dev mode",
        model_id: args!.modelId as string,
        port: 12345,
        context_size: Math.min(settings.chat_context_tokens, trained && trained > 0 ? trained : 8192),
        last_error: null,
      };
      if (m) m.last_used_at = now();
      return runtime;
    }
    case "stop_runtime":
      runtime = stoppedRuntime();
      return runtime;
    case "chat_endpoint": {
      const size = runtime.context_size ?? 8192;
      return {
        base_url: "http://127.0.0.1:12345",
        api_key: "mock",
        context_chars_budget: (size - Math.floor(size / 4)) * 3,
      };
    }

    case "diagnostics_snapshot": {
      const snap: DiagnosticsSnapshot = {
        app_version: "0.1.0-mock",
        runtime,
        data_dir: "C:\\Users\\you\\AppData\\Local\\Omnira",
        config_path: "C:\\Users\\you\\AppData\\Local\\Omnira\\config\\settings.json",
        db_path: "C:\\Users\\you\\AppData\\Local\\Omnira\\data\\omnira.db",
        log_dir: "C:\\Users\\you\\AppData\\Local\\Omnira\\logs",
        recent_log_lines: [
          "2026-07-01 12:00:00.000 [INFO] app.start 0.1.0",
          "2026-07-01 12:00:05.132 [INFO] runtime.spawn variant=Vulkan attempt=1 port=12345",
          "2026-07-01 12:00:06.010 [INFO] runtime.spawn variant=Cpu attempt=1 port=12345",
          "2026-07-01 12:00:09.410 [INFO] runtime.ready variant=Cpu port=12345",
        ],
        recent_errors: [],
      };
      return snap;
    }
    case "diagnostics_export":
      return "C:\\Users\\you\\AppData\\Local\\Omnira\\diagnostics\\omnira-diagnostics-mock.json";

    case "image_runtime_status":
      return imageRuntimeStatus;
    case "list_image_models":
      return [...imageModels];
    case "add_image_model": {
      const path = args!.path as string;
      const lowerPath = path.toLowerCase();
      const entry: ImageModelEntry = {
        id: id(),
        name: path.split(/[\\/]/).pop()?.replace(/\.(safetensors|gguf)$/i, "") ?? "Image model",
        path,
        file_size_bytes: 2_159_330_000,
        format: lowerPath.endsWith(".gguf") ? "gguf" : "safetensors",
        // Mock inference by filename so dev testing can exercise each
        // architecture's Step 6 bounds/defaults without real files.
        architecture:
          lowerPath.includes("sdxl") ||
          lowerPath.includes("sd_xl") ||
          lowerPath.includes("sd-xl")
            ? "sdxl"
            : lowerPath.includes("sd2") || lowerPath.includes("sd_2")
              ? "sd2"
              : "sd1",
        last_used_at: null,
        added_at: now(),
        status: "ok",
      };
      imageModels.unshift(entry);
      return entry;
    }
    case "remove_image_model": {
      // Cancels an active job using this model; images are kept.
      const activeJob = activeMockImageJob;
      if (activeJob && activeJob.modelId === args!.id) {
        cancelMockImageJob(activeJob.jobId);
      }
      const idx = imageModels.findIndex((m) => m.id === args!.id);
      if (idx >= 0) imageModels.splice(idx, 1);
      return;
    }
    case "rename_image_model": {
      const m = imageModels.find((m) => m.id === args!.id);
      if (m) m.name = (args!.name as string).trim();
      return;
    }
    case "image_generate": {
      const request = args!.request as ImageGenerateRequest;
      // Mirror the Rust core's pre-claim gates: canonical string form
      // (uppercase/braced/hyphenless forms reject even though a UUID
      // parser might accept them), then session-used and existing-image
      // collisions, then the one-active-job rule. All reject before any
      // timer/event exists.
      if (request.jobId !== undefined && !CANONICAL_UUID_RE.test(request.jobId)) {
        throw mockAppError("GenerationFailed", "invalid image job id");
      }
      if (
        request.jobId !== undefined &&
        (usedMockImageJobIds.has(request.jobId) ||
          mockImages.some((i) => i.id === request.jobId))
      ) {
        throw mockAppError("GenerationFailed", "image job id already in use");
      }
      if (activeMockImageJob) {
        throw mockAppError(
          "GenerationFailed",
          "an image job is already active",
        );
      }
      const model = imageModels.find((m) => m.id === request.modelId);
      if (!model) {
        throw mockAppError("ModelFileMissing", "unknown image model id");
      }
      // Step 6 per-architecture bounds mirror (prompt-free detail).
      const dimensionError = validateImageDimensions(
        model.architecture,
        request.width,
        request.height,
      );
      if (dimensionError) {
        throw mockAppError("GenerationFailed", dimensionError);
      }
      const jobId = request.jobId ?? id();
      usedMockImageJobIds.add(jobId);
      const job: ActiveMockImageJob = { jobId, modelId: request.modelId, timers: [] };
      activeMockImageJob = job;
      const after = (ms: number, fn: () => void) => {
        job.timers.push(setTimeout(fn, ms));
      };
      after(0, () => emitMockImageJob(jobId, { kind: "queued" }));
      after(10, () => emitMockImageJob(jobId, { kind: "loading" }));
      after(20, () => emitMockImageJob(jobId, { kind: "progress", step: 1, total: 2 }));
      after(30, () => emitMockImageJob(jobId, { kind: "progress", step: 2, total: 2 }));
      after(40, () => {
        if (activeMockImageJob !== job) return;
        const imageId = id();
        mockImages.unshift({
          id: imageId,
          model_id: request.modelId,
          prompt: request.prompt,
          negative_prompt: request.negativePrompt ?? null,
          width: request.width,
          height: request.height,
          steps: request.steps,
          cfg_scale: request.cfgScale,
          seed: request.seed ?? 42,
          sampler: request.sampler ?? "default",
          runtime_variant: "cpu",
          file_name: `${imageId}.png`,
          file_size_bytes: 1234,
          duration_ms: 40,
          created_at: now(),
          status: "ok",
        });
        model.last_used_at = now();
        activeMockImageJob = null; // clear before emitting terminal
        emitMockImageJob(jobId, { kind: "completed", image_id: imageId });
      });
      return jobId;
    }
    case "image_cancel":
      cancelMockImageJob(args!.jobId as string);
      return;
    case "list_images":
      return [...mockImages];
    case "image_read": {
      const image = mockImages.find((i) => i.id === args!.id);
      if (!image) {
        throw mockAppError("ModelFileMissing", "unknown image id");
      }
      if (image.status === "missing") {
        throw mockAppError("ModelFileMissing", "image file is missing");
      }
      return MOCK_PNG_DATA_URL;
    }
    case "delete_image": {
      const idx = mockImages.findIndex((i) => i.id === args!.id);
      if (idx >= 0) mockImages.splice(idx, 1);
      return;
    }
    case "clear_images":
      if (activeMockImageJob) {
        throw mockAppError(
          "GenerationFailed",
          "clearing images is blocked while an image job is active",
        );
      }
      mockImages.length = 0;
      return;

    default:
      throw new Error(`mock backend: unknown command ${cmd}`);
  }
}

/** Canned streamed response for browser-mode chat validation. */
export function mockStream(
  onChunk: (delta: string) => void,
  onDone: () => void,
): () => void {
  const text =
    "This is a **mock response** streamed by the in-browser backend. " +
    "In the packaged app, this text is generated locally by your model.";
  const words = text.split(" ");
  let i = 0;
  const t = setInterval(() => {
    if (i >= words.length) {
      clearInterval(t);
      onDone();
      return;
    }
    onChunk(words[i] + " ");
    i++;
  }, 60);
  return () => {
    clearInterval(t);
    onDone();
  };
}
