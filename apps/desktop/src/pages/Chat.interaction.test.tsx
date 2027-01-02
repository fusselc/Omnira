// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import App from "../App";
import { ipc } from "../lib/ipc";
import * as chat from "../lib/chat";

let root: Root;
const find = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const click = async (selector: string) => act(async () => find(selector).click());
const input = async (el: HTMLElement, value: string) => {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), "value")!.set!.call(el, value);
    el.dispatchEvent(new Event("input", { bubbles: true }));
  });
};
const key = async (el: HTMLElement, key: string, options: KeyboardEventInit = {}) => {
  await act(async () => {
    el.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, ...options }));
  });
};

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  document.body.replaceChildren(document.createElement("div"));
  root = createRoot(document.body.firstElementChild!);
  const model = await ipc.addModel("test.gguf");
  await ipc.startRuntime(model.id);
  const thread = await ipc.createConversation("Example", model.id);
  await ipc.addMessage(thread.id, "user", "x".repeat(500), "complete");
  await ipc.saveSettings({
    ...await ipc.getSettings(), onboarding_complete: true, last_conversation_id: thread.id,
  });
  await act(async () => root.render(<App />));
});

afterEach(async () => {
  await act(async () => root.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  await ipc.clearConversations();
  for (const model of await ipc.listModels()) await ipc.removeModel(model.id);
});

it("F2 and Escape return focus without saving, Enter commits once", async () => {
  const row = find("aside [aria-current]");
  const rename = vi.spyOn(ipc, "renameConversation");
  await key(row, "F2");
  const field = find('[aria-label="Conversation title"]');
  expect(document.activeElement).toBe(field);
  await input(field, "Discard");
  await key(field, "Escape");
  expect(document.activeElement).toBe(row);
  expect(rename).not.toHaveBeenCalled();
  await key(row, "F2");
  const again = find("aside input");
  await input(again, "Edited");
  await key(again, "Enter", { isComposing: true });
  expect(rename).not.toHaveBeenCalled();
  await key(again, "Enter");
  expect(rename).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(row);
  expect(row.textContent).toContain("Edited");
});

it("puts focus on the safe delete choice and returns it on Escape", async () => {
  await click('[aria-label="Delete conversation"]');
  expect(document.activeElement?.textContent).toBe("Cancel");
  await key(document.activeElement as HTMLElement, "Escape");
  expect(document.activeElement).toBe(find("aside [aria-current]"));
  expect(await ipc.listConversations()).toHaveLength(1);
});

it("never submits on IME composition Enter or Shift+Enter", async () => {
  const send = vi.spyOn(ipc, "addMessage");
  const field = find("textarea");
  await input(field, "still composing");
  await key(field, "Enter", { isComposing: true });
  await key(field, "Enter", { shiftKey: true });
  expect(send).not.toHaveBeenCalled();
});

it.each([true, false])("restores stream scroll on return, following=%s", async (following) => {
  let handlers!: chat.StreamCallbacks;
  vi.spyOn(chat, "startStream").mockImplementation((_history, stream) => {
    handlers = stream;
    return { cancel: vi.fn() };
  });
  const thread = find('[aria-label="Conversation messages"]');
  let height = 600;
  Object.defineProperties(thread, {
    scrollHeight: { get: () => height },
    clientHeight: { value: 200 },
  });
  await input(find("textarea"), "next");
  await click('[aria-label="Send message"]');
  thread.scrollTop = following ? 400 : 50;
  thread.dispatchEvent(new Event("scroll"));
  await click("nav button:nth-child(2)");
  height = 0;
  await act(async () => handlers.onChunk("new response"));
  expect(thread.scrollTop).toBe(following ? 400 : 50);
  height = 900;
  await click("nav button:first-child");
  expect(thread.scrollTop).toBe(following ? 900 : 50);
  expect(thread.textContent).toContain("new response");
});

it("constrains long messages, model controls and the composer at narrow widths", () => {
  expect(find("nav [aria-current=page]").textContent).toBe("Chat");
  expect(find('[aria-label="Conversation messages"]').classList).toContain("[overflow-wrap:anywhere]");
  expect(find("header").classList).toContain("flex-wrap");
  expect(find("header select").classList).toContain("min-w-0");
  expect(find("textarea").classList).toContain("min-w-0");
});
