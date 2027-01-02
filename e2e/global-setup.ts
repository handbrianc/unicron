/**
 * Global setup for the board e2e suite (tasks 7.2-7.5).
 *
 * Owns the whole stack's lifecycle:
 *  1. builds the binaries + the WASM islands bundle (trunk),
 *  2. starts the stub OpenCode server (SSE feed + transcripts),
 *  3. starts the unicron dashboard against it (ephemeral port, tmp project
 *     = e2e/fixtures/factory, OPENCODE_BASE_URL -> stub, UNICRON_PROJECTS_ROOT
 *     -> e2e/.projects so pending creation markers can be seeded),
 *  4. writes the discovered ports to e2e/.state.json for the tests.
 */

import {
  execFileSync,
  spawn,
  spawnSync,
  type ChildProcess,
} from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { useVendoredBrowserLibs } from "./tests/helpers";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");
const stateFile = path.join(here, ".state.json");

/**
 * Seed the non-source bootstrap markers the dashboard's project bootstrap
 * expects, so the e2e harness runs without host-side openspec/codegraph CLIs
 * and without touching the checked-in fixture. Integration tests and the
 * live stack cover the real bootstrap path.
 */
function seedBootstrapMarkers(project: string) {
  fs.mkdirSync(path.join(project, ".codegraph"), { recursive: true });
  fs.mkdirSync(path.join(project, "openspec"), { recursive: true });
  fs.mkdirSync(path.join(project, "openspec", "specs"), { recursive: true });
  fs.writeFileSync(
    path.join(project, "openspec", "config.yaml"),
    "# Fixture OpenSpec configuration\n",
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
    "# Project Agents\n\nProject-specific guidance for the board fixture.\n\n<!-- CODEGRAPH_START -->\n## CodeGraph\n<!-- CODEGRAPH_END -->\n",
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

    // 3. The dashboard, pointed at the stub; the factory project is a fresh
    // copy of the fixture seeded with the bootstrap markers. It lives under
    // the projects root as a valid project (`factory`) so the board's project
    // switcher lists it and project-isolation tests can activate it again
    // after switching away. The server is pinned to it with
    // UNICRON_PROJECT_PATH. The board suite runs the in-memory test
    // server — `unicron serve` runs the persisted stack and requires Postgres
    // + NATS, which this suite deliberately does not need (the compose
    // harness covers that path).
    const fixtureDir = path.join(here, "fixtures/factory");
    const projectsRoot = path.join(here, ".projects");
    fs.rmSync(projectsRoot, { recursive: true, force: true });
    fs.mkdirSync(projectsRoot, { recursive: true });
    const factoryDir = path.join(projectsRoot, "factory");
    fs.cpSync(fixtureDir, factoryDir, { recursive: true });
    seedBootstrapMarkers(factoryDir);
    const server = await waitLine(
      path.join(repoRoot, "target/debug/examples/test_server"),
      [],
      factoryDir,
      {
        UNICRON_BIND: "127.0.0.1:0",
        UNICRON_PROJECT_PATH: factoryDir,
        UNICRON_PROJECTS_ROOT: projectsRoot,
        OPENCODE_BASE_URL: `http://127.0.0.1:${stub.port}`,
        RUST_LOG: "warn",
        // The host terminal is enabled by default (unset/blank). Pass an
        // explicit blank so a parent UNICRON_TERMINAL=0/1 cannot disable this
        // profile or lock the persisted opt-out toggle; the disabled profile
        // below explicitly sets "0".
        UNICRON_TERMINAL: "",
      },
      /unicron dashboard listening on http:\/\/127\.0\.0\.1:(\d+)/,
      "unicron server",
      children,
    );

    // 4. The disabled dashboard: a separate fixture copy with an ephemeral
    // port and UNICRON_TERMINAL explicitly disabled (`0`; an empty/blank
    // value now means default-enabled) so the terminal UI/endpoint must stay
    // absent even when the parent environment sets the knob.
    const factoryDisabledDir = path.join(here, ".factory-disabled");
    fs.rmSync(factoryDisabledDir, { recursive: true, force: true });
    fs.cpSync(fixtureDir, factoryDisabledDir, { recursive: true });
    seedBootstrapMarkers(factoryDisabledDir);
    const projectsDisabledRoot = path.join(here, ".projects-disabled");
    fs.rmSync(projectsDisabledRoot, { recursive: true, force: true });
    fs.mkdirSync(projectsDisabledRoot, { recursive: true });
    const disabledServer = await waitLine(
      path.join(repoRoot, "target/debug/examples/test_server"),
      [],
      factoryDisabledDir,
      {
        UNICRON_BIND: "127.0.0.1:0",
        UNICRON_PROJECTS_ROOT: projectsDisabledRoot,
        OPENCODE_BASE_URL: `http://127.0.0.1:${stub.port}`,
        RUST_LOG: "warn",
        UNICRON_TERMINAL: "0",
      },
      /unicron dashboard listening on http:\/\/127\.0\.0\.1:(\d+)/,
      "unicron disabled server",
      children,
    );

    fs.writeFileSync(
      stateFile,
      JSON.stringify(
        {
          stubPort: stub.port,
          serverPort: server.port,
          disabledServerPort: disabledServer.port,
        },
        null,
        2,
      ),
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
