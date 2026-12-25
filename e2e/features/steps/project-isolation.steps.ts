import fs from "node:fs";
import path from "node:path";

import { expect } from "@playwright/test";

import {
  Given,
  Then,
  When,
  api,
  boardResponse,
  ensureBoardLoaded,
  factoryDir,
  projectsRoot,
} from "./support";

// --- shared project setup ---------------------------------------------------

Given(
  "two existing projects {string} and {string} on the projects root",
  ({ isolation }, first: string, second: string) => {
    isolation.addProject(first);
    isolation.addProject(second);
  },
);

Given(
  "valid project folders {string} and {string} on the projects root",
  ({ isolation }, first: string, second: string) => {
    isolation.addProject(first);
    isolation.addProject(second);
  },
);

Given(
  "the {string} project holds a change {string} whose proposal says {string}",
  ({ isolation }, alias: string, changeId: string, text: string) => {
    const changeDir = path.join(
      isolation.aliasDir(alias),
      "openspec",
      "changes",
      changeId,
    );
    fs.mkdirSync(changeDir, { recursive: true });
    fs.writeFileSync(path.join(changeDir, "proposal.md"), `# Proposal\n\n${text}\n`);
  },
);

// --- board project strip and switching --------------------------------------

When(
  "the operator activates {string} in the board project strip",
  async ({ isolation, page }, alias: string) => {
    await ensureBoardLoaded(page);
    const project = isolation.projects.get(alias);
    if (!project) {
      throw new Error(`no project seeded for alias "${alias}"`);
    }
    await page.getByTestId(`project-switch-${project.name}`).click();
    await expect(page.getByTestId("project-path")).toContainText(project.dir);
    isolation.activeAlias = alias;
  },
);

Then(
  "the board path names the {string} project",
  async ({ isolation, page }, alias: string) => {
    const dir = isolation.aliasDir(alias);
    await expect(page.getByTestId("project-path")).toContainText(dir);
    const board = await boardResponse();
    expect(board.project).toBe(dir);
  },
);

Then("the board shows no stories from another project", async () => {
  const board = await boardResponse();
  expect(board.tickets).toEqual([]);
});

When(
  "the operator creates a ticket titled {string} in the active project",
  async ({ isolation, page }, title: string) => {
    await page.getByTestId("create-title").fill(title);
    await page.getByRole("button", { name: "Create ticket" }).click();
    await expect(page.locator(".card", { hasText: title })).toBeVisible();
    const board = await boardResponse();
    const ticket = board.tickets.find(
      (candidate: { title: string }) => candidate.title === title,
    );
    if (!ticket) {
      throw new Error(`ticket "${title}" missing from the active board`);
    }
    isolation.lastTicketId = ticket.id;
    isolation.lastTicketTitle = title;
    isolation.lastTicketChangeId = ticket.change_id;
  },
);

When(
  "the operator creates a ticket linked to change {string}",
  async ({ isolation, page }, changeId: string) => {
    const title = "Solo change work";
    await page.getByTestId("create-title").fill(title);
    await page.getByTestId("create-change-id").fill(changeId);
    await page.getByRole("button", { name: "Create ticket" }).click();
    await expect(page.locator(".card", { hasText: title })).toBeVisible();
    const board = await boardResponse();
    const ticket = board.tickets.find(
      (candidate: { change_id: string }) => candidate.change_id === changeId,
    );
    if (!ticket) {
      throw new Error(`ticket linked to change "${changeId}" missing from the board`);
    }
    isolation.lastTicketId = ticket.id;
    isolation.lastTicketTitle = ticket.title;
    isolation.lastTicketChangeId = ticket.change_id;
  },
);

