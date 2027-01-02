// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ipc, type ModelEntry } from "../lib/ipc";
import { Diagnostics } from "./Diagnostics";

let root: Root;
const render = () => act(async () => root.render(<Diagnostics />));
const button = (name: string) => Array.from(document.querySelectorAll("button"))
  .find((button) => button.textContent === name)!;
const click = (name: string) => act(async () => button(name).click());

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  document.body.replaceChildren(document.createElement("div"));
  root = createRoot(document.body.firstElementChild!);
});
afterEach(async () => {
  await act(async () => root.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("announces loading and recovers from a failed first snapshot", async () => {
  let reject!: (reason: Error) => void;
  vi.spyOn(ipc, "diagnosticsSnapshot").mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
  await render();
  expect(document.querySelector("[role=status]")?.textContent).toContain("Reading local");
  await act(async () => reject(new Error("internal IPC detail")));
  expect(document.body.textContent).not.toContain("internal IPC detail");
  expect(document.querySelector("[role=alert]")).not.toBeNull();
  await click("Retry");
  expect(document.body.textContent).toContain("Support information");
});

it("marks the last good snapshot stale and clears the warning on recovery", async () => {
  await render();
  vi.spyOn(ipc, "diagnosticsSnapshot").mockRejectedValueOnce(new Error("offline"));
  await click("Refresh");
  expect(document.body.textContent).toContain("Showing the last successful snapshot");
  expect(document.body.textContent).toContain("Support information");
  await click("Refresh");
  expect(document.querySelector("[role=alert]")).toBeNull();
});

it("does not mix a slow model query with a newer stopped snapshot", async () => {
  await render();
  const previous = await ipc.diagnosticsSnapshot();
  vi.spyOn(ipc, "diagnosticsSnapshot").mockResolvedValueOnce({
    ...previous, app_version: "old", runtime: { ...previous.runtime, model_id: "model", state: "ready" },
  });
  let finish!: (models: ModelEntry[]) => void;
  vi.spyOn(ipc, "listModels").mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click("Refresh");
  expect(document.body.textContent).not.toContain("vold");
  await click("Refresh");
  await act(async () => finish([]));
  expect(document.body.textContent).not.toContain("vold");
  expect(document.body.textContent).toContain("No model");
});

it("uses full paths for one export only and prevents overlap", async () => {
  await render();
  const checkbox = document.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
  await act(async () => checkbox.click());
  let finish!: (path: string) => void;
  const save = vi.spyOn(ipc, "diagnosticsExport").mockReturnValueOnce(new Promise((r) => { finish = r; }));
  await click("Export");
  expect(button("Saving...").disabled).toBe(true);
  expect(checkbox.disabled).toBe(true);
  await act(async () => finish("long".repeat(90)));
  expect(document.querySelector("[role=status]")?.classList).toContain("break-all");
  await click("Export");
  expect(save.mock.calls).toEqual([[true], [false]]);
});

it("keeps the log view keyboard scrollable and reserves space above export", async () => {
  await render();
  const log = document.querySelector("pre")!;
  expect(log.tabIndex).toBe(0);
  expect(log.classList).toContain("overflow-auto");
  expect(log.closest("section")!.classList).toContain("shrink-0");
});
