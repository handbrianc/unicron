import { defineConfig } from "@playwright/test";

/**
 * The Compose stack (task 8.1): real Postgres + NATS in containers, the stub
 * OpenCode, and the full factory flow driven by the orchestrator's runners.
 *
 * postgres and nats stay up across runs (they are the host's development
 * infra); teardown removes only the two e2e services. The scratch database
 * `unicron_e2e` is dropped and recreated by the global setup.
 */
export default defineConfig({
  testDir: "./tests",
  testMatch: "full-flow.spec.ts",
  timeout: 180_000,
  expect: { timeout: 20_000 },
  globalSetup: "./compose-global-setup.ts",
  globalTeardown: "./compose-global-teardown.ts",
  reporter: [["list"]],
  // One flow, one stack: the steps run sequentially within the single test.
  workers: 1,
  fullyParallel: false,
});