Then(
  "{string} appears only on the {string} board",
  async ({ isolation, page }, title: string, alias: string) => {
    const dir = isolation.aliasDir(alias);
    const board = await boardResponse();
    expect(board.project).toBe(dir);
    const matching = board.tickets.filter(
      (candidate: { title: string }) => candidate.title === title,
    );
    expect(matching).toHaveLength(1);
    expect(matching[0].id).toBe(isolation.lastTicketId);
    const detail = (
      await (
        await api("GET", `/api/tickets/${matching[0].id}`)
      ).json()
    ) as { project: string; change_id: string | null };
    expect(detail.project).toBe(dir);
    expect(detail.change_id).toBe(isolation.lastTicketChangeId);
    await expect(page.locator(".card", { hasText: title })).toBeVisible();
  },
);

Then(
  "the ticket's OpenSpec change directory exists under the {string} project",
  ({ isolation }, alias: string) => {
    const dir = isolation.aliasDir(alias);
    if (!isolation.lastTicketChangeId) {
      throw new Error("no ticket change id was captured");
    }
    expect(
      fs.existsSync(
        path.join(dir, "openspec", "changes", isolation.lastTicketChangeId),
      ),
    ).toBe(true);
  },
);

Then(
  "the board shows {string} and not {string}",
  async ({ page }, shown: string, hidden: string) => {
    await expect(page.locator(".card", { hasText: shown })).toBeVisible();
    await expect(page.locator(".card", { hasText: hidden })).toHaveCount(0);
    const board = await boardResponse();
    expect(
      board.tickets.some((ticket: { title: string }) => ticket.title === shown),
    ).toBe(true);
    expect(
      board.tickets.some((ticket: { title: string }) => ticket.title === hidden),
    ).toBe(false);
  },
);

Then(
  "the board data lists the existing projects with their names and paths",
  ({ isolation }) => {
    return boardResponse().then((board) => {
      const projects = board.projects as Array<{ name: string; path: string }>;
      expect(Array.isArray(projects)).toBe(true);
      for (const alias of ["alpha", "beta"]) {
        const project = isolation.projects.get(alias);
        if (!project) {
          throw new Error(`no project seeded for alias "${alias}"`);
        }
        expect(projects).toContainEqual({
          name: project.name,
          path: project.dir,
        });
      }
      const names = projects.map((project) => project.name);
      expect(names).toEqual([...names].sort());
      for (const project of projects) {
        expect(project.path).toBe(path.join(projectsRoot, project.name));
      }
    });
  },
);

// --- project listing and activation refusals -------------------------------

Given(
  "an invalid project folder, a pending creation folder, and a stray file on the projects root",
  ({ isolation }) => {
    const run = isolation.runId;
    const invalidName = `bad name ${run}`;
    const invalidDir = path.join(projectsRoot, invalidName);
    fs.mkdirSync(invalidDir, { recursive: true });
    isolation.addRawPath(invalidDir);

    const pendingName = `qa-pending-${run}`;
    const pendingDir = path.join(projectsRoot, pendingName);
    fs.mkdirSync(pendingDir, { recursive: true });
    isolation.addRawPath(pendingDir);
    const marker = path.join(
      projectsRoot,
      `.unicron-creation-pending-${pendingName}`,
    );
    fs.writeFileSync(marker, "");
    isolation.addRawPath(marker);

    const strayName = `qa-stray-${run}`;
    const strayFile = path.join(projectsRoot, strayName);
    fs.writeFileSync(strayFile, "");
    isolation.addRawPath(strayFile);

    isolation.ignoredNames.push(invalidName, pendingName, strayName);
  },
);

When("the board data and the project listing API are read", async ({ isolation }) => {
  const listResponse = await api("GET", "/api/projects");
  expect(listResponse.status).toBe(200);
  isolation.projectsList = (await listResponse.json()) as any[];
  isolation.boardData = await boardResponse();
});

Then(
  "both list only the valid project folders sorted by name",
  ({ isolation }) => {
    const list = isolation.projectsList;
    expect(Array.isArray(list)).toBe(true);
    expect(isolation.boardData.projects).toEqual(list);

    const names = list.map((project: { name: string }) => project.name);
    expect(names).toEqual([...names].sort());
    for (const alias of ["alpha", "beta"]) {
      const project = isolation.projects.get(alias);
      if (!project) {
        throw new Error(`no project seeded for alias "${alias}"`);
      }
      expect(names).toContain(project.name);
    }
    for (const ignored of isolation.ignoredNames) {
      expect(names).not.toContain(ignored);
    }
    for (const name of names) {
      expect(name).toMatch(/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/);
    }
  },
);

