// @vitest-environment jsdom
import { act, StrictMode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import App from "../App";
import { ipc } from "../lib/ipc";
import * as dialog from "../lib/dialog";

let root: Root;
const render = () => act(async () => root.render(<App />));
const button = (label: string) => Array.from(document.querySelectorAll("button"))
  .find((b) => b.textContent === label)!;
const click = (label: string) => act(async () => button(label).click());
const path = () => document.querySelector<HTMLInputElement>('input[type="text"]')!;
const typePath = (text: string) => act(async () => {
  path().focus();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(path(), text);
  path().dispatchEvent(new Event("input", { bubbles: true }));
});

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  document.body.replaceChildren(document.createElement("div"));
  root = createRoot(document.body.firstElementChild!);
  await ipc.saveSettings({
    ...await ipc.getSettings(), onboarding_complete: true, theme: "dark", runtime_path_override: null,
  });
});
afterEach(async () => {
  await act(async () => root.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  for (const entry of await ipc.listModels()) await ipc.removeModel(entry.id);
});

it("retries a failed startup read instead of trapping the user at the splash screen", async () => {
  const read = vi.spyOn(ipc, "getSettings").mockRejectedValueOnce(new Error("CUDA internal detail"));
  await act(async () => root.render(<StrictMode><App /></StrictMode>));
  expect(read).toHaveBeenCalledTimes(1);
  expect(document.body.textContent).not.toContain("CUDA");
  await click("Retry loading settings");
  expect(button("Settings")).toBeTruthy();
});

it("keeps internal spaces while editing, saves once on Enter and cancels on Escape", async () => {
  await render();
  await click("Settings");
  const save = vi.spyOn(ipc, "saveSettings");
  await typePath("C:/Program ");
  expect(path().value).toBe("C:/Program ");
  await typePath("C:/Program Files/Engine.exe ");
  expect(save).not.toHaveBeenCalled();
  await act(async () => {
    path().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  });
  expect(save).toHaveBeenCalledTimes(1);
  expect((await ipc.getSettings()).runtime_path_override).toBe("C:/Program Files/Engine.exe");
  await typePath("discard");
  await act(async () => {
    path().dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  await act(async () => path().blur());
  expect(save).toHaveBeenCalledTimes(1);
  expect(path().value).toBe("C:/Program Files/Engine.exe");
});

it("serializes a slow path write with a newer theme edit across navigation", async () => {
  await render();
  await click("Settings");
  let finish!: () => void;
  const write = ipc.saveSettings;
  const save = vi.spyOn(ipc, "saveSettings").mockImplementationOnce(async (next) => {
    await new Promise<void>((r) => { finish = r; });
    await write(next);
  });
  await typePath("C:/My Engine.exe");
  await act(async () => path().blur());
  await click("Chat");
  await click("Settings");
  const select = document.querySelector<HTMLSelectElement>('select[aria-label="Theme"]')!;
  await act(async () => {
    select.value = "light";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(save).toHaveBeenCalledTimes(1);
  await act(async () => finish());
  expect(await ipc.getSettings()).toMatchObject({ theme: "light", runtime_path_override: "C:/My Engine.exe" });
  expect(document.documentElement.classList.contains("light-theme")).toBe(true);
});

it("retries unavailable Settings paths instead of showing an indefinite placeholder", async () => {
  await render();
  vi.spyOn(ipc, "diagnosticsSnapshot").mockRejectedValueOnce(new Error("snapshot"));
  await click("Settings");
  expect(document.body.textContent).toContain("Data locations are unavailable");
  await click("Retry");
  expect(document.body.textContent).toContain("omnira.db");
});

it("recovers from first-run path, picker and save errors without claiming a loaded model", async () => {
  await ipc.saveSettings({ ...await ipc.getSettings(), onboarding_complete: false });
  vi.spyOn(ipc, "diagnosticsSnapshot").mockRejectedValueOnce(new Error("snapshot"));
  vi.spyOn(dialog, "pickGgufFile").mockRejectedValueOnce(new Error("private path"));
  await render();
  await click("Get started");
  expect(document.body.textContent).toContain("Location unavailable");
  await click("Continue");
  await click("Choose a .gguf file...");
  expect(document.body.textContent).toContain("Something unexpected went wrong");
  expect(document.body.textContent).not.toContain("private path");
  await click("Choose a .gguf file...");
  expect(document.body.textContent).toContain("Select it in Chat to load it");
  vi.spyOn(ipc, "saveSettings").mockRejectedValueOnce(new Error("write"));
  await click("Go to Chat");
  expect(document.body.textContent).toContain("Something unexpected went wrong");
  expect((await ipc.getSettings()).onboarding_complete).toBe(false);
  await click("Go to Chat");
  expect(button("Settings")).toBeTruthy();
});
