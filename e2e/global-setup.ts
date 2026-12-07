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

import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { useVendoredBrowserLibs } from "./tests/helpers";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");
const stateFile = path.join(here, ".state.json");

function run(cmd: string, args: string[], cwd = repoRoot) {
  const result = spawnSync(cmd, args, { cwd, stdio: "inherit" });
  if (result.status !== 0) {
    throw new Error(`${cmd} ${args.join(" ")} failed with status ${result.status}`);
  }
}

/** Spawn a child and resolve with its stdout once a complete line matches. */
function waitLine(
  cmd: string,
  args: string[],
  cwd: string,
  env: NodeJS.ProcessEnv,
  match: RegExp,
  label: string,
  children: ChildProcess[],
): Promise<{ child: ChildProcess; port: number }> {
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, args, { cwd, env: { ...process.env, ...env } });
    // Stash immediately: a later failure must be able to kill the child even
    // if this step never resolves.
    children.push(child);
    let buffer = "";
    const timer = setTimeout(
      () => reject(new Error(`${label}: no matching output within 120s`)),
      120_000,
    );
    const onExit = (code: number | null) => {
      cleanup();
      reject(new Error(`${label} exited early with code ${code}:\n${buffer}`));
    };
    const onChunk = (chunk: Buffer) => {
      buffer += chunk.toString();
      // Only newline-terminated segments are candidate lines: a chunk
      // boundary can split a line in half, and matching the trailing partial
      // segment resolved truncated ports. The partial segment stays in the
      // buffer for the next chunk.
      const lastNewline = buffer.lastIndexOf("\n");
      if (lastNewline === -1) {
        return;
      }
      const complete = buffer.slice(0, lastNewline);
      const line = complete.split("\n").find((candidate) => match.test(candidate));
      if (line) {
        cleanup();
        resolve({ child, port: Number(line.match(match)![1]) });
      }
    };
    function cleanup() {
      clearTimeout(timer);
      child.stdout?.off("data", onChunk);
      child.stderr?.off("data", onChunk);
      child.off("exit", onExit);
    }
    child.stdout!.on("data", onChunk);
    child.stderr!.on("data", onChunk);
    child.on("exit", onExit);
  });
}

export async function globalSetup() {
  useVendoredBrowserLibs();

  // Every spawned child goes in here the moment it exists, so a failed step
  // can kill what earlier steps started.
  const children: ChildProcess[] = [];
  let handedOff = false;
  try {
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
      children,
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
      children,
    );

    fs.writeFileSync(
      stateFile,
      JSON.stringify({ stubPort: stub.port, serverPort: server.port }, null, 2),
    );

    // Hand the handles to teardown (it kills them).
    (globalThis as Record<string, unknown>).__e2eChildren = children;
    handedOff = true;
  } finally {
    if (!handedOff) {
      // A failed step must not leave the stub or the server running.
      for (const child of children) {
        child.kill("SIGTERM");
      }
    }
  }
}

export default globalSetup;
