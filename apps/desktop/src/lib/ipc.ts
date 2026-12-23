/**
 * Typed IPC contract with the Rust core. Mirrors src-tauri/src/types.rs and
 * src-tauri/src/errors.rs one-to-one. All non-chat functionality goes through
 * these commands; chat streaming goes through lib/chat.ts.
 */
import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import { isMockMode, mockInvoke } from "./mock";

/** Dispatch to the real Rust core, or the in-memory mock outside Tauri. */
function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (isMockMode) return mockInvoke(cmd, args) as Promise<T>;
  return tauriInvoke<T>(cmd, args);
}

// ---------------------------------------------------------------------------
// Error taxonomy (docs/chat-provider.md section 6)
// ---------------------------------------------------------------------------

export type ErrorCode =
  | "RuntimeMissing"
  | "RuntimeFailedToStart"
  | "ModelFileMissing"
  | "ModelFormatInvalid"
  | "ImageModelUnsupported"
  | "ModelLoadFailed"
  | "InsufficientMemory"
  | "GenerationCancelled"
  | "GenerationFailed"
  | "OutputWriteFailed"
  | "BackendUnavailable"
  | "UnauthorizedLocalRequest"
  | "UnknownRuntimeError";

export interface AppError {
  code: ErrorCode;
  message: string;
  suggested_action: string;
  detail: string | null;
}

export function isAppError(e: unknown): e is AppError {
  return (
    typeof e === "object" &&
    e !== null &&
    "code" in e &&
    "message" in e &&
    "suggested_action" in e
  );
}

/**
 * Image-surface copy mirror (docs/design-principles.md section 3): the
 * Rust core already words image-path errors for the Create surface
 * (`AppError::new_for_image` in errors.rs); this map re-applies the same
 * wording by code at the Create render site, keyed by the existing
 * taxonomy code, so browser mock-mode errors (which carry generic copy)
 * read identically. Codes not listed keep the error unchanged, and the
 * chat surface never calls this helper.
 */
const IMAGE_SURFACE_COPY: Partial<Record<ErrorCode, readonly [string, string]>> = {
  RuntimeMissing: ["The image engine is missing.", "Reinstall Omnira."],
  RuntimeFailedToStart: [
    "The image engine could not start.",
    "Try again; if it keeps failing, check Advanced Diagnostics.",
  ],
  ModelFileMissing: [
    "This model's file has moved or been deleted.",
    "Move the file back to its original location, or remove the entry.",
  ],
  ModelFormatInvalid: [
    "This file does not look like a valid image model.",
    "Choose a .safetensors or .gguf image model file.",
  ],
  InsufficientMemory: [
    "There is not enough memory to create this image.",
    "Close other apps, unload the chat model if it is running, or try a smaller image size.",
  ],
  GenerationCancelled: ["Image generation stopped.", "No image was saved."],
  GenerationFailed: [
    "The image could not be created.",
    "Try again, or choose a smaller image size. If it keeps failing, check Advanced Diagnostics.",
  ],
};

/** Reword an error's friendly copy for the image (Create) surface. */
export function forImageSurface(error: AppError): AppError {
  const copy = IMAGE_SURFACE_COPY[error.code];
  if (!copy) return error;
  return { ...error, message: copy[0], suggested_action: copy[1] };
}

/** Normalize any thrown value into an AppError (streaming module ownership,
 *  docs/architecture.md section 8). */
