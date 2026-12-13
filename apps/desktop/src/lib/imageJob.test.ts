import { describe, expect, it, vi } from "vitest";
import type { ImageGenerateRequest, ImageJobEvent } from "./ipc";
import {
  initialImageJobState,
  isImageJobActive,
  reduceImageJobEvent,
  type ImageJobUiState,
} from "./imageJob";
import { mockInvoke, subscribeMockImageJob } from "./mock";

const ERROR = {
  code: "GenerationFailed" as const,
  message: "The response could not be completed.",
  suggested_action: "Try sending your message again.",
  detail: "fake failure",
};

function requestFor(modelId: string, jobId?: string): ImageGenerateRequest {
  return {
    jobId,
    modelId,
    prompt: "a secret purple elephant",
    width: 512,
    height: 512,
    steps: 20,
    cfgScale: 7,
    seed: 42,
    sampler: "euler_a",
  };
}

function kinds(events: ImageJobEvent[]): string[] {
  return events.map((e) => e.kind);
}

function terminalCount(events: ImageJobEvent[]): number {
  return events.filter((e) =>
    e.kind === "completed" || e.kind === "cancelled" || e.kind === "failed",
  ).length;
}

async function waitForTerminal(events: ImageJobEvent[]): Promise<void> {
  await vi.waitFor(
    () => {
      if (terminalCount(events) < 1) throw new Error("no terminal yet");
    },
    { timeout: 2000, interval: 5 },
  );
}

describe("reduceImageJobEvent", () => {
  it("walks queued -> loading -> progress -> completed", () => {
    let state: ImageJobUiState = initialImageJobState();
    state = reduceImageJobEvent(state, { kind: "queued" });
    expect(state.status).toBe("queued");
    state = reduceImageJobEvent(state, { kind: "loading" });
    expect(state.status).toBe("loading");
    state = reduceImageJobEvent(state, { kind: "progress", step: 1, total: 20 });
    expect(state).toMatchObject({ status: "running", step: 1, total: 20 });
    state = reduceImageJobEvent(state, { kind: "progress", step: 20, total: 20 });
    expect(state).toMatchObject({ status: "running", step: 20, total: 20 });
    state = reduceImageJobEvent(state, { kind: "completed", image_id: "img-1" });
    expect(state).toMatchObject({ status: "completed", imageId: "img-1" });
  });

  it("derives Finishing only after the final progress step, until the terminal", () => {
    let state: ImageJobUiState = initialImageJobState();
    expect(state.finishing).toBe(false);
    state = reduceImageJobEvent(state, { kind: "queued" });
    expect(state.finishing).toBe(false);
    state = reduceImageJobEvent(state, { kind: "loading" });
    expect(state.finishing).toBe(false);
    state = reduceImageJobEvent(state, { kind: "progress", step: 1, total: 2 });
    expect(state).toMatchObject({ status: "running", finishing: false });
    expect(isImageJobActive(state.status)).toBe(true);
    // Final step reached but no terminal yet: still running, finishing.
    state = reduceImageJobEvent(state, { kind: "progress", step: 2, total: 2 });
    expect(state).toMatchObject({ status: "running", step: 2, total: 2, finishing: true });
    expect(isImageJobActive(state.status)).toBe(true);
    state = reduceImageJobEvent(state, { kind: "completed", image_id: "img-9" });
    expect(state).toMatchObject({ status: "completed", finishing: false });
    expect(isImageJobActive(state.status)).toBe(false);

    // Zero-total progress never counts as finishing.
    const zero = reduceImageJobEvent(initialImageJobState(), {
      kind: "progress",
      step: 0,
      total: 0,
    });
    expect(zero.finishing).toBe(false);

    // Cancelled/failed also clear a finishing window.
    let finishing: ImageJobUiState = initialImageJobState();
    finishing = reduceImageJobEvent(finishing, {
      kind: "progress",
      step: 5,
      total: 5,
    });
    expect(finishing.finishing).toBe(true);
    expect(
      reduceImageJobEvent(finishing, { kind: "cancelled" }).finishing,
    ).toBe(false);
    expect(
      reduceImageJobEvent(finishing, { kind: "failed", error: ERROR }).finishing,
    ).toBe(false);
  });

  it("handles cancelled and failed terminals", () => {
    const cancelled = reduceImageJobEvent(initialImageJobState(), {
      kind: "cancelled",
    });
    expect(cancelled.status).toBe("cancelled");

    const failed = reduceImageJobEvent(initialImageJobState(), {
      kind: "failed",
      error: ERROR,
    });
    expect(failed.status).toBe("failed");
    expect(failed.error).toEqual(ERROR);
  });
});