Then(
  "each listed project path is under the projects root",
  ({ isolation }) => {
    for (const project of isolation.projectsList as Array<{
      name: string;
      path: string;
    }>) {
      expect(project.path).toBe(path.join(projectsRoot, project.name));
    }
  },
);

Given("the operator is on the factory project", async ({ isolation }) => {
  const board = await boardResponse();
  if (board.project !== factoryDir) {
    const response = await api("POST", "/api/projects/factory/activate", {});
    expect(response.status).toBe(200);
  }
  isolation.activeAlias = "factory";
});

When(
  "the operator activates the missing project {string} through the project API",
  async ({ isolation }, name: string) => {
    const missing = `${name}-${isolation.runId}`;
    const response = await api(
      "POST",
      `/api/projects/${encodeURIComponent(missing)}/activate`,
      {},
    );
    isolation.lastResponse = {
      status: response.status,
      body: await response.json(),
    };
  },
);

Then("activation is refused with project_not_found", ({ isolation }) => {
  const result = isolation.lastResponse;
  if (!result) {
    throw new Error("no activation response was captured");
  }
  expect(result.status).toBe(404);
  expect(result.body.code).toBe("project_not_found");
});

Then(
  "the active project remains the factory project",
  async ({ isolation }) => {
    const board = await boardResponse();
    expect(board.project).toBe(factoryDir);
    expect(isolation.activeAlias).toBe("factory");
  },
);

// --- tickets: detail, addressing, refusals, change-id independence ----------

Given(
  "a ticket exists in the active project titled {string}",
  async ({ isolation }, title: string) => {
    const response = await api("POST", "/api/tickets", { title });
    expect(response.status).toBe(201);
    const ticket = (await response.json()) as {
      id: string;
      title: string;
      change_id: string;
    };
    isolation.lastTicketId = ticket.id;
    isolation.lastTicketTitle = title;
    isolation.lastTicketChangeId = ticket.change_id;
  },
);

When(
  "each project creates a ticket titled {string} with no explicit change id",
  async ({ isolation }, title: string) => {
    for (const alias of ["alpha", "beta"]) {
      await isolation.activateByApi(alias);
      const response = await api("POST", "/api/tickets", { title });
      expect(response.status, `create in ${alias}`).toBe(201);
      const ticket = (await response.json()) as {
        id: string;
        change_id: string;
      };
      isolation.ticketsByAlias.set(alias, {
        id: ticket.id,
        changeId: ticket.change_id,
      });
    }
  },
);

Then(
  "each project reserves the change id {string} in its own OpenSpec changes directory",
  ({ isolation }, changeId: string) => {
    for (const alias of ["alpha", "beta"]) {
      const ticket = isolation.ticketsByAlias.get(alias);
      if (!ticket) {
        throw new Error(`no ticket captured for alias "${alias}"`);
      }
      expect(ticket.changeId).toBe(changeId);
      expect(
        fs.existsSync(
          path.join(isolation.aliasDir(alias), "openspec", "changes", changeId),
        ),
      ).toBe(true);
    }
  },
);

Then(
  "neither project's ticket link is affected by the other project",
  async ({ isolation }) => {
    for (const alias of ["alpha", "beta"]) {
      const ticket = isolation.ticketsByAlias.get(alias);
      if (!ticket) {
        throw new Error(`no ticket captured for alias "${alias}"`);
      }
      await isolation.activateByApi(alias);
      const response = await api("GET", `/api/tickets/${ticket.id}`);
      expect(response.status, `detail in ${alias}`).toBe(200);
      const detail = (await response.json()) as {
        project: string;
        change_id: string | null;
      };
      expect(detail.project).toBe(isolation.aliasDir(alias));
      expect(detail.change_id).toBe(ticket.changeId);
    }
  },
);

