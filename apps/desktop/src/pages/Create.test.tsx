import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { ErrorBanner } from "../components/ErrorBanner";
import { initialImageJobState } from "../lib/imageJob";
import {
  forImageSurface,
  type AppError,
  type ErrorCode,
  type ImageModelEntry,
} from "../lib/ipc";
import {
  buildImageGenerateRequest,
  canGenerateCreate,
  Create,
  imageArchitectureLabel,
  jobFailureToShow,
  SAMPLER_OPTIONS,
} from "./Create";

function model(overrides: Partial<ImageModelEntry> = {}): ImageModelEntry {
  return {
    id: "model-1",
    name: "Example",
    path: "C:\\Models\\example.safetensors",
    file_size_bytes: 2_159_330_000,
    format: "safetensors",
    architecture: "sd1",
    last_used_at: null,
    added_at: "2026-12-12T00:00:00.000Z",
    status: "ok",
    ...overrides,
  };
}

describe("Create", () => {
  it("renders plain-language copy with no runtime variant names", () => {
    const html = renderToStaticMarkup(<Create />);
    expect(html).toContain("Create");
    expect(html).toContain("Running locally");
    expect(html).toContain("Generate");
    expect(html).not.toMatch(/Vulkan|CUDA|\bCPU\b|\bGPU\b/i);
    expect(html).not.toContain("Development preview");
  });

  it("sets the time expectation before the first image", () => {
    const html = renderToStaticMarkup(<Create />);
    expect(html).toContain("from a few seconds to several minutes");
    expect(html).toContain("when other apps are using a lot of memory");
  });

  it("keeps sampler, steps, CFG, and seed inside collapsed Advanced options", () => {
    const html = renderToStaticMarkup(<Create />);
    const details = html.match(/<details[^>]*>.*?<\/details>/s)?.[0] ?? "";
    expect(details).toContain("Advanced options");
    expect(details).not.toMatch(/<details[^>]*\bopen\b/);
    const outside = html.replace(details, "");
    for (const label of ["Sampler", "Steps", "CFG scale", "Seed"]) {
      expect(details).toContain(label);
      expect(outside).not.toContain(label);
    }
    expect(outside).toContain("Width");
    expect(outside).toContain("Height");
  });

  it("labels architectures in plain language exhaustively", () => {
    expect(imageArchitectureLabel("sd1")).toBe("SD 1.x");
    expect(imageArchitectureLabel("sd2")).toBe("SD 2.x");
    expect(imageArchitectureLabel("sdxl")).toBe("SDXL");
  });

  it("builds the generate request with client job id and null optionals", () => {
    const request = buildImageGenerateRequest(
      {
        modelId: "model-1",
        prompt: "a lighthouse",
        negativePrompt: "   ",
        width: 1024,
        height: 1024,
        steps: 20,
        cfgScale: 7,
        seedText: "",
        sampler: "",
      },
      "job-1",
    );
    expect(request).toMatchObject({
      jobId: "job-1",
      modelId: "model-1",
      negativePrompt: null,
      width: 1024,
      height: 1024,
      seed: null,
      sampler: null,
    });

    const seeded = buildImageGenerateRequest(
      {
        modelId: "model-1",
        prompt: "a lighthouse",
        negativePrompt: "blurry",
        width: 512,
        height: 512,
        steps: 4,
        cfgScale: 1,
        seedText: "42",
        sampler: "euler_a",
      },
      "job-2",
    );
    expect(seeded.seed).toBe(42);
    expect(seeded.sampler).toBe("euler_a");
    expect(seeded.negativePrompt).toBe("blurry");
  });

  it("sampler options mirror the pinned supervisor allowlist", () => {
    expect(SAMPLER_OPTIONS).toContain("euler_a");
    expect(SAMPLER_OPTIONS).toContain("dpm++2m");
    expect(SAMPLER_OPTIONS.length).toBe(21);
    expect(SAMPLER_OPTIONS).not.toContain("not-a-sampler");
  });

  it("shows one message when a job failure and the engine status agree", () => {
    const error = (code: ErrorCode): AppError => ({
      code,
      message: code,
      suggested_action: "",
      detail: null,
    });
    const failed = {
      ...initialImageJobState(),
      status: "failed" as const,
      error: error("RuntimeMissing"),
    };
    expect(jobFailureToShow(failed, null)?.code).toBe("RuntimeMissing");
    expect(jobFailureToShow(failed, error("RuntimeMissing"))).toBeNull();
    expect(jobFailureToShow(failed, error("RuntimeFailedToStart"))?.code).toBe(
      "RuntimeMissing",
    );
    expect(jobFailureToShow(initialImageJobState(), null)).toBeNull();
  });

  it("disables Generate while a job is active or starting, and re-enables only when idle-valid", () => {
    const base = {
      model: model(),
      prompt: "a lighthouse",
      width: 512,
      height: 512,
      active: false,
      starting: false,
      runtimeReady: true,
    };
    expect(canGenerateCreate(base)).toBe(true);
    expect(canGenerateCreate({ ...base, active: true })).toBe(false);
    expect(canGenerateCreate({ ...base, starting: true })).toBe(false);
    expect(canGenerateCreate({ ...base, runtimeReady: false })).toBe(false);
    expect(canGenerateCreate({ ...base, prompt: "  " })).toBe(false);
    expect(canGenerateCreate({ ...base, model: null })).toBe(false);
    expect(
      canGenerateCreate({ ...base, model: model({ status: "missing" }) }),
    ).toBe(false);
    // Step 6 bounds: 72 is a multiple of 8 (supervisor floor) but not 64.
    expect(canGenerateCreate({ ...base, width: 72 })).toBe(false);
    expect(canGenerateCreate({ ...base, height: 2112 })).toBe(false);
    expect(
      canGenerateCreate({
        ...base,
        model: model({ architecture: "sdxl" }),
        width: 1024,
        height: 1024,
      }),
    ).toBe(true);
  });
});

