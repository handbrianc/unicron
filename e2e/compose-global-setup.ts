import {
  execFileSync,
  spawn,
  type SpawnOptions,
} from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { useVendoredBrowserLibs } from "./tests/helpers";
import { runtimeIdentity } from "./runtime-identity";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");
const stateFile = path.join(here, ".compose-state.json");
// The shared factory the e2e services and the host stub all use. It is
// passed to Compose as E2E_FACTORY_DIR and mounted at this same absolute
// path in both containers, so the host stub's session-location writes land
// in the same directory the app and lean verifier read (record-test-results
// D1). The factory is seeded from the fixture by this setup; the runtime
// image ships no baked factory fixture. Its demo-change lives at
// `openspec/changes/demo-change`.
const factoryDir = path.join(here, ".compose-factory");
const stubBin = path.join(repoRoot, "target", "debug", "examples", "stub_opencode");

// Compose is the single source of truth for the e2e endpoints: these
// fallbacks mirror docker-compose.yml's published ports (its comments point
// back here). A non-default port layout sets E2E_APP_PORT / E2E_STUB_PORT.
const APP_PORT = Number(process.env.E2E_APP_PORT ?? 8081);
const STUB_PORT = Number(process.env.E2E_STUB_PORT ?? 4097);
// One database name for the whole harness; docker-compose.yml's
// DATABASE_URL keeps its own literal, with a comment pointing here.
const e2eDatabase = "unicron_e2e";

/** Validate a dotted-quad IPv4 address (each octet 0-255). */
function isIPv4(value: string): boolean {
  const octets = value.split(".");
  return (
    octets.length === 4 &&
    octets.every((octet) => /^\d{1,3}$/.test(octet) && Number(octet) <= 255)
  );
}

/**
 * Resolve the Docker-facing host address for the stub server. Containers reach
 * the stub through host.docker.internal, which maps to host-gateway (the same
 * Docker bridge gateway address); binding only that address keeps the
 * unauthenticated stub API off LAN interfaces. E2E_STUB_HOST_IP overrides the
 * discovered bridge gateway address.
 */
function resolveStubHost(): string {
  const override = process.env.E2E_STUB_HOST_IP?.trim();
  let host = override ?? "";
  if (!host) {
    try {
      host = execFileSync(
        "docker",
        [
          "network",
          "inspect",
          "bridge",
          "--format",
          "{{(index .IPAM.Config 0).Gateway}}",
        ],
        { cwd: repoRoot, encoding: "utf8" },
      ).trim();
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      throw new Error(
        `could not discover the Docker bridge gateway address for the host stub (set E2E_STUB_HOST_IP to a Docker-facing host IPv4 address): ${detail}`,
      );
    }
  }
  if (!host || !isIPv4(host)) {
    throw new Error(
      `invalid host stub bind address "${host}" (expected a non-zero IPv4 Docker-facing host address; set E2E_STUB_HOST_IP to override)`,
    );
  }
  if (host === "0.0.0.0") {
    throw new Error(
      "refusing to bind the host stub to 0.0.0.0: set E2E_STUB_HOST_IP to a Docker-facing host IPv4 address",
    );
  }
  return host;
}

/** Recursively chown a fixture tree without following symlinks. */
function chownTree(target: string, uid: number, gid: number): void {
  const stats = fs.lstatSync(target);
  if (stats.isSymbolicLink()) {
    fs.lchownSync(target, uid, gid);
    return;
  }
  fs.chownSync(target, uid, gid);
  if (stats.isDirectory()) {
    for (const entry of fs.readdirSync(target)) {
      chownTree(path.join(target, entry), uid, gid);
    }
  }
}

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
    env: {
      ...process.env,
      ...runtimeIdentity(process.env),
      // Compose interpolates these into the e2e services: the shared
      // factory mount and the host stub's OPENCODE_BASE_URL port. Passing
      // them explicitly keeps the compose stack aligned with the stub this
      // setup builds and spawns.
      E2E_FACTORY_DIR: factoryDir,
      E2E_STUB_PORT: String(STUB_PORT),
    },
  });
}

/** Build the stub OpenCode example binary on the host. */
function buildStub(): void {
  execFileSync(
    "cargo",
    ["build", "-p", "unicron-server", "--example", "stub_opencode"],
    { cwd: repoRoot, stdio: "inherit" },
  );
  if (!fs.existsSync(stubBin)) {
    throw new Error(`stub OpenCode binary was not built at ${stubBin}`);
  }
}

/**
 * Spawn the stub OpenCode on the host as the test-runner identity. It is
 * detached with ignored stdio so it survives the setup process and stays
 * reachable from the e2e containers via host.docker.internal.
 */
