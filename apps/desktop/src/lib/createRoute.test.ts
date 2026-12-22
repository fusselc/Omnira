import { describe, expect, it } from "vitest";
import {
  CREATE_ROUTE_HASH,
  isCreateRouteEnabled,
  isCreateRouteHash,
} from "./createRoute";

/**
 * Step 6 gate proof. The Create route is gated by the compile-time
 * `import.meta.env.DEV` flag (mock/browser dev runs under the Vite dev
 * server, where DEV is true), so production builds tree-shake the
 * dynamically imported screen out. These tests pin the predicate, the
 * exact hash match, and the App shell's gated dynamic-import structure;
 * the production-bundle string absence is verified by searching the
 * `npm run build` output (see the Step 6 PR evidence).
 */
const SOURCES = import.meta.glob<string>(
  ["/src/**/*.ts", "/src/**/*.tsx", "!/src/**/*.test.ts", "!/src/**/*.test.tsx"],
  { query: "?raw", import: "default", eager: true },
);

function sourceEnding(suffix: string): string {
  const entry = Object.entries(SOURCES).find(([p]) => p.endsWith(suffix));
  expect(entry, suffix).toBeDefined();
  return entry![1];
}

describe("hidden Create route gate", () => {
  it("is enabled only in development builds (covering mock dev)", () => {
    expect(isCreateRouteEnabled({ dev: true, mock: false })).toBe(true);
    expect(isCreateRouteEnabled({ dev: true, mock: true })).toBe(true);
    expect(isCreateRouteEnabled({ dev: false, mock: false })).toBe(false);
    // A production build is never a mock-mode flow (mock lives only
    // under the Vite dev server), so DEV=false stays disabled.
    expect(isCreateRouteEnabled({ dev: false, mock: true })).toBe(false);
  });

  it("matches only the exact hidden-route hashes", () => {
    expect(CREATE_ROUTE_HASH).toBe("#/create");
    expect(isCreateRouteHash("#/create")).toBe(true);
    expect(isCreateRouteHash("#create")).toBe(true);
    expect(isCreateRouteHash("")).toBe(false);
    expect(isCreateRouteHash("#/chat")).toBe(false);
    expect(isCreateRouteHash("#/create/extra")).toBe(false);
    expect(isCreateRouteHash("#/create?prompt=secret")).toBe(false);
  });

  it("App loads Create only via a DEV-gated dynamic import (no static import)", () => {
    const app = sourceEnding("src/App.tsx");
    expect(app).toContain('import("./pages/Create")');
    expect(app).not.toContain('from "./pages/Create"');
    expect(app).toContain("createRouteEnabled");
    expect(app).toContain("isCreateRouteHash");
  });

  it("createRoute gate folds on the compile-time DEV flag", () => {
    const gate = sourceEnding("lib/createRoute.ts");
    expect(gate).toContain("import.meta.env.DEV");
  });

  it("no navigation entry, screen union, or settings surface names Create", () => {
    expect(sourceEnding("components/Sidebar.tsx")).not.toContain("create");
    expect(sourceEnding("lib/screens.ts")).not.toContain("create");
    expect(sourceEnding("pages/Settings.tsx")).not.toContain("create");
    expect(sourceEnding("pages/Chat.tsx")).not.toContain("#/create");
  });
});
