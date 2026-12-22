/**
 * Step 6 per-architecture dimension bounds, mirrored from the Rust core
 * (`image_jobs.rs::architecture_dimension_bounds` in
 * docs/image-provider.md section 4): multiples of 64 within the general
 * 64..=2048 range, defaults 512 (SD 1.x/2.x) and 1024 (SDXL). No narrower
 * per-architecture numeric range is documented, so none is invented here.
 */
import type { ImageArchitecture } from "./ipc";

export interface ArchitectureDimensionBounds {
  minDimension: number;
  maxDimension: number;
  dimensionMultiple: number;
  defaultDimension: number;
}

export const IMAGE_DIMENSION_BOUNDS: Record<
  ImageArchitecture,
  ArchitectureDimensionBounds
> = {
  sd1: {
    minDimension: 64,
    maxDimension: 2048,
    dimensionMultiple: 64,
    defaultDimension: 512,
  },
  sd2: {
    minDimension: 64,
    maxDimension: 2048,
    dimensionMultiple: 64,
    defaultDimension: 512,
  },
  sdxl: {
    minDimension: 64,
    maxDimension: 2048,
    dimensionMultiple: 64,
    defaultDimension: 1024,
  },
};

export function imageDimensionBounds(
  architecture: ImageArchitecture,
): ArchitectureDimensionBounds {
  return IMAGE_DIMENSION_BOUNDS[architecture];
}

export function defaultImageDimension(architecture: ImageArchitecture): number {
  return IMAGE_DIMENSION_BOUNDS[architecture].defaultDimension;
}

/**
 * Prompt-free validation detail mirroring the Rust core's wording, or
 * null when both dimensions are in bounds for the architecture.
 */
export function validateImageDimensions(
  architecture: ImageArchitecture,
  width: number,
  height: number,
): string | null {
  const bounds = IMAGE_DIMENSION_BOUNDS[architecture];
  for (const [name, value] of [
    ["width", width],
    ["height", height],
  ] as const) {
    if (
      !Number.isInteger(value) ||
      value < bounds.minDimension ||
      value > bounds.maxDimension
    ) {
      return `invalid generate request: ${name}=${value} outside ${bounds.minDimension}..=${bounds.maxDimension} for architecture ${architecture}`;
    }
    if (value % bounds.dimensionMultiple !== 0) {
      return `invalid generate request: ${name}=${value} is not a multiple of ${bounds.dimensionMultiple} for architecture ${architecture}`;
    }
  }
  return null;
}
