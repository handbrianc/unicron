import { defineConfig } from "@playwright/test";
import { defineBddConfig } from "playwright-bdd";

// Gherkin scenarios from the project-isolation OpenSpec proposal, bound to
// Playwright fixtures and step definitions. bddgen generates runnable specs
// into .features-gen before `npm test`.
const bddTestDir = defineBddConfig({
  features: "./features/**/*.feature",
  steps: "./features/steps/**/*.ts",
});

export default defineConfig({
  projects: [
    {
      name: "dashboard",
      testDir: "./tests",
      testMatch: "**/*.spec.ts",
      // full-flow.spec.ts runs against the Compose stack (task 8.1) with its
      // own config (playwright.compose.config.ts); the dev harness runs the
      // rest.
      testIgnore: "**/full-flow.spec.ts",
    },
    {
      name: "bdd",
      testDir: bddTestDir,
    },
  ],
  timeout: 60_000,
  expect: { timeout: 15_000 },
  globalSetup: "./global-setup.ts",
  globalTeardown: "./global-teardown.ts",
  reporter: [["list"]],
  use: {
    trace: "retain-on-failure",
  },
  // One server pair for the whole suite (global setup owns the lifecycle).
  workers: 1,
  fullyParallel: false,
});
