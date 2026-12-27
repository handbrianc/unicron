import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");
const stateFile = path.join(here, ".compose-state.json");
// The shared factory passed to Compose as E2E_FACTORY_DIR (mounted at the
// same absolute path in the containers and used by the host stub).
const factoryDir = path.join(here, ".compose-factory");
const stubPort = Number(process.env.E2E_STUB_PORT ?? 4097);

function composeEnv(): NodeJS.ProcessEnv {
  return {
    ...process.env,
    E2E_FACTORY_DIR: factoryDir,
    E2E_STUB_PORT: String(stubPort),
  };
}

function isAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    // EPERM means the process exists but belongs to another user: still alive
    // for our purposes (though we only ever signal our stored pid).
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

/** Stop the host stub recorded by setup: SIGTERM, then SIGKILL if needed. */
async function stopStub(pid: number): Promise<void> {
  if (!Number.isInteger(pid) || pid <= 0) {
    return;
  }
  if (!isAlive(pid)) {
    return;
  }
  try {
    process.kill(pid, "SIGTERM");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ESRCH") {
      return;
    }
    console.error(error);
  }
  const deadline = Date.now() + 2_000;
  while (Date.now() < deadline) {
    if (!isAlive(pid)) {
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  if (isAlive(pid)) {
    try {
      process.kill(pid, "SIGKILL");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ESRCH") {
        console.error(error);
      }
    }
  }
}

export async function globalTeardown() {
  // Stop only the e2e-added services; postgres and nats (the host's
  // development infra) keep running. The stub OpenCode runs on the host and
  // is stopped below by its recorded pid.
  try {
    execFileSync(
      "docker",
      [
        "compose", "--profile", "e2e", "rm", "-sf",
        "e2e-app", "e2e-lean-verifier",
      ],
      { cwd: repoRoot, stdio: "inherit", env: composeEnv() },
    );
  } catch (error) {
    console.error(error);
  }

  // Read the state exported by setup. No state file means setup never got
  // that far (teardown also runs when setup failed).
  let e2eDatabase: string | undefined;
  let stubPid: number | undefined;
  try {
    ({ e2eDatabase, stubPid } = JSON.parse(fs.readFileSync(stateFile, "utf8")) as {
      e2eDatabase?: string;
      stubPid?: number;
    });
  } catch {
    // No state file.
  }

  if (stubPid !== undefined) {
    await stopStub(stubPid);
  }

  // Drop the scratch database the setup exported. Best effort: a failed drop
  // is also cleaned up by the next run's `DROP DATABASE IF EXISTS`. FORCE
  // covers a service that did not stop cleanly above.
  if (e2eDatabase) {
    try {
      execFileSync(
        "docker",
        [
          "compose", "exec", "-T", "postgres", "psql", "-U", "unicron", "-d", "postgres",
          "-c", `DROP DATABASE IF EXISTS ${e2eDatabase} WITH (FORCE);`,
        ],
        { cwd: repoRoot, stdio: "inherit", env: composeEnv() },
      );
    } catch (error) {
      console.error(error);
    }
  }

  try {
    fs.unlinkSync(stateFile);
  } catch {
    // already gone
  }
}

export default globalTeardown;
