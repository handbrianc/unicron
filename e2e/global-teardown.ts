import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));

export async function globalTeardown() {
  const children = (globalThis as Record<string, unknown>).__e2eChildren as
    | Array<{ kill: (signal?: string) => void }>
    | undefined;
  for (const child of children ?? []) {
    child.kill("SIGTERM");
  }
  try {
    fs.unlinkSync(path.join(here, ".state.json"));
  } catch {
    // already gone
  }
}

export default globalTeardown;
