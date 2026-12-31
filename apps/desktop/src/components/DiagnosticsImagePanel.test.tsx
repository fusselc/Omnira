import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ImageRuntimeStatus } from "../lib/ipc";
import { DiagnosticsImagePanel } from "./DiagnosticsImagePanel";

const base: ImageRuntimeStatus = {
  storage_reconciled: true,
  available: true,
  variant: "cpu",
  fallback_reason: null,
  last_error: null,
};
const render = (overrides: Partial<ImageRuntimeStatus>) =>
  renderToStaticMarkup(<DiagnosticsImagePanel status={{ ...base, ...overrides }} />);

describe("DiagnosticsImagePanel", () => {
  it("names the engine and the variant", () => {
    const html = render({});
    expect(html).toContain("stable-diffusion.cpp (sd-cli)");
    expect(html).toContain("CPU mode");
    expect(html).not.toContain("Vulkan");
  });

  it("distinguishes a Vulkan runtime from measured GPU use", () => {
    const html = render({ variant: "vulkan" });
    expect(html).toContain("Selected runtime");
    expect(html).toContain("Vulkan runtime");
    expect(html).not.toContain("GPU acceleration");
    expect(html).toContain("not measured GPU usage");
    expect(html).toContain("can run on the CPU");
  });

  it("shows the last error with its detail", () => {
    const html = render({
      available: false,
      variant: null,
      last_error: {
        code: "RuntimeMissing",
        message: "The image engine is missing.",
        suggested_action: "Reinstall Omnira.",
        detail: "no sd-vulkan sd-cli.exe found",
      },
    });
    expect(html).toContain("Unavailable");
    expect(html).toContain("RuntimeMissing");
    expect(html).toContain("no sd-vulkan sd-cli.exe found");
  });
});
