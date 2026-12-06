import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");

export async function globalTeardown() {
  // Stop only the e2e-added services; postgres and nats (the host's
  // development infra) keep running.
  try {
    execFileSync(
      "docker",
      ["compose", "--profile", "e2e", "rm", "-sf", "e2e-app", "stub-opencode"],
      { cwd: repoRoot, stdio: "inherit" },
    );
  } catch (error) {
    console.error(error);
  }
  try {
    fs.unlinkSync(path.join(here, ".compose-state.json"));
  } catch {
    // already gone
  }
}

export default globalTeardown;