function spawnStub(stubHost: string): { pid: number; exited: () => string | null } {
  const identity = runtimeIdentity(process.env);
  // Bind only the Docker bridge gateway address (the same address
  // host.docker.internal maps to via host-gateway): containers reach the stub
  // through host.docker.internal while LAN hosts cannot reach the bridge
  // address. Never bind 0.0.0.0.
  const env = {
    ...process.env,
    ...identity,
    STUB_BIND: `${stubHost}:${STUB_PORT}`,
    // Pause before each successful verdict so transient pre-advance columns
    // stay visible long enough for the E2E assertions to observe them.
    // Failures stay fast.
    STUB_OK_DELAY_MS: "1500",
  };
  const options: SpawnOptions = {
    cwd: repoRoot,
    env,
    detached: true,
    stdio: "ignore",
  };
  // Drop privileges only when this setup runs as root; otherwise the spawn
  // already runs as the test runner.
  if ((process.getuid?.() ?? -1) === 0) {
    options.uid = Number(identity.UNICRON_UID);
    options.gid = Number(identity.UNICRON_GID);
  }
  const child = spawn(stubBin, [], options);
  let exit: string | null = null;
  child.once("error", (error) => {
    exit = `spawn error: ${error.message}`;
  });
  child.once("exit", (code, signal) => {
    exit = signal ? `signal ${signal}` : `exit code ${code}`;
  });
  child.unref();
  if (child.pid === undefined) {
    throw new Error("failed to spawn the stub OpenCode process");
  }
  return { pid: child.pid, exited: () => exit };
}

/** Wait until the host stub answers on its Docker-facing bind address. */
async function waitForStub(
  stubHost: string,
  exited: () => string | null,
): Promise<void> {
  const deadline = Date.now() + 60_000;
  let lastError: unknown = null;
  while (Date.now() < deadline) {
    const exit = exited();
    if (exit) {
      throw new Error(`the stub OpenCode exited before becoming ready (${exit})`);
    }
    try {
      const response = await fetch(
        `http://${stubHost}:${STUB_PORT}/api/session/active`,
      );
      if (response.ok) {
        return;
      }
      lastError = new Error(`stub returned ${response.status}`);
    } catch (error) {
      lastError = error;
    }
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  throw new Error(
    `the stub OpenCode did not respond on ${stubHost}:${STUB_PORT}: ${lastError}`,
  );
}

/** Best-effort stop of a detached stub process. */
function killStub(pid: number): void {
  try {
    process.kill(pid, "SIGTERM");
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code !== "ESRCH") {
      try {
        // Detached children lead their own process group; signal the group
        // if the PID itself cannot be signalled.
        process.kill(-pid, "SIGTERM");
      } catch {
        // best effort
      }
    }
  }
}

export async function globalSetup() {
  useVendoredBrowserLibs();
  const stubHost = resolveStubHost();
  console.log(
    `[compose-e2e] app port ${APP_PORT}, stub ${stubHost}:${STUB_PORT}, database ${e2eDatabase}`,
  );

  // The factory both e2e services and the host stub share (mounted at the
  // same absolute E2E_FACTORY_DIR in the containers): the stub's verifier
  // records the suite results into the linked change directory and the
  // app's runner reads them back (record-test-results D1) — one host
  // directory, reset and seeded from the fixture every run so no previous
  // run's results leak into this one.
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
  // When setup runs as root, the seeded fixture tree is root-owned while the
  // stub and containers run as the resolved non-root identity, so hand the
  // tree to that identity before any process writes into it.
  if ((process.getuid?.() ?? -1) === 0) {
    const identity = runtimeIdentity(process.env);
    chownTree(
      factoryDir,
      Number(identity.UNICRON_UID),
      Number(identity.UNICRON_GID),
    );
  }

  let healthy = false;
  let ready = false;
  let stubPid: number | null = null;
  try {
    // 1. Build and start the stub OpenCode on the host as the test runner.
    buildStub();
    const stub = spawnStub(stubHost);
    stubPid = stub.pid;
    await waitForStub(stubHost, stub.exited);

    // 2. Fresh e2e services (idempotent across runs). One shared image build
    // (`unicron:local`, target `unicron`) covers e2e-app and the lean
    // verifier; there is no separate stub compose service or image.
    compose([
      "--profile", "e2e", "rm", "-sf",
      "e2e-app", "e2e-lean-verifier",
    ]);
    compose(["--profile", "e2e", "build", "e2e-app"]);

    // 3. Ensure the shared infrastructure (postgres + nats from the same
    // image) is up and healthy before the scratch database step below.
    compose(["--profile", "e2e", "up", "-d", "--wait", "postgres", "nats"]);

    // 4. A scratch database — never the `unicron` database. Dropped before the
    // app starts, so the migrations run against a fresh schema every time.
    compose([
      "exec", "-T", "postgres", "psql", "-U", "unicron", "-d", "postgres",
      "-c", `DROP DATABASE IF EXISTS ${e2eDatabase};`,
    ]);
    compose([
      "exec", "-T", "postgres", "psql", "-U", "unicron", "-d", "postgres",
      "-c", `CREATE DATABASE ${e2eDatabase};`,
    ]);

    // 5. The app on the real stack (Postgres + NATS + the lean verifier; the
    // host stub answers through host.docker.internal).
    compose(["--profile", "e2e", "up", "-d", "e2e-app"]);

    // 6. Wait for the dashboard (migrations run on boot).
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
      JSON.stringify({ serverPort: APP_PORT, stubPid, e2eDatabase }, null, 2),
    );
    ready = true;
  } finally {
    if (!ready) {
      // A failed step must not leave the e2e services or the host stub
      // behind: the teardown does not run when the setup fails. The pid is
      // only killed when a stub was actually spawned, and the state file is
      // written only after success, so no pid file leaks on spawn failure.
      if (stubPid !== null) {
        killStub(stubPid);
      }
      try {
        compose([
          "--profile", "e2e", "rm", "-sf",
          "e2e-app", "e2e-lean-verifier",
        ]);
      } catch (error) {
        console.error(error);
      }
    }
  }
}

export default globalSetup;
