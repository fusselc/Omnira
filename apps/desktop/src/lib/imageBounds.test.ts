import { describe, expect, it } from "vitest";
import type { ImageArchitecture } from "./ipc";
import {
  defaultImageDimension,
  IMAGE_DIMENSION_BOUNDS,
  validateImageDimensions,
} from "./imageBounds";

const ARCHS: ImageArchitecture[] = ["sd1", "sd2", "sdxl"];

describe("Step 6 per-architecture dimension bounds (section 4)", () => {
  it("documents defaults 512 for SD 1.x/2.x and 1024 for SDXL, multiples of 64 in 64..=2048", () => {
    expect(defaultImageDimension("sd1")).toBe(512);
    expect(defaultImageDimension("sd2")).toBe(512);
    expect(defaultImageDimension("sdxl")).toBe(1024);
    for (const arch of ARCHS) {
      expect(IMAGE_DIMENSION_BOUNDS[arch]).toMatchObject({
        minDimension: 64,
        maxDimension: 2048,
        dimensionMultiple: 64,
      });
    }
  });

  it("accepts boundary values (min, default, max) on both axes for every architecture", () => {
    for (const arch of ARCHS) {
      for (const ok of [64, defaultImageDimension(arch), 2048]) {
        expect(validateImageDimensions(arch, ok, ok)).toBeNull();
      }
    }
  });

  it("rejects out-of-range and non-multiple-of-64 values per axis, naming the field", () => {
    for (const arch of ARCHS) {
      for (const [w, h, field] of [
        [0, 512, "width"],
        [512, 0, "height"],
        [63, 512, "width"],
        [512, 63, "height"],
        [72, 512, "width"],
        [512, 72, "height"],
        [2112, 512, "width"],
        [512, 2112, "height"],
      ] as const) {
        const detail = validateImageDimensions(arch, w, h);
        expect(detail, `${arch} ${w}x${h}`).not.toBeNull();
        expect(detail).toContain(field);
        expect(detail).toContain(arch);
      }
    }
  });

  it("rejects non-integer dimensions", () => {
    expect(validateImageDimensions("sd1", 512.5, 512)).toContain("width");
    expect(validateImageDimensions("sdxl", 1024, Number.NaN)).toContain("height");
  });
});
