import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");
const stateFile = path.join(here, ".compose-state.json");

const APP_PORT = 8081;
const STUB_PORT = 4097;

/** Run a docker compose command against the repo's stack. */
function compose(args: string[]): void {
  execFileSync("docker", ["compose", ...args], {
    cwd: repoRoot,
    stdio: "inherit",
  });
}

export async function globalSetup() {
  // The sandboxed machine misses four Chromium runtime libraries (libatk,
  // libatk-bridge, libatspi, libasound); they are vendored next to the suite
  // so no root access is needed. The test workers fork after this, so the
  // browsers inherit the path.
  const vendoredLibs = path.join(here, ".browser-libs");
  process.env.LD_LIBRARY_PATH = [vendoredLibs, process.env.LD_LIBRARY_PATH]
    .filter(Boolean)
    .join(":");

  // 1. Fresh e2e services (idempotent across runs). One image build covers
  // both services (they share the `unicron-e2e:local` tag).
  compose(["--profile", "e2e", "rm", "-sf", "e2e-app", "stub-opencode"]);
  compose(["--profile", "e2e", "build", "e2e-app", "stub-opencode"]);
  compose(["--profile", "e2e", "up", "-d", "stub-opencode"]);

  // 2. A scratch database — never the `unicron` database. Dropped before the
  // app starts, so the migrations run against a fresh schema every time.
  compose([
    "exec", "-T", "postgres", "psql", "-U", "unicron", "-d", "postgres",
    "-c", "DROP DATABASE IF EXISTS unicron_e2e;",
  ]);
  compose([
    "exec", "-T", "postgres", "psql", "-U", "unicron", "-d", "postgres",
    "-c", "CREATE DATABASE unicron_e2e;",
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
        fs.writeFileSync(
          stateFile,
          JSON.stringify({ serverPort: APP_PORT, stubPort: STUB_PORT }, null, 2),
        );
        return;
      }
      lastError = new Error(`health returned ${response.status}`);
    } catch (error) {
      lastError = error;
    }
    await new Promise((resolve) => setTimeout(resolve, 1_000));
  }
  throw new Error(`the compose stack did not become healthy: ${lastError}`);
}

export default globalSetup;