export function toAppError(e: unknown): AppError {
  if (isAppError(e)) return e;
  return {
    code: "UnknownRuntimeError",
    message: "Something unexpected went wrong.",
    suggested_action: "Try again; details are in Advanced Diagnostics.",
    detail: e instanceof Error ? e.message : String(e),
  };
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

export type ModelStatus = "ok" | "missing" | "invalid";

export interface ModelEntry {
  id: string;
  name: string;
  path: string;
  file_size_bytes: number;
  trained_context_length: number | null;
  last_used_at: string | null;
  added_at: string;
  status: ModelStatus;
}

export interface Conversation {
  id: string;
  title: string;
  model_id: string | null;
  created_at: string;
  updated_at: string;
}

export type MessageRole = "user" | "assistant";
export type MessageStatus = "complete" | "interrupted";

export interface Message {
  id: string;
  conversation_id: string;
  role: MessageRole;
  content: string;
  status: MessageStatus;
  created_at: string;
}

export type RuntimeVariant = "cuda" | "vulkan" | "cpu";
export type RuntimeState = "stopped" | "starting" | "ready" | "error";

export interface RuntimeStatus {
  state: RuntimeState;
  /** Engine name ("llama.cpp") while starting or running; null when idle. */
  engine_label: string | null;
  variant: RuntimeVariant | null;
  /** Core CUDA gate for the loaded runtime (binary present + NVIDIA GPU). */
  cuda_available: boolean;
  accelerator_label: string | null;
  fallback_reason: string | null;
  /** Registry id while starting or ready; null when idle. */
  model_id: string | null;
  port: number | null;
  context_size: number | null;
  last_error: AppError | null;
}

export interface ChatEndpoint {
  base_url: string;
  api_key: string;
  context_chars_budget: number;
}

export type ImageRuntimeVariant = "vulkan" | "cpu";

// -- Image provider (docs/image-provider.md section 9) ---------------------

export type ImageModelFormat = "safetensors" | "gguf";
export type ImageArchitecture = "sd1" | "sd2" | "sdxl";
export type ImageModelStatus = "ok" | "missing" | "invalid" | "unsupported";

export interface ImageModelEntry {
  id: string;
  name: string;
  path: string;
  file_size_bytes: number;
  format: ImageModelFormat;
  architecture: ImageArchitecture;
  last_used_at: string | null;
  added_at: string;
  status: ImageModelStatus;
}

export type ImageStatus = "ok" | "missing";

export interface ImageEntry {
  id: string;
  model_id: string | null;
  prompt: string;
  negative_prompt: string | null;
  width: number;
  height: number;
  steps: number;
  cfg_scale: number;
  seed: number;
  sampler: string;
  runtime_variant: string;
  file_name: string;
  file_size_bytes: number;
  duration_ms: number;
  created_at: string;
  status: ImageStatus;
}

/** The only image surface that names a variant (Advanced Diagnostics). */
export interface ImageRuntimeStatus {
  /** False only when startup image-storage reconciliation failed. */
  storage_reconciled: boolean;
  available: boolean;
  variant: ImageRuntimeVariant | null;
  fallback_reason: string | null;
  last_error: AppError | null;
}

/**
 * One `image_generate` request (camelCase per the Rust serde contract).
 * `jobId` is optional: supplying a UUID lets the caller subscribe to
 * `image-job:{jobId}` before invoking (the chat-stream pattern); otherwise
 * the core assigns one and returns it.
 */
export interface ImageGenerateRequest {
  jobId?: string;
  modelId: string;
  prompt: string;
  negativePrompt?: string | null;
  width: number;
  height: number;
  steps: number;
  cfgScale: number;
  seed?: number | null;
  sampler?: string | null;
}

/** Discriminated union on `kind` for `image-job:{job_id}` events. */
export type ImageJobEvent =
  | { kind: "queued" }
  | { kind: "loading" }
  | { kind: "progress"; step: number; total: number }
  | { kind: "completed"; image_id: string }
  | { kind: "cancelled" }
  | { kind: "failed"; error: AppError };

export interface Settings {
  theme: string;
  runtime_path_override: string | null;
  preferred_runtime_variant: RuntimeVariant | null;
  preferred_image_runtime_variant: ImageRuntimeVariant | null;
  onboarding_complete: boolean;
  last_conversation_id: string | null;
}

export interface DiagnosticsSnapshot {
  app_version: string;
  runtime: RuntimeStatus;
  data_dir: string;
  config_path: string;
  db_path: string;
  images_dir: string;
  log_dir: string;
  /** Last known image runtime state; reading a snapshot never probes. */
  image_runtime: ImageRuntimeStatus;
  recent_log_lines: string[];
  recent_errors: AppError[];
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

export const ipc = {
  // Settings
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  setLastConversation: (id: string | null) =>
    invoke<void>("set_last_conversation", { id }),

  // Models
  listModels: () => invoke<ModelEntry[]>("list_models"),
  addModel: (path: string) => invoke<ModelEntry>("add_model", { path }),
  removeModel: (id: string) => invoke<void>("remove_model", { id }),
  renameModel: (id: string, name: string) =>
    invoke<void>("rename_model", { id, name }),

  // Conversations
  listConversations: () => invoke<Conversation[]>("list_conversations"),
  createConversation: (title: string, modelId: string | null) =>
    invoke<Conversation>("create_conversation", { title, modelId }),
  renameConversation: (id: string, title: string) =>
    invoke<void>("rename_conversation", { id, title }),
  setConversationModel: (id: string, modelId: string) =>
    invoke<void>("set_conversation_model", { id, modelId }),
  deleteConversation: (id: string) => invoke<void>("delete_conversation", { id }),
  clearConversations: () => invoke<void>("clear_conversations"),

  // Messages (stream-boundary persistence contract)
  listMessages: (conversationId: string) =>
    invoke<Message[]>("list_messages", { conversationId }),
  addMessage: (
    conversationId: string,
    role: MessageRole,
    content: string,
    status: MessageStatus,
  ) => invoke<Message>("add_message", { conversationId, role, content, status }),

  // Runtime
  runtimeStatus: () => invoke<RuntimeStatus>("runtime_status"),
  chatEndpoint: () => invoke<ChatEndpoint>("chat_endpoint"),
  startRuntime: (modelId: string) =>
    invoke<RuntimeStatus>("start_runtime", { modelId }),
  stopRuntime: () => invoke<RuntimeStatus>("stop_runtime"),

  // Chat proxy fallback path
  chatStream: (streamId: string, messages: { role: string; content: string }[]) =>
    invoke<void>("chat_stream", { streamId, messages }),
  chatCancel: (streamId: string) => invoke<void>("chat_cancel", { streamId }),
  chatAbandonStream: (streamId: string) =>
    invoke<void>("chat_abandon_stream", { streamId }),

  // Diagnostics
  diagnosticsSnapshot: () => invoke<DiagnosticsSnapshot>("diagnostics_snapshot"),
  diagnosticsExport: (includePaths: boolean) =>
    invoke<string>("diagnostics_export", { includePaths }),

  // Images (Create; Advanced Diagnostics reads only imageRuntimeStatus)
  imageRuntimeStatus: () => invoke<ImageRuntimeStatus>("image_runtime_status"),
  listImageModels: () => invoke<ImageModelEntry[]>("list_image_models"),
  addImageModel: (path: string) =>
    invoke<ImageModelEntry>("add_image_model", { path }),
  removeImageModel: (id: string) =>
    invoke<void>("remove_image_model", { id }),
  renameImageModel: (id: string, name: string) =>
    invoke<void>("rename_image_model", { id, name }),
  imageGenerate: (request: ImageGenerateRequest) =>
    invoke<string>("image_generate", { request }),
  imageCancel: (jobId: string) => invoke<void>("image_cancel", { jobId }),
  listImages: () => invoke<ImageEntry[]>("list_images"),
  imageRead: (id: string) => invoke<string>("image_read", { id }),
  deleteImage: (id: string) => invoke<void>("delete_image", { id }),
  clearImages: () => invoke<void>("clear_images"),
};
