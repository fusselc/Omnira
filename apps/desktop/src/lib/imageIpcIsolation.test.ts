import { describe, expect, it } from "vitest";

/**
 * Image IPC isolation: Create is the only screen that generates, reads, or
 * deletes images. Advanced Diagnostics may read the image runtime status and
 * nothing else; Chat, Models, Settings, and every other source file may not
 * touch the image commands at all. Sources are read via Vite raw imports so
 * the test stays deterministic inside the existing (browser-typed) toolchain.
 */
const SOURCES = import.meta.glob<string>(
  ["/src/**/*.ts", "/src/**/*.tsx", "!/src/**/*.test.ts", "!/src/**/*.test.tsx"],
  { query: "?raw", import: "default", eager: true },
);

const IMAGE_SOURCES = [
  "lib/ipc.ts",
  "lib/mock.ts",
  "lib/imageJob.ts",
  "lib/imageBounds.ts",
  "pages/Create.tsx",
];

const IMAGE_NEEDLES = [
  // Command strings (snake_case wire names).
  "image_runtime_status",
  "list_image_models",
  "add_image_model",
  "remove_image_model",
  "rename_image_model",
  "image_generate",
  "image_cancel",
  "list_images",
  "image_read",
  "delete_image",
  "clear_images",
  // Typed wrapper names.
  "imageRuntimeStatus",
  "listImageModels",
  "addImageModel",
  "removeImageModel",
  "renameImageModel",
  "imageGenerate",
  "imageCancel",
  "listImages",
  "imageRead",
  "deleteImage",
  "clearImages",
  "listenImageJob",
];

const ALLOWED: Record<string, readonly string[]> = {
  "pages/Diagnostics.tsx": ["imageRuntimeStatus"],
};

function sourceEnding(suffix: string): string {
  const entry = Object.entries(SOURCES).find(([p]) => p.endsWith(suffix));
  expect(entry, suffix).toBeDefined();
  return entry![1];
}

describe("image IPC isolation", () => {
  it("only Create uses the image commands, plus status in Diagnostics", () => {
    const entries = Object.entries(SOURCES).filter(
      ([path]) => !IMAGE_SOURCES.some((s) => path.endsWith(s)),
    );
    for (const screen of ["Chat", "Models", "Settings", "Diagnostics"]) {
      expect(entries.some(([p]) => p.endsWith(`pages/${screen}.tsx`))).toBe(true);
    }
    const offenders: string[] = [];
    for (const [path, text] of entries) {
      const allowed =
        Object.entries(ALLOWED).find(([s]) => path.endsWith(s))?.[1] ?? [];
      for (const needle of IMAGE_NEEDLES) {
        if (text.includes(needle) && !allowed.includes(needle)) {
          offenders.push(`${path} contains ${needle}`);
        }
      }
    }
    expect(offenders).toEqual([]);
  });

  it("the plumbing files really do expose the commands", () => {
    const ipc = sourceEnding("lib/ipc.ts");
    for (const needle of [
      "image_runtime_status",
      "image_generate",
      "image_cancel",
      "list_images",
      "image_read",
      "clear_images",
    ]) {
      expect(ipc).toContain(needle);
    }
  });
});

describe("release and copy boundaries", () => {
  it("no screen is gated to development builds", () => {
    const gated = Object.entries(SOURCES)
      .filter(([, text]) => text.includes("import.meta.env.DEV"))
      .map(([path]) => path);
    expect(gated).toEqual([]);
  });

  it("only Advanced Diagnostics renders the accelerator label", () => {
    // ipc.ts declares the field; mock.ts and App.tsx only fill it in.
    const mayMention = [
      "lib/ipc.ts",
      "lib/mock.ts",
      "lib/diagnosticsDisplay.ts",
      "src/App.tsx",
      "components/DiagnosticsRuntimePanel.tsx",
    ];
    const offenders = Object.entries(SOURCES)
      .filter(([path]) => !mayMention.some((s) => path.endsWith(s)))
      .filter(([, text]) => text.includes("accelerator_label"))
      .map(([path]) => path);
    expect(offenders).toEqual([]);
  });
});
