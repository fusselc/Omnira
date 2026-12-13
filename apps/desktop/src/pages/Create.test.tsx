import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ImageModelEntry } from "../lib/ipc";
import {
  buildImageGenerateRequest,
  canGenerateCreate,
  Create,
  imageArchitectureLabel,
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

describe("Create (hidden dev-only route)", () => {
  it("renders plain-language copy with no runtime variant names", () => {
    const html = renderToStaticMarkup(<Create />);
    expect(html).toContain("Create");
    expect(html).toContain("Running locally");
    expect(html).toContain("Generate");
    expect(html).not.toMatch(/Vulkan|CUDA/);
    // The variant must not leak through mock status either (it is
    // never rendered by this screen).
    expect(html).not.toContain("GPU accelerated");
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
