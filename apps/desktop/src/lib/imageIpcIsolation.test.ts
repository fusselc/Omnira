import { describe, expect, it } from "vitest";

/**
 * Step 5 isolation proof: the image IPC plumbing exists in ipc.ts, mock.ts,
 * and imageJob.ts only. No existing screen/component (or any other source
 * file) may reference the new commands — the hidden dev-only Create route
 * arrives in Step 6. Sources are read via Vite raw imports so the test
 * stays deterministic inside the existing (browser-typed) toolchain.
 */
const SOURCES = import.meta.glob<string>(
  ["/src/**/*.ts", "/src/**/*.tsx", "!/src/**/*.test.ts", "!/src/**/*.test.tsx"],
  { query: "?raw", import: "default", eager: true },
);

const PLUMBING_SUFFIXES = ["lib/ipc.ts", "lib/mock.ts", "lib/imageJob.ts"];

const FORBIDDEN_NEEDLES = [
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

describe("image IPC isolation (Step 5: nothing visible calls the commands)", () => {
  it("only the plumbing files reference the new commands", () => {
    const entries = Object.entries(SOURCES).filter(
      ([path]) => !PLUMBING_SUFFIXES.some((s) => path.endsWith(s)),
    );
    expect(entries.length).toBeGreaterThan(0);
    const offenders: string[] = [];
    for (const [path, text] of entries) {
      for (const needle of FORBIDDEN_NEEDLES) {
        if (text.includes(needle)) {
          offenders.push(`${path} contains ${needle}`);
        }
      }
    }
    expect(offenders).toEqual([]);
  });

  it("the plumbing files really do expose the commands", () => {
    const ipcEntry = Object.entries(SOURCES).find(([p]) =>
      p.endsWith("lib/ipc.ts"),
    );
    expect(ipcEntry).toBeDefined();
    const ipc = ipcEntry![1];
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
