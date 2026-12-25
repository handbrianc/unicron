/**
 * Shared BDD world and Playwright fixtures for the project-isolation feature
 * files. Scenarios speak in project aliases ("alpha", "beta") so their text
 * stays stable; each run maps those aliases to unique folders under the E2E
 * projects root and tears everything down afterwards, restoring the fixture
 * project binding.
 */

import fs from "node:fs";
import path from "node:path";

import type { Page } from "@playwright/test";
import { expect } from "@playwright/test";
import { createBdd, test as base } from "playwright-bdd";

import { e2eDir, makeApi, state } from "../../tests/helpers";

export const stateFile = ".state.json";
export const api = makeApi(stateFile);
export const projectsRoot = path.join(e2eDir, ".projects");
export const factoryDir = path.join(projectsRoot, "factory");

export const boardUrl = () =>
  `http://127.0.0.1:${state(stateFile).serverPort}`;
export const stubUrl = () => `http://127.0.0.1:${state(stateFile).stubPort!}`;

export interface ProjectRef {
  name: string;
  dir: string;
}

export interface TicketRef {
  id: string;
  changeId: string;
}

export interface ApiResult {
  status: number;
  body: any;
}

let runCounter = 0;

/** A process-unique suffix so scenarios never collide on the shared root. */
function uniqueRunId(): string {
  runCounter += 1;
  return `${Date.now().toString(36)}-${runCounter}-${Math.random()
    .toString(36)
    .slice(2, 6)}`;
}

/** Seed the bootstrap markers a project needs so activating it runs no CLIs. */
export function seedSwitchableProject(project: string): void {
  fs.mkdirSync(path.join(project, ".codegraph"), { recursive: true });
  fs.mkdirSync(path.join(project, ".git"), { recursive: true });
  fs.mkdirSync(path.join(project, "openspec", "specs"), { recursive: true });
  fs.writeFileSync(
    path.join(project, "openspec", "config.yaml"),
    "# Project isolation fixture\n",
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
    "# Project Agents\n\n<!-- CODEGRAPH_START -->\n## CodeGraph\n<!-- CODEGRAPH_END -->\n",
  );
}

/** Navigate to the board and wait for the hydrated island's first refetch. */
export async function gotoHydratedBoard(page: Page): Promise<void> {
  const initialRefresh = page.waitForResponse((response) =>
    response.url().includes("/fn/board"),
  );
  await page.goto(boardUrl());
  await initialRefresh;
}

export async function ensureBoardLoaded(page: Page): Promise<void> {
  if (!page.url().startsWith(boardUrl())) {
    await gotoHydratedBoard(page);
  }
}

export class IsolationWorld {
  readonly runId = uniqueRunId();
  /** Scenario aliases -> actual project folders. */
  readonly projects = new Map<string, ProjectRef>();
  /** Ticket created per project alias (change-id independence scenario). */
  readonly ticketsByAlias = new Map<string, TicketRef>();
  /** Paths created by the scenario, removed in teardown. */
  readonly tempPaths: string[] = [];
  /** Names that must stay out of the project listing. */
  readonly ignoredNames: string[] = [];

  activeAlias: string | null = null;
  lastTicketId: string | null = null;
  lastTicketTitle: string | null = null;
  lastTicketChangeId: string | null = null;
  lastResponse: ApiResult | null = null;
  boardData: any = null;
  projectsList: any[] = [];

  aliasName(alias: string): string {
    if (alias === "factory") {
      return "factory";
    }
    const existing = this.projects.get(alias);
    if (existing) {
      return existing.name;
    }
    return `${alias}-${this.runId}`;
  }

  aliasDir(alias: string): string {
    if (alias === "factory") {
      return factoryDir;
    }
    const project = this.projects.get(alias);
    if (!project) {
      throw new Error(`unknown project alias "${alias}"`);
    }
    return project.dir;
  }

  addProject(alias: string): ProjectRef {
    if (alias === "factory") {
      return { name: "factory", dir: factoryDir };
    }
    const existing = this.projects.get(alias);
    if (existing) {
      return existing;
    }
    const name = this.aliasName(alias);
    const dir = path.join(projectsRoot, name);
    seedSwitchableProject(dir);
    const project = { name, dir };
    this.projects.set(alias, project);
    this.tempPaths.push(dir);
    return project;
  }

  addRawPath(target: string): void {
    this.tempPaths.push(target);
  }

  async activateByApi(alias: string): Promise<void> {
    const name = this.aliasName(alias);
    const response = await api(
      "POST",
      `/api/projects/${encodeURIComponent(name)}/activate`,
      {},
    );
    expect(response.status, `activate ${name}`).toBe(200);
    this.activeAlias = alias;
  }

  async cleanup(): Promise<void> {
    try {
      // Restore the fixture project so the next scenario (or board test)
      // starts from the suite's baseline binding.
      await api("POST", "/api/projects/factory/activate", {});
    } catch {
      // The server may already be gone after a hard failure; still clean up.
    }
    for (const target of this.tempPaths.reverse()) {
      fs.rmSync(target, { recursive: true, force: true });
    }
  }
}

type Fixtures = {
  isolation: IsolationWorld;
};

export const test = base.extend<Fixtures>({
  isolation: async ({}, use) => {
    const world = new IsolationWorld();
    await use(world);
    await world.cleanup();
  },
});

export const { Given, When, Then } = createBdd(test);

export async function boardResponse(): Promise<any> {
  const response = await api("GET", "/api/board");
  expect(response.status).toBe(200);
  return response.json();
}

export async function detailResponse(id: string): Promise<ApiResult> {
  const response = await api("GET", `/api/tickets/${id}`);
  return { status: response.status, body: await response.json() };
}
