import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./tests",
  // full-flow.spec.ts runs against the Compose stack (task 8.1) with its own
  // config (playwright.compose.config.ts); the dev harness runs the rest.
  testMatch: "**/*.spec.ts",
  testIgnore: "**/full-flow.spec.ts",
  timeout: 60_000,
  expect: { timeout: 15_000 },
  globalSetup: "./global-setup.ts",
  globalTeardown: "./global-teardown.ts",
  reporter: [["list"]],
  use: {
    // The concrete port comes from the state file global-setup writes.
    trace: "retain-on-failure",
  },
  // One server pair for the whole suite (global setup owns the lifecycle).
  workers: 1,
  fullyParallel: false,
});
