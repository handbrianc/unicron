import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./tests",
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
