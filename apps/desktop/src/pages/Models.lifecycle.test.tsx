// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import App from "../App";
import { ipc, type ModelEntry, type RuntimeStatus } from "../lib/ipc";
import * as chat from "../lib/chat";
import * as picker from "../lib/dialog";

let root: Root;
let model: ModelEntry;
const button = (label: string) => Array.from(document.querySelectorAll("button"))
  .find((b) => b.textContent === label || b.getAttribute("aria-label") === label)!;
const click = async (label: string) => act(async () => button(label).click());
const composer = () => document.querySelector("textarea")!;

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  document.body.replaceChildren(document.createElement("div"));
  root = createRoot(document.body.firstElementChild!);
  model = await ipc.addModel("first.gguf");
  await ipc.startRuntime(model.id);
  const thread = await ipc.createConversation("Bound thread", model.id);
  await ipc.saveSettings({
    ...await ipc.getSettings(), onboarding_complete: true, last_conversation_id: thread.id,
  });
});

const mount = async () => act(async () => root.render(<App />));

afterEach(async () => {
  await act(async () => root.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  await ipc.clearConversations();
  for (const entry of await ipc.listModels()) await ipc.removeModel(entry.id);
});

it("does not rebind a thread on a successful but cancelled start", async () => {
  const other = await ipc.addModel("other.gguf");
  await mount();
  const bind = vi.spyOn(ipc, "setConversationModel");
  vi.spyOn(ipc, "startRuntime").mockResolvedValueOnce(await ipc.stopRuntime());
  const select = document.querySelector("select")!;
  await act(async () => {
    select.value = other.id;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(bind).not.toHaveBeenCalled();
  expect(composer().disabled).toBe(true);
  expect(button("Load first")).toBeTruthy();
});

it("separates loading, failed, and invalid models and retries without leaking details", async () => {
  await mount();
  let fail!: (error: Error) => void;
  vi.spyOn(ipc, "listModels").mockReturnValueOnce(new Promise((_, reject) => { fail = reject; }));
  await click("Models");
  expect(document.body.textContent).toContain("Checking local models");
  expect(document.body.textContent).not.toContain("No models added yet");
  await act(async () => fail(new Error("CUDA details")));
  expect(document.body.textContent).not.toMatch(/CUDA details|No models added yet/);
  vi.mocked(ipc.listModels).mockResolvedValueOnce([{ ...model, id: "bad", status: "invalid" }]);
  await click("Retry loading models");
  expect(document.body.textContent).toContain("Invalid file");
  expect(button("Use").disabled).toBe(true);
});

it("shows friendly recovery when the file dialog rejects", async () => {
  await mount();
  vi.spyOn(picker, "pickGgufFile").mockRejectedValue(new Error("Vulkan internals"));
  await click("Models");
  await click("Add model");
  expect(document.body.textContent).toContain("Something unexpected went wrong");
  expect(document.body.textContent).not.toContain("Vulkan internals");
});

it("does not let a stale status poll resurrect an unloaded engine", async () => {
  const old = await ipc.runtimeStatus();
  let finish!: (status: RuntimeStatus) => void;
  vi.spyOn(ipc, "runtimeStatus").mockReturnValueOnce(new Promise((r) => { finish = r; }));
  await mount();
  await click("Models");
  await click("Use");
  expect(button("Restart")).toBeUndefined();
  await click("Unload model");
  await act(async () => finish(old));
  await click("Chat");
  expect(composer().disabled).toBe(true);
  expect(document.body.textContent).toContain("No model running");
});

it("blocks sends until a failed registry read recovers", async () => {
  await mount();
  await click("Models");
  vi.spyOn(ipc, "listModels").mockRejectedValueOnce(new Error("storage"));
  await click("Chat");
  expect(composer().disabled).toBe(true);
  expect(document.body.textContent).not.toContain("no longer available");
  await click("Retry loading models");
  expect(composer().disabled).toBe(false);
});

it("updates Chat when removal finishes after navigating away from Models", async () => {
  await mount();
  const remove = ipc.removeModel;
  let finish!: () => void;
  vi.spyOn(ipc, "removeModel").mockImplementationOnce(async (id) => {
    await new Promise<void>((r) => { finish = r; });
    await remove(id);
  });
  await click("Models");
  await click("Remove first from Omnira");
  await click("Chat");
  await act(async () => finish());
  expect(document.body.textContent).toContain("no longer available");
  expect(composer().disabled).toBe(true);
  expect(document.querySelector<HTMLButtonElement>('aside button[title]')!.disabled).toBe(true);
});

it("cancels a hidden stream before unloading from Models", async () => {
  await mount();
  const cancel = vi.fn();
  vi.spyOn(chat, "startStream").mockReturnValue({ cancel });
  const stop = vi.spyOn(ipc, "stopRuntime");
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(composer(), "go");
    composer().dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click("Send message");
  await click("Models");
  await act(async () => document.querySelector<HTMLButtonElement>('li [aria-label="Unload model"]')!.click());
  expect(cancel).toHaveBeenCalledTimes(1);
  expect(cancel.mock.invocationCallOrder[0]).toBeLessThan(stop.mock.invocationCallOrder[0]);
});
