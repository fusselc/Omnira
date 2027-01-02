import { describe, expect, it } from "vitest";
import {
  engineSummary,
  fallbackExplanation,
  gpuRetryAction,
  imageVariantBadge,
  prefersCpuFromEarlierLaunch,
  variantBadge,
  variantSelectionOrder,
  GPU_SKIPPED_PREFIX,
} from "./diagnosticsDisplay";

describe("fallbackExplanation", () => {
  it("explains a real Vulkan failure and keeps the engine detail", () => {
    const reason = "Vulkan unavailable: llama-server exited during startup: exit code: 1; stderr: ggml_vulkan: No devices found";
    const explanation = fallbackExplanation(reason);
    expect(explanation.title).toBe("Using CPU mode");
    expect(explanation.technicalDetail).toBe(reason);
  });

  it("explains a CUDA failure that fell through Vulkan to CPU", () => {
    const reason = "Cuda unavailable: llama-server exited during startup: exit code: 1";
    const explanation = fallbackExplanation(reason);
    expect(explanation.title).toBe("Using CPU mode");
    expect(explanation.technicalDetail).toBe(reason);
  });

  it("distinguishes a remembered CPU preference from a failed GPU attempt", () => {
    const reason = `${GPU_SKIPPED_PREFIX} CPU was recorded as the working runtime on an earlier launch.`;
    const explanation = fallbackExplanation(reason);
    expect(explanation.title).toContain("remembered");
    expect(explanation.body).toContain("was not attempted");
    expect(explanation.technicalDetail).toBe(reason);
  });
});

describe("engine display", () => {
  it("names the engine while starting and running, and nothing when idle", () => {
    expect(engineSummary(null, "stopped")).toBe("None loaded");
    expect(engineSummary("llama.cpp", "starting")).toBe("llama.cpp (starting)");
    expect(engineSummary("llama.cpp", "ready")).toBe("llama.cpp");
  });

  it("labels the accelerator honestly", () => {
    expect(variantBadge("cuda", "GPU (CUDA)")).toEqual({
      label: "CUDA runtime",
      tone: "cuda",
    });
    expect(variantBadge("vulkan", "GPU (Vulkan)").label).toBe("Vulkan runtime");
    expect(variantBadge("cpu", "CPU").label).toBe("CPU mode");
    expect(variantBadge(null, null).label).toBe("Not running");
  });

  it("does not treat every non-CPU accelerator label as Vulkan", () => {
    expect(variantBadge(null, "GPU (CUDA)")).toEqual({ label: "CUDA runtime", tone: "cuda" });
    expect(variantBadge(null, "GPU (Vulkan)")).toEqual({ label: "Vulkan runtime", tone: "vulkan" });
    expect(variantBadge(null, "CPU").tone).toBe("cpu");
    expect(variantBadge(null, "Unknown accelerator").tone).toBe("none");
  });

  it("only offers the GPU retry when CPU is the remembered preference", () => {
    expect(prefersCpuFromEarlierLaunch("cpu")).toBe(true);
    expect(prefersCpuFromEarlierLaunch("vulkan")).toBe(false);
    expect(prefersCpuFromEarlierLaunch("cuda")).toBe(false);
    expect(prefersCpuFromEarlierLaunch(null)).toBe(false);
  });
});

describe("gpuRetryAction", () => {
  it("offers a GPU retry for a remembered CPU preference", () => {
    expect(gpuRetryAction("cpu", true)?.label).toBe("Try GPU acceleration again");
    expect(gpuRetryAction("cpu", false)?.label).toBe("Try GPU acceleration again");
  });

  it("offers a CUDA retry when Vulkan is remembered but CUDA is available", () => {
    // CUDA failed and Vulkan became the recorded working variant: the user
    // must be able to clear the preference so CUDA is retried automatically.
    expect(gpuRetryAction("vulkan", true)?.label).toBe("Try CUDA again");
  });

  it("offers nothing extra when Vulkan is remembered and CUDA is unavailable", () => {
    expect(gpuRetryAction("vulkan", false)).toBeNull();
  });

  it("offers nothing when CUDA is already the working variant or nothing is recorded", () => {
    expect(gpuRetryAction("cuda", true)).toBeNull();
    expect(gpuRetryAction(null, true)).toBeNull();
    expect(gpuRetryAction(null, false)).toBeNull();
  });
});

describe("variantSelectionOrder", () => {
  it("uses CUDA → Vulkan → CPU when CUDA is available (binary + NVIDIA GPU)", () => {
    expect(variantSelectionOrder(null, true)).toEqual(["cuda", "vulkan", "cpu"]);
    expect(variantSelectionOrder("vulkan", true)).toEqual(["cuda", "vulkan", "cpu"]);
  });

  it("keeps Vulkan → CPU when CUDA is unavailable", () => {
    expect(variantSelectionOrder(null, false)).toEqual(["vulkan", "cpu"]);
    expect(variantSelectionOrder("cuda", false)).toEqual(["vulkan", "cpu"]);
  });

  it("starts on CPU when that is preferred, then retries higher-priority GPUs after clear", () => {
    expect(variantSelectionOrder("cpu", true)).toEqual(["cpu", "cuda", "vulkan"]);
    expect(variantSelectionOrder("cpu", false)).toEqual(["cpu", "vulkan"]);
    expect(variantSelectionOrder(null, true)[0]).toBe("cuda");
  });
});

describe("imageVariantBadge", () => {
  const unchecked = {
    storage_reconciled: true,
    available: false,
    variant: null,
    fallback_reason: null,
    last_error: null,
  };

  it("names the selected image runtime without claiming GPU offload", () => {
    const working = { ...unchecked, available: true };
    expect(imageVariantBadge({ ...working, variant: "vulkan" })).toEqual({
      label: "Vulkan runtime",
      tone: "vulkan",
    });
    expect(imageVariantBadge({ ...working, variant: "cpu" })).toEqual({
      label: "CPU mode",
      tone: "cpu",
    });
  });

  it("tells an unchecked image engine apart from an unavailable one", () => {
    expect(imageVariantBadge(unchecked)).toEqual({
      label: "Not checked yet",
      tone: "none",
    });
    expect(
      imageVariantBadge({
        ...unchecked,
        last_error: {
          code: "RuntimeMissing",
          message: "The image engine is missing.",
          suggested_action: "Reinstall Omnira.",
          detail: null,
        },
      }),
    ).toEqual({ label: "Unavailable", tone: "none" });
  });
});
