// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as dialog from "../lib/dialog";
import * as jobs from "../lib/imageJob";
import { ipc, type ImageEntry } from "../lib/ipc";
import { Create } from "./Create";

const entry = (id: string): ImageEntry => ({
  id, model_id: null, prompt: "private saved text", negative_prompt: null,
  width: 512, height: 512, steps: 20, cfg_scale: 7, seed: 1, sampler: "euler",
  runtime_variant: "vulkan", file_name: id + ".png", file_size_bytes: 10,
  duration_ms: 30, created_at: "2026-01-01T12:00:00Z", status: "ok",
});
const url = (id: string) => "data:image/png;base64," + btoa(id);
const preview = () => document.querySelector("section > img")?.getAttribute("src");
const button = (name: string, n = 0) => Array.from(document.querySelectorAll("button"))
  .filter((b) => (b.getAttribute("aria-label") ?? b.textContent) === name)[n];
const click = (name: string, n = 0) => act(async () => button(name, n).click());
const render = () => act(async () => root.render(<Create />));
let root: Root;
let images: ImageEntry[];

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  document.body.replaceChildren(document.createElement("div"));
  root = createRoot(document.body.firstElementChild!);
  images = [entry("older"), entry("other")];
  vi.spyOn(ipc, "listImages").mockImplementation(async () => [...images]);
  vi.spyOn(ipc, "imageRead").mockImplementation(async (id) => url(id));
  vi.spyOn(ipc, "deleteImage").mockImplementation(async (id) => {
    images = images.filter((image) => image.id !== id);
  });
  vi.spyOn(ipc, "clearImages").mockImplementation(async () => { images = []; });
});

afterEach(async () => {
  await act(async () => root.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  for (const model of await ipc.listImageModels()) await ipc.removeImageModel(model.id);
});

async function completeJob() {
  let emit!: Parameters<typeof jobs.listenImageJob>[1];
  vi.spyOn(jobs, "listenImageJob").mockImplementation(async (_, listener) => {
    emit = listener;
    return () => {};
  });
  vi.spyOn(ipc, "imageGenerate").mockResolvedValue("latest");
  await click("Add image model");
  const field = document.querySelector("textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, "A tree");
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click("Generate");
  images.unshift(entry("latest"));
  await act(async () => emit({ kind: "completed", image_id: "latest" }));
}

it("clears the selected older preview on deletion even if a refresh fails", async () => {
  await render();
  await click("View image");
  expect(preview()).toBe(url("older"));
  vi.mocked(ipc.listImages).mockRejectedValueOnce(new Error("read failure"));
  await click("Delete image");
  expect(preview()).toBeUndefined();
  expect(button("View image", 1)).toBeUndefined();
  expect(button("Retry gallery")).toBeTruthy();
  expect(document.body.textContent).not.toMatch(/private saved text|vulkan|read failure/);
});

it("does not clear a different selection when the last job's image is deleted", async () => {
  await render();
  await completeJob();
  expect(preview()).toBe(url("latest"));
  await click("View image", 1);
  await click("Delete image");
  expect(preview()).toBe(url("older"));
});

it.each(["select", "clear", "delete"])("ignores a late completion read after %s", async (action) => {
  await render();
  let resolve!: (url: string) => void;
  vi.mocked(ipc.imageRead).mockImplementationOnce(() => new Promise((r) => { resolve = r; }));
  await completeJob();
  if (action === "select") await click("View image");
  if (action === "clear") {
    await click("Clear all images");
    await click("Click again to confirm");
  }
  if (action === "delete") await click("Delete image");
  await act(async () => resolve(url("latest")));
  expect(preview()).toBe(action === "select" ? url("older") : undefined);
  if (action === "clear") expect(button("View image")).toBeUndefined();
});

it("keeps failed thumbnails listed with a retry distinct from a missing file", async () => {
  images[1].status = "missing";
  vi.mocked(ipc.imageRead).mockRejectedValueOnce(new Error("CUDA detail"));
  await render();
  expect(document.body.textContent).toContain("File missing");
  expect(document.body.textContent).not.toMatch(/Loading\.\.\.|CUDA/);
  await click("Retry preview");
  await click("View image");
  expect(preview()).toBe(url("older"));
});

it("normalizes a rejected picker and permits another attempt", async () => {
  vi.spyOn(dialog, "pickImageModelFile").mockRejectedValueOnce(new Error("CUDA detail"));
  await render();
  await click("Add image model");
  expect(document.body.textContent).toContain("Something unexpected went wrong");
  expect(document.body.textContent).not.toContain("CUDA");
  await click("Add image model");
  expect(document.querySelector('input[type="radio"]:checked')).toBeTruthy();
});

it("distinguishes an unavailable gallery from an empty one and can retry", async () => {
  vi.mocked(ipc.listImages).mockRejectedValueOnce(new Error("read failure"));
  await render();
  expect(document.body.textContent).not.toContain("No images yet");
  await click("Retry gallery");
  expect(button("View image")).toBeTruthy();
  expect(button("Retry gallery")).toBeUndefined();
});

it("drops a slow list after clear, lets Escape disarm, and prevents duplicate clears", async () => {
  await render();
  let finishRead!: (images: ImageEntry[]) => void;
  vi.mocked(ipc.listImages).mockImplementationOnce(() => new Promise((r) => { finishRead = r; }));
  await click("Delete image");
  expect(document.body.textContent).toContain("Loading gallery");
  await click("Clear all images");
  await act(async () => {
    button("Click again to confirm").dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  expect(ipc.clearImages).not.toHaveBeenCalled();
  let finishClear!: () => void;
  vi.mocked(ipc.clearImages).mockImplementationOnce(() => new Promise((r) => { finishClear = r; }));
  await click("Clear all images");
  await click("Click again to confirm");
  expect(button("Clearing...").disabled).toBe(true);
  await act(async () => finishClear());
  await act(async () => finishRead([entry("other")]));
  expect(button("View image")).toBeUndefined();
  expect(document.body.textContent).toContain("No images yet");
});

it("keeps a newer radio selection when removing the previous image model", async () => {
  await ipc.addImageModel("one.safetensors");
  await ipc.addImageModel("two.safetensors");
  await render();
  let finish!: () => void;
  const remove = ipc.removeImageModel;
  vi.spyOn(ipc, "removeImageModel").mockImplementationOnce(async (id) => {
    await new Promise<void>((r) => { finish = r; });
    await remove(id);
  });
  await click("Remove image model");
  const radios = () => document.querySelectorAll<HTMLInputElement>('input[type="radio"]');
  await act(async () => radios()[1].click());
  await act(async () => finish());
  expect(radios()).toHaveLength(1);
  expect(radios()[0].checked).toBe(true);
});
