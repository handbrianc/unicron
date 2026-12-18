import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");
const stateFile = path.join(here, ".compose-state.json");

export async function globalTeardown() {
  // Stop only the e2e-added services; postgres and nats (the host's
  // development infra) keep running.
  try {
    execFileSync(
      "docker",
      [
        "compose", "--profile", "e2e", "rm", "-sf",
        "e2e-app", "stub-opencode", "e2e-lean-verifier",
      ],
      { cwd: repoRoot, stdio: "inherit" },
    );
  } catch (error) {
    console.error(error);
  }

  // Drop the scratch database the setup exported. Best effort: a failed drop
  // is also cleaned up by the next run's `DROP DATABASE IF EXISTS`. FORCE
  // covers a service that did not stop cleanly above.
  let e2eDatabase: string | undefined;
  try {
    ({ e2eDatabase } = JSON.parse(fs.readFileSync(stateFile, "utf8")) as {
      e2eDatabase?: string;
    });
  } catch {
    // No state file: the setup never got that far (the teardown also runs
    // when the setup failed).
  }
  if (e2eDatabase) {
    try {
      execFileSync(
        "docker",
        [
          "compose", "exec", "-T", "postgres", "psql", "-U", "unicron", "-d", "postgres",
          "-c", `DROP DATABASE IF EXISTS ${e2eDatabase} WITH (FORCE);`,
        ],
        { cwd: repoRoot, stdio: "inherit" },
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
