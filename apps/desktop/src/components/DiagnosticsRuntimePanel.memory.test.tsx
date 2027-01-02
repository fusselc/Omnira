import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import type { RuntimeStatus } from "../lib/ipc";
import { DiagnosticsRuntimePanel } from "./DiagnosticsRuntimePanel";

function snapshot(state: RuntimeStatus["state"], bytes?: number) {
  const runtime: RuntimeStatus = {
    state, engine_label: "llama.cpp", variant: null, cuda_available: false,
    accelerator_label: null, fallback_reason: null, model_id: null,
    port: null, context_size: null, last_error: null, working_set_bytes: bytes,
  };
  return renderToStaticMarkup(<DiagnosticsRuntimePanel models={[]} runtime={runtime} />);
}

it("reports resident process memory in binary units with a clear scope", () => {
  const output = snapshot("ready", 768 * 1024 * 1024);
  expect(output).toContain("Chat engine RAM (working set)");
  expect(output).toContain("768 MiB");
  expect(output).toContain("not GPU memory");
  expect(output).toContain("last refresh");
});

it("does not invent a reading when a ready child cannot be measured", () => {
  for (const bytes of [undefined, -1, NaN, Infinity]) {
    expect(snapshot("ready", bytes)).toMatch(/working set\)<\/dt><dd[^>]*>Not available/);
  }
});

it("never shows a leftover sample after unloading or during a failed or pending load", () => {
  for (const state of ["stopped", "starting", "error"] as const) {
    expect(snapshot(state, 1024 * 1024)).not.toContain("MiB");
  }
});
