// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ipc } from "../lib/ipc";
import { Models } from "../pages/Models";
import { Create } from "../pages/Create";

let root: Root;
const field = () => document.querySelector<HTMLInputElement>('input[aria-label$="display name"]')!;
const key = (target: HTMLElement, value: string, isComposing = false) => act(async () => {
  target.dispatchEvent(new KeyboardEvent("keydown", { key: value, bubbles: true, isComposing }));
});
const edit = (value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field(), value);
  field().dispatchEvent(new Event("input", { bubbles: true }));
});

async function render(image: boolean) {
  for (const name of ["one", "two"]) {
    if (image) await ipc.addImageModel(name + ".safetensors");
    else await ipc.addModel(name + ".gguf");
  }
  const runtime = await ipc.runtimeStatus();
  await act(async () => root.render(image ? <Create /> :
    <Models runtime={runtime} refreshRuntime={async () => {}} />));
  return document.querySelectorAll<HTMLElement>("li");
}

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  document.body.replaceChildren(document.createElement("div"));
  root = createRoot(document.body.firstElementChild!);
});

afterEach(async () => {
  await act(async () => root.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  for (const model of await ipc.listModels()) await ipc.removeModel(model.id);
  for (const model of await ipc.listImageModels()) await ipc.removeImageModel(model.id);
});

it.each([false, true])("F2 selects the name, IME Enter waits, and Escape returns focus (image=%s)", async (image) => {
  const rename = vi.spyOn(ipc, image ? "renameImageModel" : "renameModel");
  const row = (await render(image))[1];
  await key(row.querySelector("button")!, "F2");
  expect(document.activeElement).toBe(field());
  expect(field().selectionEnd).toBe(field().value.length);
  await edit("Composing");
  await key(field(), "Enter", true);
  expect(document.activeElement).toBe(field());
  await key(field(), "Escape");
  expect(rename).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(row);
  expect(field()).toBeNull();
});

it.each([false, true])("Enter commits once, unchanged blur is ignored (image=%s)", async (image) => {
  const rename = vi.spyOn(ipc, image ? "renameImageModel" : "renameModel");
  const row = (await render(image))[0];
  await key(row, "F2");
  await edit("  New name  ");
  await key(field(), "Enter");
  expect(document.activeElement).toBe(row);
  expect(row.textContent).toContain("New name");
  await key(row, "F2");
  await act(async () => field().blur());
  expect(rename).toHaveBeenCalledTimes(1);
  expect(rename).toHaveBeenCalledWith(expect.any(String), "New name");
});

it("does not let a delayed save close a different row's editor", async () => {
  const rows = await render(false);
  let finish!: () => void;
  vi.spyOn(ipc, "renameModel").mockImplementationOnce(() => new Promise((r) => { finish = r; }));
  await key(rows[0], "F2");
  await edit("First");
  await key(field(), "Enter");
  await key(rows[1], "F2");
  await edit("Second draft");
  await act(async () => finish());
  expect(field().value).toBe("Second draft");
  expect(document.activeElement).toBe(field());
});

it("does not nest the display name inside the image selection label", async () => {
  const rows = await render(true);
  const radio = rows[1].querySelector("input")!;
  await key(rows[1], "F2");
  expect(field().closest("label")).toBeNull();
  expect(radio.checked).toBe(false);
  await key(field(), "Escape");
  await act(async () => rows[1].querySelector("label")!.click());
  expect(radio.checked).toBe(true);
});