describe("mock image backend", () => {
  it("serves runtime status and the model registry", async () => {
    const status = (await mockInvoke("image_runtime_status")) as {
      storage_reconciled: boolean;
      available: boolean;
      variant: string | null;
    };
    expect(status.storage_reconciled).toBe(true);
    expect(status.available).toBe(true);
    expect(status.variant).toBe("cpu");

    const added = (await mockInvoke("add_image_model", {
      path: "C:\\models\\v1-5.safetensors",
    })) as { id: string; status: string; architecture: string };
    expect(added.status).toBe("ok");
    expect(added.architecture).toBe("sd1");

    await mockInvoke("rename_image_model", { id: added.id, name: "Renamed" });
    const listed = (await mockInvoke("list_image_models")) as {
      id: string;
      name: string;
    }[];
    expect(listed.find((m) => m.id === added.id)?.name).toBe("Renamed");
  });

  it("rejects generate for an unknown model", async () => {
    await expect(
      mockInvoke("image_generate", { request: requestFor("no-such-model") }),
    ).rejects.toMatchObject({ code: "ModelFileMissing" });
  });

  it("emits queued, loading, progress, completed and stores the image", async () => {
    const model = (await mockInvoke("add_image_model", {
      path: "C:\\models\\gen.safetensors",
    })) as { id: string };
    const jobId = crypto.randomUUID();
    const events: ImageJobEvent[] = [];
    const unsubscribe = subscribeMockImageJob(jobId, (e) => events.push(e));

    const returned = await mockInvoke("image_generate", {
      request: requestFor(model.id, jobId),
    });
    expect(returned).toBe(jobId);
    await waitForTerminal(events);
    unsubscribe();

    expect(kinds(events)).toEqual([
      "queued",
      "loading",
      "progress",
      "progress",
      "completed",
    ]);
    expect(terminalCount(events)).toBe(1);

    const completed = events[events.length - 1];
    if (completed.kind !== "completed") throw new Error("expected completed");

    const images = (await mockInvoke("list_images")) as {
      id: string;
      prompt: string;
    }[];
    expect(images.map((i) => i.id)).toContain(completed.image_id);

    const url = (await mockInvoke("image_read", {
      id: completed.image_id,
    })) as string;
    expect(url.startsWith("data:image/png;base64,")).toBe(true);

    await expect(
      mockInvoke("image_read", { id: "no-such-image" }),
    ).rejects.toMatchObject({ code: "ModelFileMissing" });

    await mockInvoke("delete_image", { id: completed.image_id });
    const after = (await mockInvoke("list_images")) as { id: string }[];
    expect(after.map((i) => i.id)).not.toContain(completed.image_id);
  });

  it("rejects a second generate and clear while a job is active, then cancels idempotently", async () => {
    const model = (await mockInvoke("add_image_model", {
      path: "C:\\models\\busy.safetensors",
    })) as { id: string };
    const jobId = crypto.randomUUID();
    const events: ImageJobEvent[] = [];
    const unsubscribe = subscribeMockImageJob(jobId, (e) => events.push(e));

    await mockInvoke("image_generate", {
      request: requestFor(model.id, jobId),
    });

    await expect(
      mockInvoke("image_generate", { request: requestFor(model.id) }),
    ).rejects.toMatchObject({ code: "GenerationFailed" });
    await expect(mockInvoke("clear_images")).rejects.toMatchObject({
      code: "GenerationFailed",
    });

    await mockInvoke("image_cancel", { jobId });
    await mockInvoke("image_cancel", { jobId }); // idempotent
    await mockInvoke("image_cancel", { jobId: "unknown-job" });
    await waitForTerminal(events);
    // Settle window: no second terminal may arrive after cancel.
    await new Promise((r) => setTimeout(r, 80));
    unsubscribe();

    expect(terminalCount(events)).toBe(1);
    expect(events[events.length - 1].kind).toBe("cancelled");

    // After the terminal, clear is allowed again.
    await mockInvoke("clear_images");
    expect(await mockInvoke("list_images")).toEqual([]);
  });

  it("rejects malformed, active-colliding, finished, and image-id-colliding job ids", async () => {
    const model = (await mockInvoke("add_image_model", {
      path: "C:\\models\\collision.safetensors",
    })) as { id: string };

    // Malformed forms reject typed before anything starts.
    const valid = crypto.randomUUID();
    for (const bad of [
      valid.toUpperCase(),
      `{${valid}}`,
      valid.split("-").join(""),
      "../escape",
      "a/b",
      "",
      "a".repeat(500),
    ]) {
      await expect(
        mockInvoke("image_generate", { request: requestFor(model.id, bad) }),
      ).rejects.toMatchObject({
        code: "GenerationFailed",
        detail: "invalid image job id",
      });
    }
    await mockInvoke("image_cancel", { jobId: "../escape" }); // no-op

    const jobId = crypto.randomUUID();
    const events: ImageJobEvent[] = [];
    const unsubscribe = subscribeMockImageJob(jobId, (e) => events.push(e));
    await mockInvoke("image_generate", { request: requestFor(model.id, jobId) });

    // Same id as the active job: rejected, active job untouched.
    await expect(
      mockInvoke("image_generate", { request: requestFor(model.id, jobId) }),
    ).rejects.toMatchObject({ code: "GenerationFailed" });

    await mockInvoke("image_cancel", { jobId });
    await waitForTerminal(events);
    unsubscribe();
    expect(events[events.length - 1].kind).toBe("cancelled");

    // Finished id stays burned for the session.
    await expect(
      mockInvoke("image_generate", { request: requestFor(model.id, jobId) }),
    ).rejects.toMatchObject({
      code: "GenerationFailed",
      detail: "image job id already in use",
    });
    await mockInvoke("image_cancel", { jobId }); // finished: no-op

    // An existing image row id cannot be reused as a job id either.
    const done = (await mockInvoke("add_image_model", {
      path: "C:\\models\\collision2.safetensors",
    })) as { id: string };
    const jobId2 = crypto.randomUUID();
    const events2: ImageJobEvent[] = [];
    const unsub2 = subscribeMockImageJob(jobId2, (e) => events2.push(e));
    await mockInvoke("image_generate", { request: requestFor(done.id, jobId2) });
    await waitForTerminal(events2);
    unsub2();
    const completed = events2[events2.length - 1];
    if (completed.kind !== "completed") throw new Error("expected completed");
    await expect(
      mockInvoke("image_generate", {
        request: requestFor(done.id, completed.image_id),
      }),
    ).rejects.toMatchObject({
      code: "GenerationFailed",
      detail: "image job id already in use",
    });
  });

  it("enforces Step 6 per-architecture bounds before starting any job", async () => {
    const sd1 = (await mockInvoke("add_image_model", {
      path: "C:\\models\\bounds-sd15.safetensors",
    })) as { id: string; architecture: string };
    expect(sd1.architecture).toBe("sd1");

    // 72 passes the supervisor multiples-of-8 floor but not Step 6's 64.
    await expect(
      mockInvoke("image_generate", {
        request: { ...requestFor(sd1.id), width: 72 },
      }),
    ).rejects.toMatchObject({
      code: "GenerationFailed",
      detail: expect.stringContaining("width"),
    });

    // The rejected request started nothing: a valid generate succeeds.
    const jobId = crypto.randomUUID();
    const events: ImageJobEvent[] = [];
    const unsubscribe = subscribeMockImageJob(jobId, (e) => events.push(e));
    await mockInvoke("image_generate", { request: requestFor(sd1.id, jobId) });
    await waitForTerminal(events);
    unsubscribe();
    expect(events[events.length - 1].kind).toBe("completed");

    // SDXL mock model (filename-inferred): 1000 is not a multiple of 64.
    const sdxl = (await mockInvoke("add_image_model", {
      path: "C:\\models\\sd_xl_base_1.0.safetensors",
    })) as { id: string; architecture: string };
    expect(sdxl.architecture).toBe("sdxl");
    await expect(
      mockInvoke("image_generate", {
        request: { ...requestFor(sdxl.id), width: 1024, height: 1000 },
      }),
    ).rejects.toMatchObject({
      code: "GenerationFailed",
      detail: expect.stringContaining("height"),
    });
  });

  it("mock job passes through the Finishing window (final progress before completed)", async () => {
    const model = (await mockInvoke("add_image_model", {
      path: "C:\\models\\finishing.safetensors",
    })) as { id: string };
    const jobId = crypto.randomUUID();
    const states: ImageJobUiState[] = [];
    let state = initialImageJobState();
    const unsubscribe = subscribeMockImageJob(jobId, (e) => {
      state = reduceImageJobEvent(state, e);
      states.push({ ...state });
    });
    await mockInvoke("image_generate", { request: requestFor(model.id, jobId) });
    await vi.waitFor(
      () => {
        if (state.status !== "completed") throw new Error("not completed yet");
      },
      { timeout: 2000, interval: 5 },
    );
    unsubscribe();
    expect(states.some((s) => s.status === "running" && s.finishing)).toBe(true);
    expect(state.finishing).toBe(false);
  });

  it("remove_image_model cancels the active job using it and keeps images", async () => {
    const model = (await mockInvoke("add_image_model", {
      path: "C:\\models\\removed.safetensors",
    })) as { id: string };
    const jobId = crypto.randomUUID();
    const events: ImageJobEvent[] = [];
    const unsubscribe = subscribeMockImageJob(jobId, (e) => events.push(e));

    await mockInvoke("image_generate", {
      request: requestFor(model.id, jobId),
    });
    await mockInvoke("remove_image_model", { id: model.id });
    await waitForTerminal(events);
    unsubscribe();

    expect(events[events.length - 1].kind).toBe("cancelled");
    const models = (await mockInvoke("list_image_models")) as { id: string }[];
    expect(models.map((m) => m.id)).not.toContain(model.id);
  });
});
