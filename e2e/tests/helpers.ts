/**
 * Shared harness helpers for both suites: the local board suite
 * (board.spec.ts, `.state.json`) and the compose full-flow suite
 * (full-flow.spec.ts, `.compose-state.json`).
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { Page } from "@playwright/test";

/** The e2e directory: the state files, the vendored libs, the fixtures. */
export const e2eDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

/** The state the suite's global setup wrote (the fields vary by profile). */
export interface E2EState {
  serverPort: number;
  /** The second dashboard with UNICRON_TERMINAL=0 disabled (local profile only). */
  disabledServerPort?: number;
  /** The stub OpenCode's published port (local profile only). */
  stubPort?: number;
  /** The scratch database (compose profile only). */
  e2eDatabase?: string;
}

/** Read a state file written by the suite's global setup. */
export function state(fileName: string): E2EState {
  return JSON.parse(fs.readFileSync(path.join(e2eDir, fileName), "utf8")) as E2EState;
}

/** Bind an API helper to a suite's state file (the board's port). */
export function makeApi(fileName: string) {
  const boardUrl = () => `http://127.0.0.1:${state(fileName).serverPort}`;
  return async function api(
    method: "GET" | "POST",
    pathName: string,
    body?: unknown,
  ): Promise<{ status: number; json: () => Promise<unknown> }> {
    const response = await fetch(`${boardUrl()}${pathName}`, {
      method,
      headers: body === undefined ? undefined : { "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    return { status: response.status, json: () => response.json() };
  };
}

/** The card for a ticket id inside a column. */
export const cardInColumn = (page: Page, id: string, column: string) =>
  page.locator(`.column[data-column="${column}"] .card[data-ticket-id="${id}"]`);

/**
 * Point LD_LIBRARY_PATH at the vendored Chromium runtime libraries: the
 * sandboxed machine misses four of them (libatk, libatk-bridge, libatspi,
 * libasound), and they are vendored next to the suite so no root access is
 * needed. The global setups call this before the test workers fork, so the
 * browsers inherit the path.
 */
export function useVendoredBrowserLibs(): void {
  const vendoredLibs = path.join(e2eDir, ".browser-libs");
  process.env.LD_LIBRARY_PATH = [vendoredLibs, process.env.LD_LIBRARY_PATH]
    .filter(Boolean)
    .join(":");
}
