/**
 * Friendly display helpers for Advanced Diagnostics (UI-only).
 * Maps existing RuntimeStatus / ModelEntry fields to scannable copy.
 */
import type {
  ImageRuntimeStatus,
  ModelEntry,
  RuntimeState,
  RuntimeVariant,
} from "./ipc";

export interface RuntimeStateSummary {
  label: string;
  dotClass: string;
}

export interface VariantBadge {
  label: string;
  tone: "cuda" | "vulkan" | "cpu" | "none";
}

export interface FallbackExplanation {
  title: string;
  body: string;
  technicalDetail: string;
}

export interface LocalApiRow {
  label: string;
  value: string;
}

export interface ResolvedLoadedModel {
  name: string;
  path: string;
  status: ModelEntry["status"];
}

export function runtimeStateSummary(state: RuntimeState): RuntimeStateSummary {
  switch (state) {
    case "ready":
      return { label: "Engine ready", dotClass: "bg-accent-success" };
    case "starting":
      return { label: "Starting local engine…", dotClass: "bg-accent-warning animate-pulse" };
    case "error":
      return { label: "Engine problem", dotClass: "bg-accent-danger" };
    case "stopped":
    default:
      return { label: "No model running", dotClass: "bg-zinc-600" };
  }
}

export function variantBadge(
  variant: RuntimeVariant | null,
  acceleratorLabel: string | null,
): VariantBadge {
  switch (variant) {
    case "cuda":
      return { label: "CUDA runtime", tone: "cuda" };
    case "vulkan":
      return { label: "Vulkan runtime", tone: "vulkan" };
    case "cpu":
      return { label: "CPU mode", tone: "cpu" };
    case null:
      break;
    default: {
      const _exhaustive: never = variant;
      return _exhaustive;
    }
  }
  if (acceleratorLabel) {
    const tone = toneFromAcceleratorLabel(acceleratorLabel);
    // Older core builds may report a GPU label without verifying offload.
    if (tone === "cuda" || tone === "vulkan") {
      return { label: tone === "cuda" ? "CUDA runtime" : "Vulkan runtime", tone };
    }
    return { label: acceleratorLabel, tone };
  }
  return { label: "Not running", tone: "none" };
}

/** Image engine badge: the working variant, or why there is none. */
export function imageVariantBadge(status: ImageRuntimeStatus): VariantBadge {
  const { variant } = status;
  switch (variant) {
    case "vulkan":
      return { label: "GPU acceleration (Vulkan)", tone: "vulkan" };
    case "cpu":
      return { label: "CPU mode", tone: "cpu" };
    case null:
      return {
        label: status.last_error ? "Unavailable" : "Not checked yet",
        tone: "none",
      };
    default: {
      const _exhaustive: never = variant;
      return _exhaustive;
    }
  }
}

/** Infer badge tone from a core accelerator_label when variant is missing. */
function toneFromAcceleratorLabel(acceleratorLabel: string): VariantBadge["tone"] {
  const lower = acceleratorLabel.toLowerCase();
  if (lower.includes("cpu")) {
    return "cpu";
  }
  if (lower.includes("cuda")) {
    return "cuda";
  }
  if (lower.includes("vulkan")) {
    return "vulkan";
  }
  return "none";
}

/**
 * Mirrors `runtime::variant_selection_order`. Used by Diagnostics tests; the
 * Rust core is authoritative at spawn time. `cudaAvailable` is the core's
 * CUDA gate: binary on disk and an NVIDIA GPU detected.
 */
export function variantSelectionOrder(
  preferred: RuntimeVariant | null,
  cudaAvailable: boolean,
): RuntimeVariant[] {
  const gpu: RuntimeVariant[] = cudaAvailable
    ? ["cuda", "vulkan"]
    : ["vulkan"];
  if (preferred === "cpu") {
    return ["cpu", ...gpu];
  }
  return [...gpu, "cpu"];
}

/** The core marks a CPU start that never attempted a GPU variant with this prefix. */
export const GPU_SKIPPED_PREFIX = "GPU variants skipped:";

export function fallbackExplanation(fallbackReason: string): FallbackExplanation {
  if (fallbackReason.startsWith(GPU_SKIPPED_PREFIX)) {
    return {
      title: "Using CPU mode (remembered from an earlier launch)",
      body:
        "Omnira started on CPU because that is what worked last time; GPU acceleration was not attempted. Use the button below to try GPU acceleration on the next model load.",
      technicalDetail: fallbackReason,
    };
  }
  return {
    title: "Using CPU mode",
    body:
      "Omnira tried GPU acceleration first. It switched to CPU so chat can still run locally on this computer. The engine's startup output is in the detail below.",
    technicalDetail: fallbackReason,
  };
}

/** Whether Omnira will keep skipping Vulkan on future loads. */
export function prefersCpuFromEarlierLaunch(
  preferredVariant: RuntimeVariant | null,
): boolean {
  return preferredVariant === "cpu";
}

export interface GpuRetryAction {
  label: string;
  description: string;
}

/**
 * Recovery action for a recorded working-variant preference that is sitting
 * below the best available GPU variant. Clearing the preference back to
 * automatic re-runs the full CUDA → Vulkan → CPU selection on the next
 * model load. `cudaAvailable` is the core's gate (CUDA binary present and
 * an NVIDIA GPU detected), reported on the runtime status.
 */
export function gpuRetryAction(
  preferredVariant: RuntimeVariant | null,
  cudaAvailable: boolean,
): GpuRetryAction | null {
  switch (preferredVariant) {
    case "cpu":
      return {
        label: "Try GPU acceleration again",
        description:
          "Omnira remembers that CPU worked and starts with it. Retry GPU acceleration the next time a model is loaded.",
      };
    case "vulkan":
      return cudaAvailable
        ? {
            label: "Try CUDA again",
            description:
              "Omnira is running on Vulkan, which was recorded after CUDA failed to start. Retry CUDA the next time a model is loaded.",
          }
        : null;
    case "cuda":
      return null;
    case null:
      return null;
    default: {
      const _exhaustive: never = preferredVariant;
      return _exhaustive;
    }
  }
}

export function engineSummary(
  engineLabel: string | null,
  state: RuntimeState,
): string {
  if (!engineLabel) return "None loaded";
  return state === "starting" ? `${engineLabel} (starting)` : engineLabel;
}

export function localApiSummary(
  port: number | null,
  state: RuntimeState,
): LocalApiRow[] {
  const active = state === "ready" || state === "starting";
  const binding =
    port != null && active
      ? `127.0.0.1:${port}`
      : "Not bound (start a model to open the local API)";

  return [
    { label: "Binding", value: binding },
    {
      label: "Network access",
      value: "Loopback only — other devices on your network cannot reach this engine",
    },
    {
      label: "Authentication",
      value: "Session key required for each chat request (never stored on disk or shown here)",
    },
  ];
}

export function resolveLoadedModel(
  modelId: string | null,
  models: ModelEntry[],
): ResolvedLoadedModel | null {
  if (!modelId) return null;
  const match = models.find((m) => m.id === modelId);
  if (!match) return null;
  return { name: match.name, path: match.path, status: match.status };
}

export function variantBadgeClass(tone: VariantBadge["tone"]): string {
  switch (tone) {
    case "cuda":
      return "bg-accent-primary/15 text-accent-primary";
    case "vulkan":
      return "bg-accent-primary/15 text-accent-primary";
    case "cpu":
      return "bg-accent-warning/15 text-accent-warning";
    case "none":
      return "bg-brand-hover text-brand-textMuted";
    default: {
      const _exhaustive: never = tone;
      return _exhaustive;
    }
  }
}
