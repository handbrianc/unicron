/**
 * Global setup for the board e2e suite (tasks 7.2-7.5).
 *
 * Owns the whole stack's lifecycle:
 *  1. builds the binaries + the WASM islands bundle (trunk),
 *  2. starts the stub OpenCode server (SSE feed + transcripts),
 *  3. starts the unicron dashboard against it (ephemeral port, tmp project
 *     = e2e/fixtures/factory, OPENCODE_BASE_URL -> stub, no OpenChamber),
 *  4. writes the discovered ports to e2e/.state.json for the tests.
 */

import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");
const stateFile = path.join(here, ".state.json");

function run(cmd: string, args: string[], cwd = repoRoot) {
  const result = spawnSync(cmd, args, { cwd, stdio: "inherit" });
  if (result.status !== 0) {
    throw new Error(`${cmd} ${args.join(" ")} failed with status ${result.status}`);
  }
}

/** Spawn a child and resolve with its stdout once a line matches. */
function waitLine(cmd: string, args: string[], cwd: string, env: NodeJS.ProcessEnv, match: RegExp, label: string): Promise<{ child: ReturnType<typeof spawn>; port: number }> {
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, args, { cwd, env: { ...process.env, ...env } });
    let buffer = "";
    const timer = setTimeout(
      () => reject(new Error(`${label}: no matching output within 120s`)),
      120_000,
    );
    child.stdout!.on("data", (chunk: Buffer) => {
      buffer += chunk.toString();
      const line = buffer.split("\n").find((l) => match.test(l));
      if (line) {
        clearTimeout(timer);
        const port = Number(line.match(match)![1]);
        resolve({ child, port });
      }
    });
    child.stderr!.on("data", (chunk: Buffer) => {
      buffer += chunk.toString();
      const line = buffer.split("\n").find((l) => match.test(l));
      if (line) {
        clearTimeout(timer);
        const port = Number(line.match(match)![1]);
        resolve({ child, port });
      }
    });
    child.on("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`${label} exited early with code ${code}:\n${buffer}`));
    });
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

  // 1. Build everything the suite needs — scoped to the involved packages so
  // the suite is unaffected by other workspace members' work in progress.
  run("cargo", ["build", "-p", "unicron"]);
  run("cargo", ["build", "-p", "unicron-server", "--example", "stub_opencode"]);
  run("cargo", ["build", "-p", "unicron-server", "--example", "test_server"]);
  run("trunk", ["build"]);

  // 2. Stub OpenCode (SSE feed + message store).
  const stub = await waitLine(
    path.join(repoRoot, "target/debug/examples/stub_opencode"),
    [],
    repoRoot,
    {},
    /stub opencode listening on 127\.0\.0\.1:(\d+)/,
    "stub opencode",
  );

  // 3. The dashboard, pointed at the stub; the factory project is the cwd.
  // The board suite runs the in-memory test server — `unicron serve` runs
  // the persisted stack and requires Postgres + NATS, which this suite
  // deliberately does not need (the compose harness covers that path).
  const server = await waitLine(
    path.join(repoRoot, "target/debug/examples/test_server"),
    [],
    path.join(here, "fixtures/factory"),
    {
      UNICRON_BIND: "127.0.0.1:0",
      OPENCODE_BASE_URL: `http://127.0.0.1:${stub.port}`,
      RUST_LOG: "warn",
    },
    /unicron dashboard listening on http:\/\/127\.0\.0\.1:(\d+)/,
    "unicron server",
  );

  fs.writeFileSync(
    stateFile,
    JSON.stringify({ stubPort: stub.port, serverPort: server.port }, null, 2),
  );

  // Stash the handles for teardown.
  (globalThis as Record<string, unknown>).__e2eChildren = [stub.child, server.child];
}

export default globalSetup;
