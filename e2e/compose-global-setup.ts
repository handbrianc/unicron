import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { useVendoredBrowserLibs } from "./tests/helpers";
import { runtimeIdentity } from "./runtime-identity";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");
const stateFile = path.join(here, ".compose-state.json");

// Compose is the single source of truth for the e2e endpoints: these
// fallbacks mirror docker-compose.yml's published ports (its comments point
// back here). A non-default port layout sets E2E_APP_PORT / E2E_STUB_PORT.
const APP_PORT = Number(process.env.E2E_APP_PORT ?? 8081);
const STUB_PORT = Number(process.env.E2E_STUB_PORT ?? 4097);
// One database name for the whole harness; docker-compose.yml's
// DATABASE_URL keeps its own literal, with a comment pointing here.
const e2eDatabase = "unicron_e2e";

/**
 * Seed the bootstrap markers for the compose fixture project: the full-flow
 * e2e runs with the app image's toolchain, but the fixture starts pre-
 * bootstrapped so the shared host directory stays writable by the test
 * runner (the e2e containers run as that same UID/GID, never root).
 */
function seedBootstrapMarkers(project: string) {
  fs.mkdirSync(path.join(project, ".codegraph"), { recursive: true });
  fs.mkdirSync(path.join(project, "openspec"), { recursive: true });
  fs.mkdirSync(path.join(project, "openspec", "specs"), { recursive: true });
  fs.writeFileSync(
    path.join(project, "openspec", "config.yaml"),
    "# Compose fixture OpenSpec configuration\n",
  );
  fs.writeFileSync(
    path.join(project, "opencode.jsonc"),
    JSON.stringify(
      {
        plugins: ["oh-my-opencode-slim"],
        mcp: {
          codegraph: {
            type: "local",
            command: ["codegraph", "serve", "--mcp"],
            enabled: true,
          },
        },
      },
      null,
      2,
    ) + "\n",
  );
  fs.writeFileSync(
    path.join(project, "AGENTS.md"),
    "# Project Agents\n\nProject-specific guidance for the compose fixture project.\n\n<!-- CODEGRAPH_START -->\n## CodeGraph\n<!-- CODEGRAPH_END -->\n",
  );
  // A real git repository with an initial commit: the post-Done project
  // lifecycle archives/refreshes/commits in the fixture project, so git must
  // accept the add and commit commands (not merely a `.git` directory).
  const git = (args: string[]) =>
    execFileSync("git", args, { cwd: project, stdio: "ignore" });
  git(["init", "-q"]);
  git(["add", "-A"]);
  git([
    "-c",
    "user.name=Unicron",
    "-c",
    "user.email=unicron@localhost",
    "commit",
    "-q",
    "-m",
    "fixture baseline",
  ]);
}

/** Run a docker compose command against the repo's stack. */
function compose(args: string[]): void {
  execFileSync("docker", ["compose", ...args], {
    cwd: repoRoot,
    stdio: "inherit",
    env: { ...process.env, ...runtimeIdentity(process.env) },
  });
}

export async function globalSetup() {
  useVendoredBrowserLibs();
  console.log(
    `[compose-e2e] app port ${APP_PORT}, stub port ${STUB_PORT}, database ${e2eDatabase}`,
  );

  // The factory both e2e services share (bind-mounted at /app/factory):
  // the stub's verifier records the suite results into the linked change
  // directory and the app's runner reads them back (record-test-results
  // D1) — one host directory, reset and seeded from the fixture every run
  // so no previous run's results leak into this one. The layout mirrors the
  // image's baked factory (Dockerfile): the fixture's demo-change at
  // `openspec/changes/demo-change`.
  const factoryDir = path.join(here, ".compose-factory");
  fs.rmSync(factoryDir, { recursive: true, force: true });
  fs.mkdirSync(path.join(factoryDir, "openspec", "changes"), { recursive: true });
  // Two change directories: the happy-path flow records its results into
  // `demo-change`; the no-results variant links `demo-change-no-results` so
  // the first test's recorded file cannot leak into it — the variant's
  // verifier must answer ok with nothing recorded (record-test-results D1's
  // failure path).
  for (const change of ["demo-change", "demo-change-no-results"]) {
    fs.cpSync(
      path.join(here, "fixtures", "compose", change),
      path.join(factoryDir, "openspec", "changes", change),
      { recursive: true },
    );
  }
  seedBootstrapMarkers(factoryDir);

  let healthy = false;
  let ready = false;
  try {
    // 1. Fresh e2e services (idempotent across runs). One image build covers
    // all three services (they share the `unicron-e2e:local` tag).
    compose([
      "--profile", "e2e", "rm", "-sf",
      "e2e-app", "stub-opencode", "e2e-lean-verifier",
    ]);
    compose(["--profile", "e2e", "build", "e2e-app", "stub-opencode"]);
    compose(["--profile", "e2e", "up", "-d", "stub-opencode"]);

    // 2. A scratch database — never the `unicron` database. Dropped before the
    // app starts, so the migrations run against a fresh schema every time.
    compose([
      "exec", "-T", "postgres", "psql", "-U", "unicron", "-d", "postgres",
      "-c", `DROP DATABASE IF EXISTS ${e2eDatabase};`,
    ]);
    compose([
      "exec", "-T", "postgres", "psql", "-U", "unicron", "-d", "postgres",
      "-c", `CREATE DATABASE ${e2eDatabase};`,
    ]);

    // 3. The app on the real stack (Postgres + NATS + the stub OpenCode).
    compose(["--profile", "e2e", "up", "-d", "e2e-app"]);

    // 4. Wait for the dashboard (migrations run on boot).
    const deadline = Date.now() + 240_000;
    let lastError: unknown = null;
    while (Date.now() < deadline) {
      try {
        const response = await fetch(`http://127.0.0.1:${APP_PORT}/api/health`);
        if (response.ok) {
          healthy = true;
          break;
        }
        lastError = new Error(`health returned ${response.status}`);
      } catch (error) {
        lastError = error;
      }
      await new Promise((resolve) => setTimeout(resolve, 1_000));
    }
    if (!healthy) {
      throw new Error(`the compose stack did not become healthy: ${lastError}`);
    }

    fs.writeFileSync(
      stateFile,
      JSON.stringify({ serverPort: APP_PORT, e2eDatabase }, null, 2),
    );
    ready = true;
  } finally {
    if (!ready) {
      // A failed step must not leave the e2e services behind: the teardown
      // does not run when the setup fails.
      try {
        compose([
          "--profile", "e2e", "rm", "-sf",
          "e2e-app", "stub-opencode", "e2e-lean-verifier",
        ]);
      } catch (error) {
        console.error(error);
      }
    }
  }
}

export default globalSetup;