Then(
  "the ticket detail proposal reads {string}",
  async ({ isolation }, text: string) => {
    const response = await api("GET", `/api/tickets/${isolation.lastTicketId}`);
    expect(response.status).toBe(200);
    const detail = (await response.json()) as {
      proposal: { content: string } | null;
    };
    expect(detail.proposal?.content ?? "").toContain(text);
  },
);

Then(
  "reading that ticket's detail is refused with wrong_project",
  async ({ isolation }) => {
    const response = await api("GET", `/api/tickets/${isolation.lastTicketId}`);
    expect(response.status).toBe(409);
    const body = (await response.json()) as { code: string; message: string };
    expect(body.code).toBe("wrong_project");
    expect(body.message).toContain(isolation.aliasDir("alpha"));
    if (isolation.activeAlias) {
      expect(body.message).toContain(isolation.aliasDir(isolation.activeAlias));
    }
  },
);

Then(
  "the {string} ticket does not appear on the {string} board",
  async ({ isolation, page }, _ticketAlias: string, boardAlias: string) => {
    const board = await boardResponse();
    expect(board.project).toBe(isolation.aliasDir(boardAlias));
    expect(
      board.tickets.some(
        (ticket: { id: string }) => ticket.id === isolation.lastTicketId,
      ),
    ).toBe(false);
    await expect(
      page.locator(`.card[data-ticket-id="${isolation.lastTicketId}"]`),
    ).toHaveCount(0);
  },
);

Then(
  "the ticket detail proposal reads {string} and not {string}",
  async ({ isolation }, present: string, absent: string) => {
    const response = await api("GET", `/api/tickets/${isolation.lastTicketId}`);
    expect(response.status).toBe(200);
    const detail = (await response.json()) as {
      proposal: { content: string } | null;
    };
    const content = detail.proposal?.content ?? "";
    expect(content).toContain(present);
    expect(content).not.toContain(absent);
  },
);

Then(
  "every ticket mutation and read entry point is refused with wrong_project",
  async ({ isolation }) => {
    const id = isolation.lastTicketId;
    if (!id) {
      throw new Error("no ticket was created");
    }
    const attempts: Array<{
      method: "GET" | "POST";
      path: string;
      body?: unknown;
    }> = [
      { method: "GET", path: `/api/tickets/${id}` },
      {
        method: "POST",
        path: `/api/tickets/${id}/advance`,
        body: { to: "proposed" },
      },
      { method: "POST", path: `/api/tickets/${id}/approve`, body: {} },
      {
        method: "POST",
        path: `/api/tickets/${id}/escalate`,
        body: { case: "failing_tests", reason: "cross project" },
      },
      { method: "POST", path: `/api/tickets/${id}/resume`, body: {} },
      { method: "POST", path: `/api/tickets/${id}/stop`, body: {} },
      {
        method: "POST",
        path: `/api/tickets/${id}/sessions`,
        body: { role: "planner" },
      },
      {
        method: "GET",
        path: `/api/tickets/${id}/sessions/ses_unlinked/transcript`,
      },
    ];
    const alphaDir = isolation.aliasDir("alpha");
    const betaDir = isolation.aliasDir("beta");
    for (const attempt of attempts) {
      const response = await api(attempt.method, attempt.path, attempt.body);
      const label = `${attempt.method} ${attempt.path}`;
      expect(response.status, label).toBe(409);
      const body = (await response.json()) as { code: string; message: string };
      expect(body.code, label).toBe("wrong_project");
      expect(body.message, label).toContain(alphaDir);
      expect(body.message, label).toContain(betaDir);
    }
  },
);

Then("the ticket remains unchanged", async ({ isolation }) => {
  const response = await api("GET", `/api/tickets/${isolation.lastTicketId}`);
  expect(response.status).toBe(200);
  const detail = (await response.json()) as {
    status: string;
    blocked: unknown;
    sessions: unknown[];
    project: string;
  };
  expect(detail.status).toBe("idea");
  expect(detail.blocked).toBeNull();
  expect(detail.sessions).toEqual([]);
  expect(detail.project).toBe(isolation.aliasDir("alpha"));
});