describe("image-surface error copy (Step 7 Finding F3)", () => {
  // The shared (chat) friendly copy, as the Rust core words it today.
  const CHAT_COPY: Partial<Record<ErrorCode, readonly [string, string]>> = {
    RuntimeMissing: [
      "Omnira's chat engine is missing.",
      "Reinstall Omnira, or set a runtime path in Settings.",
    ],
    RuntimeFailedToStart: [
      "The chat engine could not start.",
      "Try again; if it keeps failing, check Advanced Diagnostics.",
    ],
    ModelFileMissing: [
      "This model's file has moved or been deleted.",
      "Locate the file again from the Models screen, or remove the entry.",
    ],
    ModelFormatInvalid: [
      "This file does not look like a valid GGUF model.",
      "Choose a different .gguf file.",
    ],
    InsufficientMemory: [
      "There is not enough memory to run this model.",
      "Close other apps or try a smaller model.",
    ],
    GenerationCancelled: [
      "Generation stopped.",
      "Your partial response has been kept.",
    ],
    GenerationFailed: [
      "The response could not be completed.",
      "Try sending your message again.",
    ],
  };

  it("never shows chat-engine or GGUF wording on the Create surface", () => {
    for (const [code, [message, suggested]] of Object.entries(CHAT_COPY)) {
      const error: AppError = {
        code: code as ErrorCode,
        message,
        suggested_action: suggested,
        detail: "prompt-free detail",
      };
      const surfaced = forImageSurface(error);
      const copy = `${surfaced.message} ${surfaced.suggested_action}`;
      expect(copy).not.toContain("chat engine");
      expect(copy).not.toContain("GGUF");
      expect(copy).not.toContain("sending your message");
      expect(copy).not.toContain("partial response");
      // Same closed-taxonomy code and detail; only the wording changes.
      expect(surfaced.code).toBe(error.code);
      expect(surfaced.detail).toBe("prompt-free detail");
    }
  });

  it("gives InsufficientMemory a useful action for both large-image causes", () => {
    const surfaced = forImageSurface({
      code: "InsufficientMemory",
      message: CHAT_COPY.InsufficientMemory![0],
      suggested_action: CHAT_COPY.InsufficientMemory![1],
      detail: null,
    });
    // A loaded chat model can be unloaded...
    expect(surfaced.suggested_action).toContain("unload the chat model");
    // ...and with none loaded, a smaller image size still helps.
    expect(surfaced.suggested_action).toContain("smaller image size");
  });

  it("suggests a smaller image when generation fails", () => {
    const surfaced = forImageSurface({
      code: "GenerationFailed",
      message: CHAT_COPY.GenerationFailed![0],
      suggested_action: CHAT_COPY.GenerationFailed![1],
      detail: null,
    });
    expect(surfaced.message).toBe("The image could not be created.");
    expect(surfaced.suggested_action).toBe(
      "Try again, or choose a smaller image size. If it keeps failing, check Advanced Diagnostics.",
    );
  });

  it("leaves unmapped codes and chat rendering untouched", () => {
    const output: AppError = {
      code: "OutputWriteFailed",
      message: "The image could not be saved.",
      suggested_action: "Check available disk space and try again.",
      detail: null,
    };
    expect(forImageSurface(output)).toBe(output);

    // The banner itself is surface-neutral: chat screens pass their
    // errors through unmapped and keep the chat wording verbatim.
    const chatError: AppError = {
      code: "GenerationFailed",
      message: CHAT_COPY.GenerationFailed![0],
      suggested_action: CHAT_COPY.GenerationFailed![1],
      detail: null,
    };
    const html = renderToStaticMarkup(<ErrorBanner error={chatError} />);
    expect(html).toContain("Try sending your message again.");
  });
});
