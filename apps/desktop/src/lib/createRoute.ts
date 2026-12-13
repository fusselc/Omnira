/**
 * Hidden dev-only Create route gate (Phase 7 Step 6).
 *
 * The route is a plain location-hash route (`#/create`) with no
 * navigation entry, no settings flag, and no command-palette entry. It
 * exists only in development builds: `createRouteEnabled` is the
 * compile-time `import.meta.env.DEV` flag, so a production frontend
 * build tree-shakes the route, its dynamic import, and this gate's
 * strings out of the bundle entirely (docs/phase7-implementation-plan.md
 * Step 6 acceptance).
 *
 * Both supported dev flows have `DEV === true`: `tauri dev` (Vite dev
 * server) and browser mock mode (plain `vite dev`, where the in-memory
 * mock backend is active). Mock mode only ever arises under the Vite
 * dev server, so gating on DEV covers dev *and* mock while keeping the
 * production bundle clean; a production build opened outside Tauri is
 * not a supported flow.
 */

/** Location hash that selects the hidden Create route. */
export const CREATE_ROUTE_HASH = "#/create";

/** True only for the exact hidden-route hashes (never a query-bearing URL). */
export function isCreateRouteHash(hash: string): boolean {
  return hash === CREATE_ROUTE_HASH || hash === "#create";
}

/**
 * Pure gate predicate over build/Mode flags. Development builds (where
 * mock mode lives) enable the route; production builds never do.
 */
export function isCreateRouteEnabled(flags: {
  dev: boolean;
  mock: boolean;
}): boolean {
  // Mock (browser) mode only exists under the Vite dev server, where
  // `dev` is already true; gating on the compile-time DEV flag alone
  // therefore covers both dev flows while letting production builds
  // tree-shake the route out entirely.
  void flags.mock;
  return flags.dev;
}

/**
 * Runtime gate used by the app shell. Folds to `false` at production
 * build time, which is what allows Rollup to drop the Create screen.
 */
export const createRouteEnabled: boolean = import.meta.env.DEV;
