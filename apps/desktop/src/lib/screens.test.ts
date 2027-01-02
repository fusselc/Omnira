import { describe, expect, it } from "vitest";
import {
  isScreenMounted,
  KEEP_AFTER_VISIT,
  PERSISTENT_SCREENS,
  type Screen,
} from "./screens";

const ALL: Screen[] = ["chat", "create", "models", "settings", "diagnostics"];
const NONE: ReadonlySet<Screen> = new Set();
const EVERY: ReadonlySet<Screen> = new Set(ALL);

describe("isScreenMounted", () => {
  it("keeps Chat mounted from launch, whichever screen is active", () => {
    for (const active of ALL) {
      expect(isScreenMounted("chat", active, NONE)).toBe(true);
    }
  });

  it("does not mount Create until it is opened", () => {
    for (const active of ALL.filter((s) => s !== "create")) {
      expect(isScreenMounted("create", active, NONE)).toBe(false);
    }
    expect(isScreenMounted("create", "create", NONE)).toBe(true);
  });

  it("keeps Create mounted after the first visit so a running job survives", () => {
    for (const active of ALL) {
      expect(isScreenMounted("create", active, new Set<Screen>(["create"]))).toBe(true);
    }
  });

  it("mounts the other screens only while they are active, visited or not", () => {
    const transient = ALL.filter(
      (s) => !PERSISTENT_SCREENS.includes(s) && !KEEP_AFTER_VISIT.includes(s),
    );
    expect(transient).toEqual(["models", "settings", "diagnostics"]);
    for (const screen of transient) {
      for (const active of ALL) {
        expect(isScreenMounted(screen, active, EVERY)).toBe(screen === active);
      }
    }
  });

  it("only Chat (stream owner) and Create (job owner) outlive navigation", () => {
    expect(PERSISTENT_SCREENS).toEqual(["chat"]);
    expect(KEEP_AFTER_VISIT).toEqual(["create"]);
  });
});
