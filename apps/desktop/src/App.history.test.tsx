// @vitest-environment jsdom
import { act, StrictMode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import App from "./App";
import { ipc, type Message } from "./lib/ipc";
import * as chat from "./lib/chat";

let root: Root;
let thread: string;

function button(name: string) {
  const found = Array.from(document.querySelectorAll("button")).find(
    (b) => b.textContent === name || b.getAttribute("aria-label") === name,
  );
  if (!found) throw new Error("Missing button: " + name);
  return found;
}

async function click(name: string) {
  await act(async () => button(name).click());
}

async function clearHistory() {
  await click("Settings");
  await click("Clear all conversations");
  await click("Click again to confirm");
}

async function typeDraft(text: string) {
  const input = document.querySelector("textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  document.body.replaceChildren(document.createElement("div"));
  root = createRoot(document.body.firstElementChild!);
  const model = await ipc.addModel("test.gguf");
  await ipc.startRuntime(model.id);
  thread = (await ipc.createConversation("Saved thread", model.id)).id;
  await ipc.addMessage(thread, "user", "Old question", "complete");
  await ipc.addMessage(thread, "assistant", "Old answer", "complete");
  await ipc.saveSettings({
    ...await ipc.getSettings(), onboarding_complete: true, last_conversation_id: thread,
  });
  await act(async () => root.render(<StrictMode><App /></StrictMode>));
  expect(document.body.textContent).toContain("Old answer");
});

afterEach(async () => {
  await act(async () => root.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  await ipc.clearConversations();
  for (const model of await ipc.listModels()) await ipc.removeModel(model.id);
});

function expectEmpty() {
  expect(document.body.textContent).not.toMatch(/Old question|Old answer|Saved thread/);
  expect(document.body.textContent).toContain("Ready when you are");
  expect(document.querySelector("textarea")!.value).toBe("");
}

it("S8-4: clears the mounted thread and draft before returning from Settings", async () => {
  await typeDraft("unsent");
  await clearHistory();
  expectEmpty();
  await click("Chat");
  expectEmpty();
  expect((await ipc.getSettings()).last_conversation_id).toBeNull();
});

it("resets the active thread and draft on confirmed delete", async () => {
  await typeDraft("unsent");
  await click("Delete conversation");
  await click("Click again to delete");
  expectEmpty();
});

it("preserves history on a rejected clear and when deleting a different thread", async () => {
  await ipc.createConversation("Other thread", null);
  vi.spyOn(ipc, "clearConversations").mockRejectedValueOnce(new Error("storage"));
  await clearHistory();
  await click("Chat");
  const other = Array.from(document.querySelectorAll("aside span")).find(
    (span) => span.textContent === "Other thread",
  )!;
  await act(async () => other.parentElement!.querySelector<HTMLButtonElement>(
    '[aria-label="Delete conversation"]',
  )!.click());
  await click("Click again to delete");
  expect(document.body.textContent).toContain("Old answer");
  expect((await ipc.getSettings()).last_conversation_id).toBe(thread);
});

it("ignores a late message read after switching threads and clearing", async () => {
  const other = await ipc.createConversation("Other thread", null);
  const old = await ipc.listMessages(thread);
  await click("Models");
  await click("Chat");
  let resolve!: (rows: Message[]) => void;
  vi.spyOn(ipc, "listMessages").mockReturnValueOnce(new Promise((r) => { resolve = r; }));
  const row = Array.from(document.querySelectorAll<HTMLElement>("aside span")).find(
    (span) => span.textContent === other.title,
  )!;
  await act(async () => row.click());
  expect(document.body.textContent).not.toContain("Old answer");
  await clearHistory();
  await act(async () => resolve(old));
  await click("Chat");
  expectEmpty();
});

it("does not let hidden Chat steal Escape or persist a late response after clear", async () => {
  let callbacks!: chat.StreamCallbacks;
  const cancel = vi.fn();
  vi.spyOn(chat, "startStream").mockImplementation((_messages, handlers) => {
    callbacks = handlers;
    return { cancel };
  });
  await typeDraft("follow up");
  await click("Send message");
  await act(async () => callbacks.onChunk("partial response"));
  await click("Settings");
  document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  expect(cancel).not.toHaveBeenCalled();
  await click("Clear all conversations");
  await click("Click again to confirm");
  expect(cancel).toHaveBeenCalledTimes(1);
  const add = vi.spyOn(ipc, "addMessage");
  await act(async () => callbacks.onDone("cancelled"));
  await click("Chat");
  expect(add).not.toHaveBeenCalled();
  expectEmpty();
  expect(button("Send message").disabled).toBe(true);
});

it("applies a delayed clear even if Settings unmounts before success", async () => {
  let finish!: () => void;
  const clear = ipc.clearConversations;
  vi.spyOn(ipc, "clearConversations").mockImplementationOnce(async () => {
    await new Promise<void>((resolve) => { finish = resolve; });
    await clear();
  });
  await clearHistory();
  expect(button("Clearing...").disabled).toBe(true);
  await click("Chat");
  expect(document.body.textContent).toContain("Old answer");
  await act(async () => finish());
  expectEmpty();
});

it("Escape cancels clear confirmation without deleting anything", async () => {
  await click("Settings");
  await click("Clear all conversations");
  await act(async () => {
    button("Click again to confirm").dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
    );
  });
  expect(button("Clear all conversations").disabled).toBe(false);
  await click("Chat");
  expect(document.body.textContent).toContain("Old answer");
});

it("does not launch a pending send after clear or accept a second send", async () => {
  let finish!: () => void;
  const endpoint = ipc.chatEndpoint;
  vi.spyOn(ipc, "chatEndpoint").mockImplementationOnce(async () => {
    await new Promise<void>((resolve) => { finish = resolve; });
    return endpoint();
  });
  const stream = vi.spyOn(chat, "startStream");
  const add = vi.spyOn(ipc, "addMessage");
  await typeDraft("one question");
  await act(async () => {
    button("Send message").click();
    button("Send message").click();
  });
  expect(add).toHaveBeenCalledTimes(1);
  await clearHistory();
  await act(async () => finish());
  expect(stream).not.toHaveBeenCalled();
  expectEmpty();
});

it("blocks sending without history and lets the user retry a failed read", async () => {
  vi.spyOn(ipc, "listMessages").mockRejectedValueOnce(new Error("raw storage detail"));
  const row = document.querySelector<HTMLElement>("aside [tabindex]")!;
  await act(async () => row.click());
  expect(document.querySelector("textarea")!.disabled).toBe(true);
  expect(document.body.textContent).toContain("Select this conversation again");
  expect(document.body.textContent).not.toContain("raw storage detail");
  await act(async () => row.click());
  expect(document.body.textContent).toContain("Old answer");
  expect(document.querySelector("textarea")!.disabled).toBe(false);
});
