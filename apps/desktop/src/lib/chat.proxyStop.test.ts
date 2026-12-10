import { afterEach, describe, expect, it, vi } from "vitest";

/**
 * Bridge that drops `chat_cancel` until `chat_stream` runs. That is the window
 * where Stop used to be lost. `holdStream` keeps an already-started stream open
 * so a later Stop can still settle it.
 */
const bridge = vi.hoisted(() => {
  type Payload =
    | { type: "chunk"; delta: string }
    | { type: "done"; finish_reason: string };

  type Listener = (event: { payload: Payload }) => void;

  let listener: Listener | null = null;
  let releaseListen: (() => void) | null = null;
  let markListenEntered: (() => void) | null = null;

  const api = {
    streamCalls: [] as string[],
    cancelCalls: [] as string[],
    holdStream: false,
    finishHeldStream: null as (() => void) | null,
    listenEntered: Promise.resolve(),
    arm() {
      listener = null;
      releaseListen = null;
      api.streamCalls = [];
      api.cancelCalls = [];
      api.holdStream = false;
      api.finishHeldStream = null;
      api.listenEntered = new Promise<void>((resolve) => {
        markListenEntered = resolve;
      });
    },
    releaseListen() {
      if (!releaseListen) {
        throw new Error("listen was not pending");
      }
      releaseListen();
    },
    listen(_event: string, cb: Listener) {
      return new Promise<() => void>((resolve) => {
        releaseListen = () => {
          listener = cb;
          resolve(() => {
            if (listener === cb) listener = null;
          });
        };
        markListenEntered?.();
      });
    },
    chatEndpoint() {
      return Promise.resolve({
        base_url: "http://127.0.0.1:9",
        api_key: "test-key",
        context_chars_budget: 1000,
      });
    },
    chatStream(streamId: string, _messages: { role: string; content: string }[]) {
      api.streamCalls.push(streamId);
      if (api.holdStream) {
        listener?.({ payload: { type: "chunk", delta: "partial" } });
        return new Promise<void>((resolve) => {
          api.finishHeldStream = () => {
            const cancelled = api.cancelCalls.includes(streamId);
            listener?.({
              payload: {
                type: "done",
                finish_reason: cancelled ? "cancelled" : "stop",
              },
            });
            resolve();
          };
        });
      }
      // Cancel-before-register is a no-op on this bridge, so a stream that
      // still starts produces text. The app must not let that happen.
      listener?.({ payload: { type: "chunk", delta: "generated-after-stop" } });
      listener?.({
        payload: { type: "done", finish_reason: "stop" },
      });
      return Promise.resolve();
    },
    chatCancel(streamId: string) {
      api.cancelCalls.push(streamId);
      return Promise.resolve();
    },
  };

  return api;
});

vi.mock("@tauri-apps/api/event", () => ({
  listen: (event: string, cb: (event: { payload: unknown }) => void) =>
    bridge.listen(
      event,
      cb as (event: {
        payload: { type: "chunk"; delta: string } | { type: "done"; finish_reason: string };
      }) => void,
    ),
}));

vi.mock("./ipc", async () => {
  const actual = await vi.importActual<typeof import("./ipc")>("./ipc");
  return {
    ...actual,
    ipc: {
      ...actual.ipc,
      chatEndpoint: bridge.chatEndpoint,
      chatStream: bridge.chatStream,
      chatCancel: bridge.chatCancel,
    },
  };
});

import { startStream } from "./chat";

describe("proxy fallback cancellation", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("cancels when Stop is pressed while the proxy listener is still registering", async () => {
    bridge.arm();
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.reject(new TypeError("Failed to fetch"))),
    );

    const chunks: string[] = [];
    const dones: string[] = [];
    const errors: string[] = [];
    const handle = startStream([{ role: "user", content: "hello" }], {
      onChunk: (delta) => chunks.push(delta),
      onDone: (reason) => dones.push(reason),
      onError: (error) => errors.push(error.code),
    });

    await bridge.listenEntered;
    handle.cancel();
    await vi.waitFor(() => {
      expect(bridge.cancelCalls.length).toBeGreaterThan(0);
    });
    bridge.releaseListen();

    await vi.waitFor(() => {
      expect(dones.length + errors.length).toBeGreaterThan(0);
    });

    expect({ chunks, dones, errors }).toEqual({
      chunks: [],
      dones: ["cancelled"],
      errors: [],
    });
    expect(dones).toHaveLength(1);
  });

  it("settles exactly once when Stop is pressed after the proxy stream has started", async () => {
    bridge.arm();
    bridge.holdStream = true;
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.reject(new TypeError("Failed to fetch"))),
    );

    const chunks: string[] = [];
    const dones: string[] = [];
    const errors: string[] = [];
    const handle = startStream([{ role: "user", content: "hello" }], {
      onChunk: (delta) => chunks.push(delta),
      onDone: (reason) => dones.push(reason),
      onError: (error) => errors.push(error.code),
    });

    await bridge.listenEntered;
    bridge.releaseListen();
    await vi.waitFor(() => {
      expect(chunks).toEqual(["partial"]);
    });

    handle.cancel();
    await vi.waitFor(() => {
      expect(bridge.cancelCalls.length).toBeGreaterThan(0);
    });
    bridge.finishHeldStream?.();

    await vi.waitFor(() => {
      expect(dones).toEqual(["cancelled"]);
    });
    expect(chunks).toEqual(["partial"]);
    expect(errors).toEqual([]);
    expect(dones).toHaveLength(1);
  });
});
