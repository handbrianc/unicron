/**
 * Playwright suite for the factory board (tasks 7.2-7.5, plus guided intake
 * on the create form and drill-down — draft-proposal-on-create 3.1/6.1).
 *
 * The stack is owned by global-setup: a stub OpenCode server (SSE feed +
 * transcripts) and the unicron dashboard with an ephemeral port, seeded only
 * through the public API / the UI itself.
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import { expect, test, type Page } from "@playwright/test";

import { cardInColumn, e2eDir, makeApi, state } from "./helpers";

const stateFile = ".state.json";
const projectsRoot = path.join(e2eDir, ".projects");

const boardUrl = () => `http://127.0.0.1:${state(stateFile).serverPort}`;
const stubUrl = () => `http://127.0.0.1:${state(stateFile).stubPort!}`;

const api = makeApi(stateFile);

/**
 * Every test runs against its own freshly activated project so tickets from
 * earlier tests cannot become earlier unfinished work that blocks strict
 * work-order admission (`out_of_order`) for the ticket under test.
 */
const fixtureProjectDir = path.join(e2eDir, "fixtures/factory");
let isolatedProjectDir: string | null = null;

test.beforeEach(async () => {
  const unique = `case-${Date.now().toString(36)}-${Math.random()
    .toString(36)
    .slice(2, 8)}`;
  const dir = path.join(projectsRoot, unique);
  fs.cpSync(fixtureProjectDir, dir, { recursive: true });
  seedSwitchableProject(dir);
  const activated = await api("POST", `/api/projects/${unique}/activate`, {});
  expect(activated.status).toBe(200);
  isolatedProjectDir = dir;
});

test.afterEach(async () => {
  const restored = await api("POST", "/api/projects/factory/activate", {});
  expect(restored.status).toBe(200);
  if (isolatedProjectDir) {
    fs.rmSync(isolatedProjectDir, { recursive: true, force: true });
    isolatedProjectDir = null;
  }
});

/** Seed the bootstrap markers a project needs so activating it runs no CLIs. */
function seedSwitchableProject(project: string): void {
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

/** Turn an isolated fixture copy into a real git repo with a baseline commit. */
function seedGitProject(project: string): void {
  fs.rmSync(path.join(project, ".git"), { recursive: true, force: true });
  const git = (args: string[]) =>
    execFileSync("git", args, { cwd: project, stdio: "ignore" });
  git(["init", "-q"]);
  git(["config", "user.name", "Unicron E2E"]);
  git(["config", "user.email", "unicron@example.test"]);
  git(["add", "-A"]);
  git(["commit", "-q", "-m", "fixture baseline"]);
}

const COLUMNS = [
  "idea",
  "ux_researcher",
  "product_designer",
  "proposed",
  "ready",
  "implementing",
  "frontend_engineer",
  "data_engineer",
  "ai_ml_engineer",
  "platform_engineer",
  "security_engineer",
  "technical_writer",
  "verifying",
  "devops_release_engineer",
  "site_reliability_engineer",
  "support_engineer",
  "privacy_compliance_engineer",
  "done",
  "blocked",
] as const;

const ROLE_LABELS: Partial<Record<(typeof COLUMNS)[number], string>> = {
  ux_researcher: "UX Researcher",
  product_designer: "Product Designer",
  frontend_engineer: "Frontend Engineer",
  data_engineer: "Data Engineer",
  ai_ml_engineer: "AI/ML Engineer",
  platform_engineer: "Platform Engineer",
  security_engineer: "Security Engineer",
  technical_writer: "Technical Writer",
  devops_release_engineer: "DevOps / Release Engineer",
  site_reliability_engineer: "Site Reliability Engineer",
  support_engineer: "Support Engineer",
  privacy_compliance_engineer: "Privacy & Compliance Engineer",
};

async function emitStub(payload: Record<string, unknown>): Promise<void> {
  const response = await fetch(`${stubUrl()}/stub/emit`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(payload),
  });
  expect(response.status).toBe(200);
}

const card = (page: import("@playwright/test").Page, id: string) =>
  page.locator(`.card[data-ticket-id="${id}"]`);

/**
 * Load the board and wait for the hydrated island's first SSE-open board
 * refetch, so live-update assertions start after the event stream connected.
 */
async function gotoHydratedBoard(page: import("@playwright/test").Page): Promise<void> {
  const initialRefresh = page.waitForResponse((response) =>
    response.url().includes("/fn/board"),
  );
  await page.goto(boardUrl());
  await initialRefresh;
}

test.describe("7.2 — the board renders", () => {
  test("all nineteen role-backed columns render server-side, without JS", async ({
    browser,
  }) => {
    // SSR-first: with JavaScript disabled the board must still be readable.
    const context = await browser.newContext({ javaScriptEnabled: false });
    const page = await context.newPage();
    await page.goto(boardUrl());
    for (const column of COLUMNS) {
      const title = ROLE_LABELS[column] ?? column;
      await expect(
        page.locator(`.column[data-column="${column}"] .column-title`),
      ).toContainText(title, { ignoreCase: true });
    }
    // The empty-state hint teaches how tickets are created.
    await expect(page.locator(".empty-hint")).toContainText("No tickets yet");
    await context.close();
  });
});

test.describe("7.3 — live updates over SSE", () => {
  test("a ticket created in the UI and moved via the API moves without reload", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);

    // Create a ticket from the OpenSpec change (proposal on disk) via the UI.
    await page.getByTestId("create-title").fill("search bar");
    await page.getByTestId("create-change-id").fill("add-search");
    await page.getByRole("button", { name: "Create ticket" }).click();
    // Wait for the UI's create request to finish before reading the board.
    await expect(
      page.locator('.column[data-column="proposed"] .card', { hasText: "search bar" }),
    ).toBeVisible();
    const board = await api("GET", "/api/board");
    const tickets = (await board.json()) as {
      tickets: Array<{ id: string; title: string; status: string }>;
    };
    const ticket = tickets.tickets.find((t) => t.title === "search bar")!;
    expect(ticket.status).toBe("proposed");

    // The card appears in the proposed column without a reload (SSE push).
    await expect(cardInColumn(page, ticket.id, "proposed")).toBeVisible();

    // The API moves the ticket (escalate is the gate-free move); the card
    // follows without any page reload.
    const escalated = await api("POST", `/api/tickets/${ticket.id}/escalate`, {
      case: "failing_tests",
      reason: "suite red on main",
    });
    expect(escalated.status).toBe(200);
    await expect(cardInColumn(page, ticket.id, "blocked")).toBeVisible();
    await expect(card(page, ticket.id)).toHaveClass(/card-blocked/);
    await expect(card(page, ticket.id)).toContainText("failing tests");
    await expect(card(page, ticket.id)).toContainText("suite red on main");
    await expect(page.locator(".detail")).toHaveCount(0);
  });

  test("an open drill-down follows external API state changes without reopening or reload", async ({
    page,
  }) => {
    const created = await api("POST", "/api/tickets", { title: "live drill-down work" });
    expect(created.status).toBe(201);
    const { id } = (await created.json()) as { id: string };

    await gotoHydratedBoard(page);
    await expect(cardInColumn(page, id, "idea")).toBeVisible();

    await card(page, id).locator(".card-title").click();
    const detail = page.locator(".detail");
    await expect(detail).toBeVisible();
    await expect(detail.locator(".detail-head .chip")).toHaveText("idea");
    await expect(detail.locator(".escalation")).toHaveCount(0);

    // The ticket changes outside the page; the already-open drawer and card
    // update in place from the live event.
    const escalated = await api("POST", `/api/tickets/${id}/escalate`, {
      case: "failing_tests",
      reason: "suite red while the drawer is open",
      evidence: ["test.log"],
    });
    expect(escalated.status).toBe(200);

    await expect(detail).toBeVisible();
    await expect(detail.locator(".detail-head .chip")).toHaveText("blocked");
    const escalation = detail.locator(".escalation");
    await expect(escalation).toBeVisible();
    await expect(escalation).toContainText("Blocked — failing tests");
    await expect(escalation).toContainText("suite red while the drawer is open");
    await expect(escalation.locator(".evidence")).toContainText("test.log");

    const blockedCard = cardInColumn(page, id, "blocked");
    await expect(blockedCard).toBeVisible();
    await expect(card(page, id)).toHaveClass(/card-blocked/);
    await expect(card(page, id)).toContainText("failing tests");
    await expect(card(page, id)).toContainText("suite red while the drawer is open");

    // Resuming via the API likewise refreshes the same open drawer: the
    // escalation clears and the status returns to idea.
    const resumed = await api("POST", `/api/tickets/${id}/resume`, {});
    expect(resumed.status).toBe(200);
    await expect(detail.locator(".detail-head .chip")).toHaveText("idea");
    await expect(detail.locator(".escalation")).toHaveCount(0);
    await expect(cardInColumn(page, id, "idea")).toBeVisible();
    await expect(cardInColumn(page, id, "blocked")).toHaveCount(0);
    await expect(card(page, id)).not.toHaveClass(/card-blocked/);
  });

  test("a state change during the initial open is revalidated", async ({ page }) => {
    const created = await api("POST", "/api/tickets", { title: "pending open work" });
    const { id } = (await created.json()) as { id: string };
    await gotoHydratedBoard(page);
    await expect(cardInColumn(page, id, "idea")).toBeVisible();

    let release!: () => void;
    let captured!: () => void;
    const held = new Promise<void>((resolve) => { release = resolve; });
    const responseCaptured = new Promise<void>((resolve) => { captured = resolve; });
    let first = true;
    await page.route("**/fn/ticket_detail", async (route) => {
      if (!first) {
        await route.continue();
        return;
      }
      first = false;
      const response = await route.fetch();
      captured();
      await held;
      await route.fulfill({ response });
    });

    try {
      await card(page, id).locator(".card-title").click();
      await responseCaptured;
      const escalated = await api("POST", `/api/tickets/${id}/escalate`, {
        case: "failing_tests",
        reason: "changed during open",
      });
      expect(escalated.status).toBe(200);
      await expect(cardInColumn(page, id, "blocked")).toBeVisible();
      release();
      await expect(page.locator(".detail .detail-head .chip")).toHaveText("blocked");
      await expect(page.locator(".detail .escalation")).toContainText("changed during open");
    } finally {
      release();
    }
  });

  for (const staleError of [false, true]) {
    test(`a stale refresh ${staleError ? "error" : "response"} cannot affect a reopened drawer`, async ({ page }) => {
      const created = await api("POST", "/api/tickets", { title: `reopened drawer ${staleError}` });
      const { id } = (await created.json()) as { id: string };
      await gotoHydratedBoard(page);
      await expect(cardInColumn(page, id, "idea")).toBeVisible();

      let completed = 0;
      let holdNext = false;
      let holdFollowup = false;
      let release!: () => void;
      let captured!: () => void;
      let releaseFollowup!: () => void;
      let capturedFollowup!: () => void;
      const held = new Promise<void>((resolve) => { release = resolve; });
      const responseCaptured = new Promise<void>((resolve) => { captured = resolve; });
      const followupHeld = new Promise<void>((resolve) => { releaseFollowup = resolve; });
      const followupCaptured = new Promise<void>((resolve) => { capturedFollowup = resolve; });
      await page.route("**/fn/ticket_detail", async (route) => {
        if (holdNext) {
          holdNext = false;
          const response = await route.fetch();
          captured();
          await held;
          if (staleError) {
            await route.fulfill({ status: 500, body: "stale error" });
          } else {
            await route.fulfill({ response });
          }
        } else if (holdFollowup) {
          holdFollowup = false;
          const response = await route.fetch();
          capturedFollowup();
          await followupHeld;
          await route.fulfill({ response });
        } else {
          await route.continue();
          completed++;
        }
      });

      try {
        await card(page, id).locator(".card-title").click();
        await expect(page.locator(".detail .detail-head .chip")).toHaveText("idea");
        await expect.poll(() => completed).toBeGreaterThanOrEqual(2);

        holdNext = true;
        const escalated = await api("POST", `/api/tickets/${id}/escalate`, {
          case: "failing_tests",
          reason: "stale refresh",
        });
        expect(escalated.status).toBe(200);
        await responseCaptured;
        await page.locator(".detail button.close").click();
        const resumed = await api("POST", `/api/tickets/${id}/resume`, {});
        expect(resumed.status).toBe(200);
        await expect(cardInColumn(page, id, "idea")).toBeVisible();
        await card(page, id).locator(".card-title").click();
        await expect(page.locator(".detail .detail-head .chip")).toHaveText("idea");
        await expect.poll(() => completed).toBeGreaterThanOrEqual(3);

        holdFollowup = true;
        release();
        await followupCaptured;
        await expect(page.locator(".detail .detail-head .chip")).toHaveText("idea");
        await expect(page.locator(".detail .escalation")).toHaveCount(0);
      } finally {
        release();
        releaseFollowup();
      }
    });
  }

  test("a state change with no drill-down open updates the card without opening the pane", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);

    const created = await api("POST", "/api/tickets", { title: "closed drawer work" });
    expect(created.status).toBe(201);
    const { id } = (await created.json()) as { id: string };
    await expect(cardInColumn(page, id, "idea")).toBeVisible();
    await expect(page.locator(".detail")).toHaveCount(0);

    const escalated = await api("POST", `/api/tickets/${id}/escalate`, {
      case: "failing_tests",
      reason: "no drawer is open",
    });
    expect(escalated.status).toBe(200);

    await expect(cardInColumn(page, id, "blocked")).toBeVisible();
    await expect(card(page, id)).toHaveClass(/card-blocked/);
    await expect(card(page, id)).toContainText("failing tests");
    await expect(card(page, id)).toContainText("no drawer is open");
    await expect(page.locator(".detail")).toHaveCount(0);
  });

  test("a rapid burst of API state changes converges on the latest state", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);

    const created = await api("POST", "/api/tickets", { title: "burst work" });
    expect(created.status).toBe(201);
    const { id } = (await created.json()) as { id: string };
    await expect(cardInColumn(page, id, "idea")).toBeVisible();

    await card(page, id).locator(".card-title").click();
    const detail = page.locator(".detail");
    await expect(detail).toBeVisible();
    await expect(detail.locator(".detail-head .chip")).toHaveText("idea");

    // A tight escalate → resume → escalate sequence, with no intermediate UI
    // waits: the board and open drawer must coalesce and land on the latest
    // state rather than an older snapshot.
    const first = await api("POST", `/api/tickets/${id}/escalate`, {
      case: "failing_tests",
      reason: "burst first blocker",
    });
    expect(first.status).toBe(200);
    const resumed = await api("POST", `/api/tickets/${id}/resume`, {});
    expect(resumed.status).toBe(200);
    const latest = await api("POST", `/api/tickets/${id}/escalate`, {
      case: "contradictory_requirements",
      reason: "burst latest blocker",
    });
    expect(latest.status).toBe(200);

    const blockedCard = cardInColumn(page, id, "blocked");
    await expect(blockedCard).toBeVisible();
    await expect(card(page, id)).toHaveClass(/card-blocked/);
    await expect(card(page, id)).toContainText("contradictory requirements");
    await expect(card(page, id)).toContainText("burst latest blocker");
    await expect(card(page, id)).not.toContainText("burst first blocker");
    await expect(cardInColumn(page, id, "idea")).toHaveCount(0);

    await expect(detail.locator(".detail-head .chip")).toHaveText("blocked");
    const escalation = detail.locator(".escalation");
    await expect(escalation).toContainText("Blocked — contradictory requirements");
    await expect(escalation).toContainText("burst latest blocker");
    await expect(escalation).not.toContainText("burst first blocker");
  });

  test("the active-work indicator tracks the session's generating state", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);

    // Seed a ticket + an agent session through the API.
    const created = await api("POST", "/api/tickets", { title: "generating work" });
    expect(created.status).toBe(201);
    const { id } = (await created.json()) as { id: string };
    const session = await api("POST", `/api/tickets/${id}/sessions`, {});
    expect(session.status).toBe(201);
    const { session_id: sessionId } = (await session.json()) as { session_id: string };

    await expect(cardInColumn(page, id, "idea")).toBeVisible();
    await expect(card(page, id).locator(".dot.active")).toHaveCount(0);

    // The stub reports the session is generating; the card lights up.
    await emitStub({ session_id: sessionId, status: "busy" });
    await expect(card(page, id).locator(".dot.active")).toBeVisible();

    // And back to idle: the indicator goes away again.
    await emitStub({ session_id: sessionId, status: "idle" });
    await expect(card(page, id).locator(".dot.active")).toHaveCount(0);
  });
});

test.describe("3.1/6.1 — guided intake on create", () => {
  test("a ticket created with intake lands in idea and its drill-down shows the intake", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);

    // The intake fields ride along with the existing create flow; no change
    // id is given, so the server derives and reserves one.
    await page.getByTestId("create-title").fill("guided work");
    await page.getByTestId("create-goal").fill("Ship a faster search");
    await page
      .getByTestId("create-constraints")
      .fill("No new dependencies\nKeep the v0 look");
    await page
      .getByTestId("create-acceptance")
      .fill("Search under 100 ms\nBoard still renders without JS");
    await page.getByRole("button", { name: "Create ticket" }).click();

    const ideaCard = page.locator('.column[data-column="idea"] .card', {
      hasText: "guided work",
    });
    await expect(ideaCard).toBeVisible();

    // The drill-down shows the goal and both one-per-line lists.
    await ideaCard.locator(".card-title").click();
    const detail = page.locator(".detail");
    await expect(detail).toBeVisible();
    const intake = detail.locator("section.intake");
    await expect(intake.locator(".intake-goal")).toHaveText("Ship a faster search");
    await expect(
      intake.locator(".intake-group", { hasText: "Constraints" }).locator("li"),
    ).toHaveText(["No new dependencies", "Keep the v0 look"]);
    await expect(
      intake.locator(".intake-group", { hasText: "Acceptance criteria" }).locator("li"),
    ).toHaveText(["Search under 100 ms", "Board still renders without JS"]);
  });

  test("a create without intake still works and shows no intake section", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);

    // No change id, no intake: the existing flow is unchanged.
    await page.getByTestId("create-title").fill("plain work");
    await page.getByRole("button", { name: "Create ticket" }).click();

    const ideaCard = page.locator('.column[data-column="idea"] .card', {
      hasText: "plain work",
    });
    await expect(ideaCard).toBeVisible();

    await ideaCard.locator(".card-title").click();
    const detail = page.locator(".detail");
    await expect(detail).toBeVisible();
    // All-empty intake stores as no intake: nothing new in the drill-down.
    await expect(detail.locator("section.intake")).toHaveCount(0);
  });
});

test.describe("7.4 — drill-down, docs, sessions, transcript", () => {
  test("drill-down shows proposal, supplemental docs, sessions and deep links", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);

    const created = await api("POST", "/api/tickets", {
      title: "documented work",
      change_id: "add-search",
    });
    const { id } = (await created.json()) as { id: string };
    await expect(cardInColumn(page, id, "proposed")).toBeVisible();

    // Click the card title (the card body carries action buttons).
    await card(page, id).locator(".card-title").click();
    const detail = page.locator(".detail");
    await expect(detail).toBeVisible();

    // The proposal renders from the OpenSpec change directory.
    await expect(detail).toContainText("Search bar proposal");
    await expect(detail).toContainText("INVEST format");

    // Supplemental docs are listed (proposal.md excluded) and expandable.
    // Sorted by name (deterministic read_dir order).
    await expect(detail.locator(".doc-details summary")).toHaveText([
      "checklist.md",
      "design.md",
    ]);
    await detail.locator(".doc-details summary", { hasText: "design.md" }).click();
    await expect(detail.locator(".doc-details", { hasText: "design.md" })).toContainText(
      "filters cards by title",
    );

    // Start a session from the UI; it shows up with its role.
    await detail.getByRole("button", { name: "Start session" }).click();
    const sessionRow = detail.locator(".session");
    await expect(sessionRow).toHaveCount(1);
    await expect(sessionRow).toContainText("gatekeeper");
    const link = sessionRow.locator("a.link");
    // Same-origin deep link: the session opens through the dashboard's own
    // OpenCode proxy under its `/opencode/` UI mount, never the stub's
    // published address (service-proxy / session-linkage).
    await expect(link).toHaveAttribute("href", /^\/opencode\/\?session=/);
    const href = await link.getAttribute("href");
    // The link opens a new tab (target="_blank") on the board's origin; the
    // proxied stub upstream renders the session page.
    const [sessionPage] = await Promise.all([
      page.context().waitForEvent("page"),
      link.click(),
    ]);
    await expect(sessionPage.locator("#stub-session-page")).toContainText(
      sessionIdFrom(href!),
    );
    await expect(sessionPage).toHaveURL(`${boardUrl()}${href}`);
    await expect(sessionPage.locator("body")).toHaveAttribute("data-stub-started", "true");

    // The transcript pane opens (passive read; empty at first).
    await sessionRow.getByRole("button", { name: "Transcript" }).click();
    const transcript = page.locator(".transcript");
    await expect(transcript).toBeVisible();
    await expect(transcript).toContainText("No messages yet");

    // Live transcript: the stub emits an assistant message; the pane
    // refetches on the SSE hint without any reload.
    await emitStub({ session_id: sessionIdFrom(href!), text: "hello from the stub" });
    await expect(transcript).toContainText("hello from the stub");
    await expect(transcript.locator(".msg-assistant .msg-role")).toHaveText("assistant");
  });

  test("transcript shows model and effort and model switches", async ({ page }) => {
    await gotoHydratedBoard(page);

    const created = await api("POST", "/api/tickets", { title: "model effort transcript" });
    const { id } = (await created.json()) as { id: string };
    const opened = await api("POST", `/api/tickets/${id}/sessions`, {});
    const { session_id: sessionId } = (await opened.json()) as { session_id: string };

    await card(page, id).locator(".card-title").click();
    const detail = page.locator(".detail");
    await detail.getByRole("button", { name: "Transcript" }).click();
    const transcript = page.locator(".transcript");
    await expect(transcript).toBeVisible();
    await expect(transcript).toContainText("No messages yet");

    const modelA = { providerID: "litellm", id: "model-a", variant: "low" };
    const modelB = { providerID: "anthropic", id: "claude-sonnet-4", variant: "high" };

    await emitStub({
      session_id: sessionId,
      model_switch: {
        model: modelA,
        previous: {
          providerID: "litellm",
          id: "deepseek-ai/DeepSeek-V4-Flash",
          variant: "default",
        },
      },
    });
    await emitStub({ session_id: sessionId, text: "first reply", model: modelA });
    await expect(transcript).toContainText("first reply");

    const firstAssistant = transcript.locator(".msg-assistant").first();
    await expect(firstAssistant.locator(".msg-model")).toHaveText("litellm/model-a");
    await expect(firstAssistant.locator(".msg-effort")).toHaveText("effort: low");
    const firstSwitch = transcript.locator(".msg-model-switched").first();
    await expect(firstSwitch).toContainText("from");
    await expect(firstSwitch).toContainText("litellm/deepseek-ai/DeepSeek-V4-Flash");
    await expect(firstSwitch).toContainText("default");
    await expect(firstSwitch).toContainText("→");
    await expect(firstSwitch).toContainText("litellm/model-a");
    await expect(firstSwitch).toContainText("low");

    await emitStub({
      session_id: sessionId,
      model_switch: { model: modelB, previous: modelA },
    });
    await emitStub({ session_id: sessionId, text: "second reply", model: modelB });
    await expect(transcript).toContainText("second reply");

    const switches = transcript.locator(".msg-model-switched");
    await expect(switches).toHaveCount(2);
    const secondSwitch = switches.first();
    await expect(secondSwitch).toContainText("from");
    await expect(secondSwitch).toContainText("litellm/model-a");
    await expect(secondSwitch).toContainText("low");
    await expect(secondSwitch).toContainText("anthropic/claude-sonnet-4");
    await expect(secondSwitch).toContainText("high");

    const secondAssistant = transcript.locator(".msg-assistant").first();
    await expect(secondAssistant.locator(".msg-model")).toHaveText("anthropic/claude-sonnet-4");
    await expect(secondAssistant.locator(".msg-effort")).toHaveText("effort: high");
  });

  test("session rows show model, effort, and persisted closed state", async ({ page }) => {
    await gotoHydratedBoard(page);

    const created = await api("POST", "/api/tickets", { title: "session badges" });
    const { id } = (await created.json()) as { id: string };
    const variant = await api("POST", `/api/tickets/${id}/sessions`, {
      model: "litellm/deepseek-ai/DeepSeek-V4-Flash#high",
    });
    expect(variant.status).toBe(201);
    const defaultEffort = await api("POST", `/api/tickets/${id}/sessions`, {
      model: "anthropic/claude-sonnet-4",
    });
    expect(defaultEffort.status).toBe(201);
    const modelless = await api("POST", `/api/tickets/${id}/sessions`, {});
    expect(modelless.status).toBe(201);

    await card(page, id).locator(".card-title").click();
    const detail = page.locator(".detail");
    await expect(detail).toBeVisible();
    const rows = detail.locator(".session");
    await expect(rows).toHaveCount(3);

    await expect(rows.nth(0).locator(".session-model")).toHaveText(
      "litellm/deepseek-ai/DeepSeek-V4-Flash",
    );
    await expect(rows.nth(0).locator(".session-effort")).toHaveText("effort: high");
    await expect(rows.nth(1).locator(".session-model")).toHaveText(
      "anthropic/claude-sonnet-4",
    );
    await expect(rows.nth(1).locator(".session-effort")).toHaveText("effort: default");
    await expect(rows.nth(2).locator(".session-model-unknown")).toHaveText("model unknown");
    await expect(rows.nth(0).locator(".session-state")).toHaveText("idle");
    await expect(rows.locator("a.link")).toHaveCount(3);

    const stopped = await api("POST", `/api/tickets/${id}/stop`, {});
    expect(stopped.status).toBe(200);
    await expect(rows.nth(0).locator(".session-state")).toHaveText("closed");
    await expect(rows.nth(1).locator(".session-state")).toHaveText("closed");
    await expect(rows.nth(2).locator(".session-state")).toHaveText("closed");
    await expect(rows.locator("a.link")).toHaveCount(0);

    // Reload the board and reopen the drill-down: persisted closure and the
    // recorded model/effort still render, without dead OpenCode deep links.
    await page.reload();
    await card(page, id).locator(".card-title").click();
    const reloaded = page.locator(".detail .session");
    await expect(reloaded).toHaveCount(3);
    await expect(reloaded.nth(0).locator(".session-state")).toHaveText("closed");
    await expect(reloaded.nth(0).locator(".session-model")).toHaveText(
      "litellm/deepseek-ai/DeepSeek-V4-Flash",
    );
    await expect(reloaded.nth(0).locator(".session-effort")).toHaveText("effort: high");
    await expect(reloaded.locator("a.link")).toHaveCount(0);
  });

  test("tool and subagent output stream into the transcript pane", async ({ page }) => {
    await gotoHydratedBoard(page);

    const created = await api("POST", "/api/tickets", { title: "streaming work" });
    const { id } = (await created.json()) as { id: string };
    const opened = await api("POST", `/api/tickets/${id}/sessions`, {});
    const { session_id: sessionId } = (await opened.json()) as { session_id: string };

    await card(page, id).locator(".card-title").click();
    const detail = page.locator(".detail");
    await detail.getByRole("button", { name: "Transcript" }).click();
    const transcript = page.locator(".transcript");
    await expect(transcript).toBeVisible();
    await expect(transcript).toContainText("No messages yet");

    // A running shell tool appears with its input; its output grows through
    // passive polling (shell_append emits no SSE event).
    await emitStub({
      session_id: sessionId,
      tool_start: {
        name: "shell",
        input: { command: "echo hi" },
        shell_id: "sh_e2e_live",
        tool_id: "call_e2e",
      },
    });
    const tool = transcript.locator('.part-tool[data-status="running"]');
    await expect(tool).toContainText("shell");
    await expect(tool).toContainText("echo hi");

    await emitStub({
      session_id: sessionId,
      shell_append: { shell_id: "sh_e2e_live", text: "first line\n" },
    });
    await expect(tool.locator(".part-output")).toContainText("first line", { timeout: 5000 });
    await emitStub({
      session_id: sessionId,
      shell_append: { shell_id: "sh_e2e_live", text: "second line\n" },
    });
    await expect(tool.locator(".part-output")).toContainText("second line", { timeout: 5000 });

    // Completion replaces the running block with the completed result.
    await emitStub({
      session_id: sessionId,
      tool_finish: { tool_id: "call_e2e", output: "final output" },
    });
    const completed = transcript.locator('.part-tool[data-status="completed"]');
    await expect(completed).toContainText("final output");

    // A subagent block embeds the child session transcript, which updates
    // as the child session streams text.
    const childId = "ses_child_e2e_1";
    await emitStub({
      session_id: sessionId,
      subagent_start: {
        agent: "General",
        description: "run child work",
        prompt: "do child work",
        child_session_id: childId,
      },
    });
    const subagent = transcript.locator(".part-subagent").last();
    await expect(subagent).toContainText("General");
    await expect(subagent).toContainText("run child work");

    await emitStub({ session_id: childId, text: "child streaming output" });
    await expect(subagent.locator(".subagent-messages")).toContainText(
      "child streaming output",
      { timeout: 5000 },
    );
  });

  test("changed files drill-down loads a file list and side-by-side diff", async ({
    page,
  }) => {
    const project = isolatedProjectDir;
    expect(project).not.toBeNull();
    seedGitProject(project!);
    // Keep the CodeGraph bootstrap marker in AGENTS.md: ticket creation runs
    // project bootstrap, and removing the block would make it try to invoke
    // the host `codegraph` CLI (absent on CI browser runners).
    fs.writeFileSync(
      path.join(project!, "AGENTS.md"),
      "# Changed\n\nUpdated line for diff.\n\n<!-- CODEGRAPH_START -->\n## CodeGraph\n<!-- CODEGRAPH_END -->\n",
    );
    fs.writeFileSync(path.join(project!, "notes.txt"), "brand new file\n");

    await gotoHydratedBoard(page);
    const created = await api("POST", "/api/tickets", {
      title: "changed files work",
      change_id: "add-search",
    });
    const createdBody = await created.json();
    expect(created.status, JSON.stringify(createdBody)).toBe(201);
    const { id } = createdBody as { id: string };
    await expect(cardInColumn(page, id, "proposed")).toBeVisible();

    await card(page, id).locator(".card-title").click();
    const detail = page.locator(".detail");
    await expect(detail.getByTestId("changed-files")).toBeVisible();
    await detail.getByTestId("changed-files-load").click();
    await expect(detail.getByTestId("changed-file")).toHaveCount(2);

    await detail
      .getByTestId("changed-file")
      .filter({ hasText: "AGENTS.md" })
      .click();
    const diff = detail.getByTestId("diff-view");
    await expect(diff).toBeVisible();
    await expect(diff.locator(".diff-table")).toBeVisible();
    await expect(
      diff.getByTestId("diff-line-old").filter({ hasText: "# Project Agents" }),
    ).toBeVisible();
    await expect(
      diff.getByTestId("diff-line-old").filter({ hasText: "Updated line" }),
    ).toHaveCount(0);
    await expect(
      diff.getByTestId("diff-line-new").filter({ hasText: "Updated line" }),
    ).toBeVisible();

    await detail
      .getByTestId("changed-file")
      .filter({ hasText: "notes.txt" })
      .click();
    await expect(diff).toContainText("brand new file");
  });

  test("a ticket without a proposal shows the missing-proposal state", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);

    const created = await api("POST", "/api/tickets", {
      title: "no proposal yet",
      change_id: "split-later",
    });
    const { id } = (await created.json()) as { id: string };
    await expect(cardInColumn(page, id, "idea")).toBeVisible();
    await expect(card(page, id).locator(".chip.warn")).toContainText("no proposal");

    await card(page, id).locator(".card-title").click();
    const detail = page.locator(".detail");
    await expect(detail.locator(".missing-proposal")).toContainText(
      "requires an approved OpenSpec proposal",
    );
    // The factory rule is a working link served by the dashboard — never a
    // file:// path (browsers refuse file:// navigation from an http page).
    await expect(detail.locator(".missing-proposal")).toContainText(
      "openspec/config.yaml",
    );
    await expect(
      detail.locator(".missing-proposal a.link"),
    ).toHaveAttribute("href", "/api/files/openspec/config.yaml");
  });
});

test.describe("project creation progress", () => {
  test("an idle board discovers and clears a creation started elsewhere", async ({ page }) => {
    const unique = `discovery-${Date.now().toString(36)}-${Math.random()
      .toString(36)
      .slice(2, 6)}`;
    const projectDir = path.join(projectsRoot, unique);
    const marker = path.join(projectsRoot, `.unicron-creation-pending-${unique}`);

    try {
      const initialRefresh = page.waitForResponse((response) =>
        response.url().includes("/fn/board"),
      );
      await page.goto(boardUrl());
      await initialRefresh;
      const panel = page.getByTestId("project-creation-progress");
      await expect(panel).toHaveCount(0);

      fs.mkdirSync(projectDir, { recursive: true });
      fs.writeFileSync(marker, "");
      await expect(panel).toHaveAttribute("data-state", "paused", { timeout: 10_000 });
      await expect(panel).toContainText(unique);

      fs.rmSync(marker, { force: true });
      await expect(panel).toHaveCount(0, { timeout: 10_000 });
    } finally {
      fs.rmSync(projectDir, { recursive: true, force: true });
      fs.rmSync(marker, { force: true });
    }
  });

  test("a pending folder shows its paused step, follows markers without reload, and clears when removed", async ({
    page,
  }) => {
    const unique = `progress-${Date.now().toString(36)}-${Math.random()
      .toString(36)
      .slice(2, 6)}`;
    const projectDir = path.join(projectsRoot, unique);
    const marker = path.join(projectsRoot, `.unicron-creation-pending-${unique}`);
    const cleanup = () => {
      fs.rmSync(projectDir, { recursive: true, force: true });
      fs.rmSync(marker, { force: true });
    };
    cleanup();

    try {
      fs.mkdirSync(projectDir, { recursive: true });
      fs.writeFileSync(marker, "");

      await gotoHydratedBoard(page);
      // The fixture server boots bound; reveal the create-project form as an
      // operator would. The progress panel is visible regardless.
      const toggle = page.getByTestId("new-project-toggle");
      if ((await toggle.count()) > 0) {
        await toggle.click();
      }

      const panel = page.getByTestId("project-creation-progress");
      await expect(panel).toBeVisible();
      await expect(panel).toHaveAttribute("role", "status");
      await expect(panel).toHaveAttribute("aria-live", "polite");
      // No active create request holds the lock for a seeded pending folder:
      // the panel shows the paused/resume state at the first bootstrap step.
      await expect(panel).toHaveAttribute("data-state", "paused");
      await expect(panel).toHaveAttribute("data-step", "preparing");
      await expect(panel).toContainText(unique);
      await expect(panel).toContainText(/paused/i);
      await expect(panel).toContainText("Preparing project folder and initializing git");
      await expect(panel).toContainText("Submit the same project name again to resume");

      // Advance bootstrap markers on disk one at a time: the open board polls
      // the pending project and updates the step without a reload.
      fs.mkdirSync(path.join(projectDir, ".git"), { recursive: true });
      await expect(panel).toHaveAttribute("data-step", "openspec_init", {
        timeout: 10_000,
      });
      await expect(panel).toContainText("Initializing OpenSpec workspace");

      fs.mkdirSync(path.join(projectDir, "openspec"), { recursive: true });
      fs.writeFileSync(
        path.join(projectDir, "openspec", "config.yaml"),
        "# Pending project OpenSpec configuration\n",
      );
      await expect(panel).toHaveAttribute("data-step", "opencode_init", {
        timeout: 10_000,
      });
      await expect(panel).toContainText("Running OpenCode /init to generate AGENTS.md");
      await expect(panel).toContainText("few minutes");

      // Removing the marker clears the progress panel on the next board poll.
      fs.rmSync(marker, { force: true });
      await expect(panel).toHaveCount(0, { timeout: 10_000 });
    } finally {
      cleanup();
    }
  });
});

test.describe("project isolation", () => {
  test("the board shows only the active project's stories and switching projects swaps them", async ({
    page,
  }) => {
    const unique = `iso-${Date.now().toString(36)}-${Math.random()
      .toString(36)
      .slice(2, 6)}`;
    const alphaName = `alpha-${unique}`;
    const betaName = `beta-${unique}`;
    const alphaDir = path.join(projectsRoot, alphaName);
    const betaDir = path.join(projectsRoot, betaName);
    seedSwitchableProject(alphaDir);
    seedSwitchableProject(betaDir);
    const cleanup = () => {
      fs.rmSync(alphaDir, { recursive: true, force: true });
      fs.rmSync(betaDir, { recursive: true, force: true });
    };

    try {
      await gotoHydratedBoard(page);
      // Switching to a seeded project is presented in the project strip.
      await page.getByTestId(`project-switch-${alphaName}`).click();
      await expect(page.getByTestId("project-path")).toContainText(alphaDir);
      await expect(page.locator(".empty-hint")).toContainText(
        `No tickets yet in ${alphaName}`,
      );

      // A new ticket belongs to the active project and appears only there.
      await page.getByTestId("create-title").fill("Alpha story");
      await page.getByRole("button", { name: "Create ticket" }).click();
      await expect(page.locator(".card", { hasText: "Alpha story" })).toBeVisible();

      const alphaBoard = (await (await api("GET", "/api/board")).json()) as {
        project: string;
        tickets: Array<{ id: string; title: string; change_id: string }>;
        projects: Array<{ name: string; path: string }>;
      };
      expect(alphaBoard.project).toBe(alphaDir);
      expect(alphaBoard.projects.map((project) => project.name)).toEqual(
        expect.arrayContaining([alphaName, betaName]),
      );
      expect(alphaBoard.tickets.map((ticket) => ticket.title)).toEqual(["Alpha story"]);
      const alphaTicket = alphaBoard.tickets[0];
      expect(
        fs.existsSync(
          path.join(alphaDir, "openspec", "changes", alphaTicket.change_id),
        ),
      ).toBe(true);

      // Switching to beta closes the old project's stories and board context.
      await page.getByTestId(`project-switch-${betaName}`).click();
      await expect(page.getByTestId("project-path")).toContainText(betaDir);
      await expect(page.getByText("Alpha story")).toHaveCount(0);
      await page.getByTestId("create-title").fill("Beta story");
      await page.getByRole("button", { name: "Create ticket" }).click();
      await expect(page.locator(".card", { hasText: "Beta story" })).toBeVisible();
      await expect(page.getByText("Alpha story")).toHaveCount(0);

      const betaBoard = (await (await api("GET", "/api/board")).json()) as {
        project: string;
        tickets: Array<{ id: string; title: string; change_id: string }>;
      };
      expect(betaBoard.project).toBe(betaDir);
      expect(betaBoard.tickets.map((ticket) => ticket.title)).toEqual(["Beta story"]);
      const betaTicket = betaBoard.tickets[0];
      expect(
        fs.existsSync(
          path.join(betaDir, "openspec", "changes", betaTicket.change_id),
        ),
      ).toBe(true);
      // The first project's change stays in its own folder.
      expect(fs.existsSync(path.join(alphaDir, "openspec", "changes", "alpha-story"))).toBe(true);

      // Cross-project ticket access while beta is active is refused.
      const refused = await api("GET", `/api/tickets/${alphaTicket.id}`);
      expect(refused.status).toBe(409);
      expect(((await refused.json()) as { code: string }).code).toBe("wrong_project");

      // Switching back to alpha restores its own stories and hides beta's.
      await page.getByTestId(`project-switch-${alphaName}`).click();
      await expect(page.getByTestId("project-path")).toContainText(alphaDir);
      await expect(page.locator(".card", { hasText: "Alpha story" })).toBeVisible();
      await expect(page.getByText("Beta story")).toHaveCount(0);
    } finally {
      // Restore the fixture project binding before removing the test projects.
      await api("POST", "/api/projects/factory/activate", {});
      cleanup();
    }
  });
});

test.describe("7.5 — blocked UX", () => {
  test("escalated tickets are distinct, show the case, and resume/stop work", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);

    // Seed: ticket + session, then escalate via the API.
    const created = await api("POST", "/api/tickets", { title: "blocked work" });
    const { id } = (await created.json()) as { id: string };
    const session = await api("POST", `/api/tickets/${id}/sessions`, {});
    const { session_id: sessionId } = (await session.json()) as { session_id: string };
    const escalated = await api("POST", `/api/tickets/${id}/escalate`, {
      case: "contradictory_requirements",
      reason: "spec says both dark and light mode only",
      evidence: ["spec.md#19", "issue #42"],
    });
    expect(escalated.status).toBe(200);

    const blockedCard = cardInColumn(page, id, "blocked");
    await expect(blockedCard).toBeVisible();
    await expect(blockedCard).toHaveClass(/card-blocked/);
    await expect(blockedCard).toContainText("contradictory requirements");
    await expect(blockedCard).toContainText("spec says both dark and light mode only");

    // Stop closes the open session; the ticket stays blocked.
    await blockedCard.getByRole("button", { name: "Stop" }).click();
    const detailResponse = await api("GET", `/api/tickets/${id}`);
    const detail = (await detailResponse.json()) as {
      sessions: Array<{ session_id: string; closed: boolean }>;
    };
    expect(detail.sessions).toHaveLength(1);
    expect(detail.sessions[0].closed).toBe(true);
    await expect(cardInColumn(page, id, "blocked")).toBeVisible();

    // Resume moves the ticket back to its prior column.
    await blockedCard.getByRole("button", { name: "Resume" }).click();
    await expect(cardInColumn(page, id, "idea")).toBeVisible();
    await expect(card(page, id)).not.toHaveClass(/card-blocked/);
    await expect(card(page, id).locator(".blocked-line")).toHaveCount(0);

    // The stopped session's transcript is still readable (mirrored store),
    // and the closed marker shows in the drill-down.
    await card(page, id).locator(".card-title").click();
    const detailPane = page.locator(".detail");
    await expect(detailPane.locator(".session")).toContainText("closed");

    // Sanity: the session id was used above.
    expect(sessionId).toBeTruthy();
  });

  test("host tool installation blocks with approve button and request-scoped sudo field", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);
    const created = await api("POST", "/api/tickets", {
      title: "host tool approval work",
    });
    const { id } = (await created.json()) as { id: string };
    const escalated = await api("POST", `/api/tickets/${id}/escalate`, {
      case: "host_tool_installation",
      reason: "host tool `tar` requires installation approval",
      evidence: ["host-tool:tar"],
      host_tool: {
        tool: "tar",
        package_manager: "apt-get",
        packages: ["tar"],
        install_command: "sudo apt-get install -y --no-install-recommends tar",
        requires_approval: true,
        sudo_required: true,
      },
    });
    expect(escalated.status).toBe(200);

    const blockedCard = cardInColumn(page, id, "blocked");
    await expect(blockedCard).toBeVisible();
    await expect(blockedCard).toContainText("host tool installation");

    await card(page, id).locator(".card-title").click();
    const detail = page.locator(".detail");
    const escalation = detail.locator(".escalation");
    await expect(escalation).toContainText("Blocked — host tool installation");
    const panel = detail.locator('[data-testid="host-tool-install"]');
    await expect(panel).toBeVisible();
    await expect(panel).toContainText("tar");
    await expect(panel).toContainText("apt-get");
    await expect(panel).toContainText("sudo apt-get install -y --no-install-recommends tar");
    const password = panel.locator('[data-testid="host-tool-sudo-password"]');
    await expect(password).toBeVisible();
    await expect(password).toHaveAttribute("type", "password");

    // The password is used only for this request and never stored or echoed.
    await password.fill("e2e-sudo-pass");
    await panel.locator('[data-testid="approve-host-tool"]').click();
    await expect(cardInColumn(page, id, "idea")).toBeVisible();
    await expect(cardInColumn(page, id, "blocked")).toHaveCount(0);
    await expect(detail.locator(".escalation")).toHaveCount(0);

    const detailResponse = await api("GET", `/api/tickets/${id}`);
    const detailJson = (await detailResponse.json()) as { status: string };
    expect(JSON.stringify(detailJson)).not.toContain("e2e-sudo-pass");
    expect(detailJson.status).toBe("idea");
  });

  test("host tool approval hides the password field when sudo is not required", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);
    const created = await api("POST", "/api/tickets", {
      title: "host tool no-sudo approval work",
    });
    const { id } = (await created.json()) as { id: string };
    const escalated = await api("POST", `/api/tickets/${id}/escalate`, {
      case: "host_tool_installation",
      reason: "host tool `tar` requires installation approval",
      evidence: ["host-tool:tar"],
      host_tool: {
        tool: "tar",
        package_manager: "scoop",
        packages: ["tar"],
        install_command: "scoop install tar",
        requires_approval: true,
        sudo_required: false,
      },
    });
    expect(escalated.status).toBe(200);

    await expect(cardInColumn(page, id, "blocked")).toBeVisible();
    await card(page, id).locator(".card-title").click();
    const detail = page.locator(".detail");
    const panel = detail.locator('[data-testid="host-tool-install"]');
    await expect(panel).toBeVisible();
    await expect(panel).toContainText("scoop install tar");
    await expect(panel.locator('[data-testid="host-tool-sudo-password"]')).toHaveCount(0);
    await panel.locator('[data-testid="approve-host-tool"]').click();
    await expect(cardInColumn(page, id, "idea")).toBeVisible();
    await expect(detail.locator(".escalation")).toHaveCount(0);
  });
});

// --- audit-factory-runs — bestpractices audit ------------------------------

function auditRecord(fields: Record<string, unknown>): Record<string, unknown> {
  return {
    role: "verifier",
    outcome: "completed",
    task_model: null,
    task_effort: null,
    selection_model: null,
    selection_effort: null,
    memory_version: null,
    memory_path: null,
    memory_reused: false,
    memory_rebuilt: false,
    selected_documents: [],
    requested_pieces: [],
    kept_pieces: [],
    omitted_pieces: [],
    total_chars: 0,
    selection_ran: false,
    selection_skipped_reason: "no library configured",
    failure_stage: null,
    qa_adherence: null,
    timestamp: "2026-12-22T00:01:00+00:00",
    ...fields,
  };
}

const implementerAudit = auditRecord({
  role: "implementer",
  outcome: "completed",
  task_model: "litellm/deepseek-ai/DeepSeek-V4-Flash#high",
  task_effort: "high",
  selection_model: "provider/selector",
  selection_effort: "default",
  memory_version: "sha256:abc",
  memory_path: ".unicron/memory/implementer.md",
  memory_rebuilt: true,
  selected_documents: ["vol-01-code"],
  requested_pieces: [
    "vol-01-code#1-1-clarity",
    "vol-01-code#2-3-tests",
    "vol-01-code#10-dup",
    "vol-01-code#11-unknown",
  ],
  kept_pieces: [
    {
      id: "vol-01-code#1-1-clarity",
      document_id: "vol-01-code",
      chars: 42,
      attestation: { status: "applied", evidence: "added focused tests" },
    },
    {
      id: "vol-01-code#2-3-tests",
      document_id: "vol-01-code",
      chars: 30,
      attestation: { status: "not_applicable", evidence: "no UI work in this step" },
    },
    {
      id: "vol-01-code#2-4-missing",
      document_id: "vol-01-code",
      chars: 11,
      attestation: { status: "missing", evidence: null },
    },
  ],
  omitted_pieces: [
    {
      id: "vol-01-code#10-dup",
      document_id: "vol-01-code",
      chars: 80,
      reason: "duplicate_subsumed",
    },
    { id: "vol-01-code#11-unknown", document_id: null, chars: null, reason: "unknown" },
  ],
  total_chars: 83,
  selection_ran: true,
  selection_skipped_reason: null,
});

const verifierPassAudit = auditRecord({
  qa_adherence: { status: "pass", detail: "guardrails satisfied" },
});
const verifierFailAudit = auditRecord({
  outcome: "failed",
  qa_adherence: { status: "fail", detail: "missing integration tests" },
});
const verifierMissingAudit = auditRecord({
  qa_adherence: { status: "missing", detail: null },
});

/**
 * Replace the ticket-detail server function's audit list with whatever
 * `current()` returns at request time, so live drill-down refreshes pick up
 * mutated records without polluting the global server state.
 */
async function overrideTicketDetailAudit(
  page: Page,
  current: () => unknown[],
): Promise<void> {
  await page.route("**/fn/ticket_detail", async (route) => {
    const response = await route.fetch();
    const parsed = await response.json();
    const target =
      parsed && typeof parsed === "object"
        ? "Ok" in parsed
          ? parsed.Ok
          : "data" in parsed
            ? parsed.data
            : parsed
        : parsed;
    if (target && typeof target === "object") {
      target.best_practices_audit = current();
    }
    await route.fulfill({
      status: response.status(),
      contentType: "application/json",
      body: JSON.stringify(parsed),
    });
  });
}

test.describe("audit-factory-runs — bestpractices audit", () => {
  test("audit renders models, pieces, attestation flags, omissions, and QA", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);
    const created = await api("POST", "/api/tickets", { title: "audit render work" });
    const { id } = (await created.json()) as { id: string };
    const audits = [
      implementerAudit,
      verifierPassAudit,
      verifierFailAudit,
      verifierMissingAudit,
    ];
    await overrideTicketDetailAudit(page, () => audits);
    await card(page, id).locator(".card-title").click();

    const section = page.locator(".detail .best-practices-audit");
    await expect(section).toBeVisible();
    await expect(section.locator("h3")).toHaveText("Best practices audit");
    await expect(section.locator(".audit-record")).toHaveCount(4);

    const implementer = section.locator(".audit-record").nth(0);
    await expect(implementer.locator(".audit-role")).toHaveText("implementer");
    await expect(implementer.locator(".audit-outcome")).toHaveText("completed");
    await expect(implementer).toContainText("Task model:");
    await expect(implementer.locator(".audit-model-ref").first()).toHaveText(
      "litellm/deepseek-ai/DeepSeek-V4-Flash",
    );
    await expect(implementer.locator(".audit-effort").first()).toHaveText(
      "effort: high",
    );
    await expect(implementer).toContainText("Selection model:");
    await expect(implementer).toContainText("provider/selector");
    await expect(implementer).toContainText("effort: default");
    await expect(implementer.locator(".audit-selected-documents")).toContainText(
      "vol-01-code",
    );
    await expect(implementer.locator(".audit-memory-rebuilt")).toHaveText(
      "memory rebuilt",
    );
    await expect(implementer.locator(".audit-memory")).toContainText("sha256:abc");
    await expect(implementer.locator(".audit-memory")).toContainText(
      ".unicron/memory/implementer.md",
    );
    await expect(implementer.locator(".audit-chars-total")).toHaveText(
      "Kept characters: 83",
    );
    await expect(implementer).not.toContainText("Budget:");

    const kept = implementer.locator(".audit-kept-piece");
    await expect(kept).toHaveCount(3);
    await expect(kept.nth(0)).toContainText("vol-01-code#1-1-clarity");
    await expect(kept.nth(0).locator(".audit-attestation")).toHaveText("applied");
    await expect(kept.nth(0)).toContainText("added focused tests");
    await expect(kept.nth(1).locator(".audit-attestation")).toHaveText(
      "not applicable",
    );
    await expect(kept.nth(1)).toContainText("no UI work in this step");
    // Legacy records keep applied/not-applicable attestations but never render
    // per-piece missing flags; compact records report missing attestations
    // through their accepted/warning groups instead.
    await expect(kept.nth(2).locator(".audit-attestation-missing")).toHaveCount(0);
    await expect(implementer.locator(".audit-missing-flag")).toHaveCount(0);

    const omitted = implementer.locator(".audit-omitted-piece");
    await expect(omitted).toHaveCount(2);
    await expect(omitted.nth(0)).toContainText("duplicate/subsumed");
    await expect(omitted.nth(1)).toContainText("unknown");
    await expect(implementer).not.toContainText("over budget");

    const pass = section.locator(".audit-record").nth(1);
    await expect(pass.locator(".audit-qa")).toContainText("QA adherence:");
    await expect(pass.locator(".audit-qa-status")).toHaveText("passed");
    await expect(pass.locator(".audit-qa-detail")).toHaveText("guardrails satisfied");
    const fail = section.locator(".audit-record").nth(2);
    await expect(fail.locator(".audit-qa-status")).toHaveText("failed");
    await expect(fail.locator(".audit-qa-detail")).toHaveText("missing integration tests");
    const missing = section.locator(".audit-record").nth(3);
    await expect(missing.locator(".audit-qa-status")).toHaveText("missing");
  });

  test("empty audit state refreshes live when records arrive", async ({ page }) => {
    await gotoHydratedBoard(page);
    const created = await api("POST", "/api/tickets", { title: "live audit work" });
    const { id } = (await created.json()) as { id: string };
    let audits: unknown[] = [];
    await overrideTicketDetailAudit(page, () => audits);

    await card(page, id).locator(".card-title").click();
    const detail = page.locator(".detail");
    const section = detail.locator(".best-practices-audit");
    await expect(section).toBeVisible();
    await expect(section.locator(".audit-empty")).toContainText(
      "No bestpractices audit records exist.",
    );
    await expect(section.locator(".audit-record")).toHaveCount(0);

    // The ticket changes outside the page (an external API save emits a live
    // ticket update); the open drawer refetches and renders the new records.
    audits = [implementerAudit];
    const approved = await api("POST", `/api/tickets/${id}/approve`, {
      approved_by: "alice",
    });
    expect(approved.status).toBe(200);

    await expect(detail).toBeVisible();
    await expect(section.locator(".audit-empty")).toHaveCount(0);
    await expect(section.locator(".audit-record")).toHaveCount(1);
    await expect(section.locator(".audit-role")).toHaveText("implementer");
    await expect(section).toContainText("litellm/deepseek-ai/DeepSeek-V4-Flash");
  });
});

// --- board theme -----------------------------------------------------------

interface Appearance {
  theme: string | null;
  colorScheme: string;
  bodyBg: string;
  bodyText: string;
  surface: string;
}

async function readAppearance(page: Page): Promise<Appearance> {
  return page.evaluate(() => {
    const root = document.documentElement;
    const bodyStyle = getComputedStyle(document.body);
    const rootStyle = getComputedStyle(root);
    const column = document.querySelector(".column");
    return {
      theme: root.getAttribute("data-theme"),
      colorScheme: rootStyle.colorScheme,
      bodyBg: bodyStyle.backgroundColor,
      bodyText: bodyStyle.color,
      surface: column ? getComputedStyle(column).backgroundColor : "rgba(0, 0, 0, 0)",
    };
  });
}

function rgbChannels(color: string): [number, number, number] {
  const match = color.match(/rgba?\(\s*(\d+)[,\s]+(\d+)[,\s]+(\d+)/);
  if (!match) {
    throw new Error(`unsupported color: ${color}`);
  }
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

function luminance(color: string): number {
  const [r, g, b] = rgbChannels(color).map((value) => {
    const channel = value / 255;
    return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrastRatio(foreground: string, background: string): number {
  const first = luminance(foreground);
  const second = luminance(background);
  const lighter = Math.max(first, second);
  const darker = Math.min(first, second);
  return (lighter + 0.05) / (darker + 0.05);
}

async function waitForThemeHydration(page: Page): Promise<void> {
  await expect(page.getByTestId("theme-toggle")).toHaveAttribute("data-theme-ready", "true", {
    timeout: 45_000,
  });
}

test.describe("PRD discovery panel", () => {
  test("uploads a Markdown PRD, proves coverage, and shows promoted idea cards", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);
    const tag = `e2e-${Date.now()}`;
    const statement = `The system SHALL verify PRD discovery upload ${tag}.`;
    const markdown = `# PRD ${tag}\n\n${statement}\n\n- Users MUST see the verified proof result.\n`;

    const responsePromise = page.waitForResponse(
      (response) =>
        response.url().includes("/api/prd/discovery") &&
        response.request().method() === "POST",
    );
    await page.getByTestId("prd-discovery-files").setInputFiles([
      {
        name: `prd-${tag}.md`,
        mimeType: "text/markdown",
        buffer: Buffer.from(markdown, "utf8"),
      },
    ]);
    await page.getByRole("button", { name: "Run PRD discovery" }).click();
    const response = await responsePromise;
    expect(response.status()).toBe(201);
    const record = (await response.json()) as {
      discovery_id: string;
      proof: { verified: boolean; theorems: string[] };
      ideas: Array<{ id: string; title: string }>;
      created_tickets: Array<{ id: string; title: string; idea_id: string }>;
    };
    expect(record.proof.verified).toBe(true);
    // Upload stores a verified preview and creates no tickets synchronously;
    // automatic promotion is the primary flow and the manual override remains
    // available for an explicit batch.
    expect(record.created_tickets).toEqual([]);
    expect(record.ideas).toHaveLength(2);

    const result = page.getByTestId("prd-discovery-result");
    await expect(result).toBeVisible();
    await expect(result).toHaveAttribute("data-proof-verified", "true");
    await expect(result).toContainText("coverage_complete");
    await expect(result.getByTestId("prd-discovery-progress")).toHaveAttribute(
      "data-promoted",
      "0",
    );
    await expect(result).toContainText("Automatic promotion");
    for (const idea of record.ideas) {
      await expect(result.getByTestId("prd-discovery-candidates")).toContainText(
        idea.title,
      );
    }

    // Exercise the optional manual batch override to promote both candidates
    // (the local test server has no reconcile loop running auto-promotion).
    await result
      .getByTestId("prd-discovery-manual-override")
      .locator("summary")
      .click();
    const checkboxes = result.getByTestId("prd-discovery-candidate-checkbox");
    await expect(checkboxes).toHaveCount(2);
    await checkboxes.nth(0).check();
    await checkboxes.nth(1).check();
    await result.getByTestId("prd-discovery-promote").click();
    await expect(result.getByTestId("prd-discovery-progress")).toHaveAttribute(
      "data-promoted",
      "2",
    );
    await expect(result).toContainText("Promoted 2 of 2 candidates; 0 remaining.");

    const detailResponse = await api("GET", `/api/prd/discovery/${record.discovery_id}`);
    expect(detailResponse.status).toBe(200);
    const promoted = (await detailResponse.json()) as {
      created_tickets: Array<{ id: string; title: string; idea_id: string }>;
    };
    expect(promoted.created_tickets).toHaveLength(2);
    for (const ticket of promoted.created_tickets) {
      await expect(cardInColumn(page, ticket.id, "idea")).toBeVisible();
      await expect(result).toContainText(ticket.title);
    }
    await expect(
      result.getByTestId("prd-discovery-candidate-promoted"),
    ).toHaveCount(2);
  });

  test("deletes an unpromoted intent candidate before manual promotion", async ({ page }) => {
    await gotoHydratedBoard(page);
    const tag = `e2e-delete-${Date.now()}`;
    const statement = `The system SHALL delete PRD discovery candidates ${tag}.`;
    const markdown = `# PRD ${tag}\n\n${statement}\n\n- Users MUST delete an unwanted candidate.\n`;

    const uploadResponsePromise = page.waitForResponse(
      (response) =>
        response.url().includes("/api/prd/discovery") &&
        response.request().method() === "POST",
    );
    await page.getByTestId("prd-discovery-files").setInputFiles([
      {
        name: `prd-${tag}.md`,
        mimeType: "text/markdown",
        buffer: Buffer.from(markdown, "utf8"),
      },
    ]);
    await page.getByRole("button", { name: "Run PRD discovery" }).click();
    const uploadResponse = await uploadResponsePromise;
    expect(uploadResponse.status()).toBe(201);
    const record = (await uploadResponse.json()) as {
      discovery_id: string;
      proof: { verified: boolean };
      ideas: Array<{ id: string; title: string }>;
      created_tickets: Array<unknown>;
    };
    expect(record.proof.verified).toBe(true);
    expect(record.created_tickets).toEqual([]);
    expect(record.ideas).toHaveLength(2);

    const result = page.getByTestId("prd-discovery-result");
    await expect(result).toBeVisible();
    await expect(result).toHaveAttribute("data-proof-verified", "true");

    const candidates = result.getByTestId("prd-discovery-candidates");
    await expect(candidates.getByTestId("prd-discovery-candidate")).toHaveCount(2);
    const deleteButtons = result.getByTestId("prd-discovery-candidate-delete");
    await expect(deleteButtons).toHaveCount(2);
    const deleteButton = deleteButtons.first();
    const deletedIdeaId = await deleteButton.getAttribute("data-idea-id");
    expect(deletedIdeaId).toBeTruthy();
    const remainingIdeas = record.ideas.filter((idea) => idea.id !== deletedIdeaId);
    expect(remainingIdeas).toHaveLength(1);

    const deleteResponsePromise = page.waitForResponse(
      (response) =>
        response.url().includes(`/api/prd/discovery/${record.discovery_id}/ideas/`) &&
        response.request().method() === "DELETE",
    );
    await deleteButton.click();
    const deleteResponse = await deleteResponsePromise;
    expect(deleteResponse.status()).toBe(200);
    const updatedRecord = (await deleteResponse.json()) as {
      ideas: Array<{ id: string }>;
      created_tickets: Array<unknown>;
    };
    expect(updatedRecord.ideas).toHaveLength(1);
    expect(updatedRecord.ideas.map((idea) => idea.id)).not.toContain(deletedIdeaId);
    expect(updatedRecord.ideas.map((idea) => idea.id)).toContain(remainingIdeas[0].id);
    expect(updatedRecord.created_tickets).toEqual([]);

    await expect(result.getByTestId("prd-discovery-idea-count")).toHaveText("1");
    await expect(candidates.getByTestId("prd-discovery-candidate")).toHaveCount(1);
    await expect(candidates.locator(`[data-idea-id="${deletedIdeaId}"]`)).toHaveCount(0);
    await expect(candidates.getByTestId("prd-discovery-candidate")).toContainText(
      remainingIdeas[0].title,
    );
    await expect(result.getByTestId("prd-discovery-candidate-delete")).toHaveCount(1);
    await expect(page.getByTestId("prd-discovery-status")).toContainText(
      "Deleted intent candidate; it will not become an idea ticket.",
    );

    // Promote only the remaining candidate; the deleted one must create no
    // ticket. The local test server has no reconcile loop running auto-promotion.
    await result
      .getByTestId("prd-discovery-manual-override")
      .locator("summary")
      .click();
    const checkboxes = result.getByTestId("prd-discovery-candidate-checkbox");
    await expect(checkboxes).toHaveCount(1);
    await checkboxes.first().check();
    await result.getByTestId("prd-discovery-promote").click();
    await expect(result.getByTestId("prd-discovery-progress")).toHaveAttribute(
      "data-promoted",
      "1",
    );
    await expect(result.getByTestId("prd-discovery-progress")).toHaveAttribute(
      "data-total",
      "1",
    );
    await expect(result.getByTestId("prd-discovery-progress")).toHaveAttribute(
      "data-remaining",
      "0",
    );
    await expect(result).toContainText("Promoted 1 of 1 candidates; 0 remaining.");
    await expect(result.getByTestId("prd-discovery-candidate-delete")).toHaveCount(0);
    await expect(result.getByTestId("prd-discovery-candidate-promoted")).toHaveCount(1);

    const detailResponse = await api("GET", `/api/prd/discovery/${record.discovery_id}`);
    expect(detailResponse.status).toBe(200);
    const promoted = (await detailResponse.json()) as {
      created_tickets: Array<{
        id: string;
        title: string;
        idea_id: string;
        idea_ids?: string[];
      }>;
    };
    expect(promoted.created_tickets).toHaveLength(1);
    const ticket = promoted.created_tickets[0];
    expect(ticket.idea_ids ?? [ticket.idea_id]).toEqual([remainingIdeas[0].id]);
    await expect(cardInColumn(page, ticket.id, "idea")).toBeVisible();
    await expect(result.getByTestId("prd-discovery-tickets")).toContainText(ticket.title);
  });

  test("refuses an unsupported upload with the named refusal and adds no cards", async ({
    page,
  }) => {
    await gotoHydratedBoard(page);
    const before = await api("GET", "/api/board");
    const beforeCount = ((await before.json()) as { tickets: unknown[] }).tickets.length;

    const responsePromise = page.waitForResponse(
      (response) =>
        response.url().includes("/api/prd/discovery") &&
        response.request().method() === "POST",
    );
    await page.getByTestId("prd-discovery-files").setInputFiles([
      {
        name: "malware.exe",
        mimeType: "application/octet-stream",
        buffer: Buffer.from("MZ", "utf8"),
      },
    ]);
    await page.getByRole("button", { name: "Run PRD discovery" }).click();
    const response = await responsePromise;
    expect(response.status()).toBe(400);
    const error = (await response.json()) as { code: string; message: string };
    expect(error.code).toBe("invalid_input");

    const errorArea = page.getByTestId("prd-discovery-error");
    await expect(errorArea).toBeVisible();
    await expect(errorArea).toContainText("unsupported PRD document");
    await expect(errorArea).toContainText("Markdown");
    await expect(errorArea).toContainText("XML");

    const after = await api("GET", "/api/board");
    const afterCount = ((await after.json()) as { tickets: unknown[] }).tickets.length;
    expect(afterCount).toBe(beforeCount);
  });
});

test.describe("board theme", () => {
  test.describe.configure({ timeout: 120_000 });

  test("system color-scheme selects light and dark appearances by default", async ({
    browser,
  }) => {
    const lightContext = await browser.newContext({ colorScheme: "light" });
    const lightPage = await lightContext.newPage();
    await lightPage.goto(boardUrl());
    await expect
      .poll(() => lightPage.evaluate(() => document.documentElement.getAttribute("data-theme")))
      .toBeNull();
    const light = await readAppearance(lightPage);
    expect(light.colorScheme).toContain("light");
    expect(luminance(light.bodyBg)).toBeGreaterThan(0.8);
    expect(luminance(light.bodyText)).toBeLessThan(0.2);
    expect(contrastRatio(light.bodyText, light.bodyBg)).toBeGreaterThan(7);
    const lightToggle = lightPage.getByTestId("theme-toggle");
    await expect(lightToggle).toHaveAttribute("aria-pressed", "false");
    await expect(lightToggle).toHaveAccessibleName("Dark mode");
    await lightContext.close();

    const darkContext = await browser.newContext({ colorScheme: "dark" });
    const darkPage = await darkContext.newPage();
    await darkPage.goto(boardUrl());
    await expect
      .poll(() => darkPage.evaluate(() => document.documentElement.getAttribute("data-theme")))
      .toBeNull();
    const dark = await readAppearance(darkPage);
    expect(dark.colorScheme).toContain("dark");
    expect(luminance(dark.bodyBg)).toBeLessThan(0.15);
    expect(luminance(dark.surface)).toBeLessThan(0.15);
    expect(luminance(dark.bodyText)).toBeGreaterThan(0.6);
    expect(contrastRatio(dark.bodyText, dark.bodyBg)).toBeGreaterThan(7);
    const darkToggle = darkPage.getByTestId("theme-toggle");
    await expect(darkToggle).toHaveAttribute("aria-pressed", "true");
    await expect(darkToggle).toHaveAccessibleName("Dark mode");
    await darkContext.close();
  });

  test("the toggle flips the computed appearance and persists across reloads", async ({
    page,
  }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await gotoHydratedBoard(page);
    await waitForThemeHydration(page);
    const toggle = page.getByTestId("theme-toggle");
    await expect(toggle).toHaveAttribute("aria-pressed", "false");
    await expect(toggle).toHaveAccessibleName("Dark mode");
    const before = await readAppearance(page);
    expect(luminance(before.bodyBg)).toBeGreaterThan(0.8);
    expect(before.colorScheme).toContain("light");

    await toggle.click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
    await expect(toggle).toHaveAttribute("aria-pressed", "true");
    await expect(toggle).toHaveAccessibleName("Dark mode");
    const after = await readAppearance(page);
    expect(luminance(after.bodyBg)).toBeLessThan(0.15);
    expect(luminance(after.surface)).toBeLessThan(0.15);
    expect(after.colorScheme).toContain("dark");
    expect(contrastRatio(after.bodyText, after.bodyBg)).toBeGreaterThan(7);
    expect(await page.evaluate(() => localStorage.getItem("unicron-board-theme"))).toBe("dark");

    await page.reload();
    await waitForThemeHydration(page);
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
    await expect(toggle).toHaveAttribute("aria-pressed", "true");
    await expect(toggle).toHaveAccessibleName("Dark mode");
    expect(luminance((await readAppearance(page)).bodyBg)).toBeLessThan(0.15);
  });

  test("an explicit light choice overrides a dark system preference across reloads", async ({
    browser,
  }) => {
    const context = await browser.newContext({ colorScheme: "dark" });
    const page = await context.newPage();
    await gotoHydratedBoard(page);
    await waitForThemeHydration(page);
    const toggle = page.getByTestId("theme-toggle");
    await expect(toggle).toHaveAttribute("aria-pressed", "true");
    await expect(toggle).toHaveAccessibleName("Dark mode");
    expect(luminance((await readAppearance(page)).bodyBg)).toBeLessThan(0.15);

    await toggle.click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
    await expect(toggle).toHaveAttribute("aria-pressed", "false");
    await expect(toggle).toHaveAccessibleName("Dark mode");
    const light = await readAppearance(page);
    expect(luminance(light.bodyBg)).toBeGreaterThan(0.8);
    expect(light.colorScheme).toContain("light");
    expect(await page.evaluate(() => localStorage.getItem("unicron-board-theme"))).toBe("light");

    await page.reload();
    await waitForThemeHydration(page);
    await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
    await expect(toggle).toHaveAttribute("aria-pressed", "false");
    await expect(toggle).toHaveAccessibleName("Dark mode");
    expect(luminance((await readAppearance(page)).bodyBg)).toBeGreaterThan(0.8);
    await context.close();
  });

  test("toggle state follows system preference changes without an explicit choice", async ({
    page,
  }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await gotoHydratedBoard(page);
    await waitForThemeHydration(page);
    const toggle = page.getByTestId("theme-toggle");
    await expect(toggle).toHaveAttribute("aria-pressed", "false");
    await expect(toggle).toHaveAccessibleName("Dark mode");

    await page.emulateMedia({ colorScheme: "dark" });
    await expect(toggle).toHaveAttribute("aria-pressed", "true");
    await expect(toggle).toHaveAccessibleName("Dark mode");
    expect(luminance((await readAppearance(page)).bodyBg)).toBeLessThan(0.15);

    // Once an explicit choice exists, later OS changes do not override it.
    await toggle.click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
    await expect(toggle).toHaveAttribute("aria-pressed", "false");
    await expect(toggle).toHaveAccessibleName("Dark mode");
    await page.emulateMedia({ colorScheme: "light" });
    await page.emulateMedia({ colorScheme: "dark" });
    await expect(toggle).toHaveAttribute("aria-pressed", "false");
    await expect(toggle).toHaveAccessibleName("Dark mode");
    expect(luminance((await readAppearance(page)).bodyBg)).toBeGreaterThan(0.8);
  });

  test("a stored dark choice is applied before the board paints", async ({ page }) => {
    await page.goto(boardUrl());
    await page.evaluate(() => localStorage.setItem("unicron-board-theme", "dark"));
    await page.addInitScript(() => {
      const timeline: string[] = [];
      (window as unknown as { __themeTimeline?: string[] }).__themeTimeline = timeline;
      const record = () => {
        if (document.documentElement?.getAttribute("data-theme") === "dark") {
          const state = `${document.readyState}:${
            document.querySelector(".board-wrap") ? "board" : "no-board"
          }`;
          if (!timeline.includes(state)) {
            timeline.push(state);
          }
        }
      };
      new MutationObserver(record).observe(document, {
        subtree: true,
        childList: true,
        attributes: true,
        attributeFilter: ["data-theme"],
      });
      document.addEventListener("readystatechange", record);
      record();
    });
    await page.goto(boardUrl());
    await waitForThemeHydration(page);
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
    const timeline = await page.evaluate(
      () => (window as unknown as { __themeTimeline?: string[] }).__themeTimeline ?? [],
    );
    expect(timeline.some((entry) => entry.startsWith("loading:no-board"))).toBe(true);
    expect(luminance((await readAppearance(page)).bodyBg)).toBeLessThan(0.15);
  });

  test("dark appearance works without JavaScript", async ({ browser }) => {
    const context = await browser.newContext({
      colorScheme: "dark",
      javaScriptEnabled: false,
    });
    const page = await context.newPage();
    await page.goto(boardUrl());
    const appearance = await readAppearance(page);
    expect(appearance.theme).toBeNull();
    expect(appearance.colorScheme).toContain("dark");
    expect(luminance(appearance.bodyBg)).toBeLessThan(0.15);
    expect(luminance(appearance.surface)).toBeLessThan(0.15);
    expect(luminance(appearance.bodyText)).toBeGreaterThan(0.6);
    expect(contrastRatio(appearance.bodyText, appearance.bodyBg)).toBeGreaterThan(7);
    const toggle = page.getByTestId("theme-toggle");
    await expect(toggle).toBeVisible();
    await expect(toggle).toContainText("Dark mode");
    const controlColors = await toggle.evaluate((element) => {
      const style = getComputedStyle(element);
      return { color: style.color, background: style.backgroundColor };
    });
    expect(contrastRatio(controlColors.color, controlColors.background)).toBeGreaterThan(4.5);
    await context.close();
  });

  test("the toggle still works when storage rejects access", async ({ page }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await page.addInitScript(() => {
      const reject = () => {
        throw new DOMException("storage blocked", "SecurityError");
      };
      Storage.prototype.getItem = reject;
      Storage.prototype.setItem = reject;
    });
    await gotoHydratedBoard(page);
    await waitForThemeHydration(page);
    await expect
      .poll(() => page.evaluate(() => document.documentElement.getAttribute("data-theme")))
      .toBeNull();
    const toggle = page.getByTestId("theme-toggle");
    await expect(toggle).toHaveAttribute("aria-pressed", "false");

    await toggle.click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
    await expect(toggle).toHaveAttribute("aria-pressed", "true");
    expect(luminance((await readAppearance(page)).bodyBg)).toBeLessThan(0.15);
    await expect(page.locator(".column")).toHaveCount(19);
  });

  test("blocked cards and active work remain distinct in dark appearance", async ({ page }) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await gotoHydratedBoard(page);

    const activeResponse = await api("POST", "/api/tickets", { title: "dark active work" });
    const { id: activeId } = (await activeResponse.json()) as { id: string };
    const sessionResponse = await api("POST", `/api/tickets/${activeId}/sessions`, {});
    const { session_id: activeSessionId } = (await sessionResponse.json()) as {
      session_id: string;
    };
    await expect(cardInColumn(page, activeId, "idea")).toBeVisible();
    await emitStub({ session_id: activeSessionId, status: "busy" });
    await expect(card(page, activeId).locator(".dot.active")).toBeVisible();

    const blockedResponse = await api("POST", "/api/tickets", { title: "dark blocked work" });
    const { id: blockedId } = (await blockedResponse.json()) as { id: string };
    const escalated = await api("POST", `/api/tickets/${blockedId}/escalate`, {
      case: "failing_tests",
      reason: "suite red on main",
    });
    expect(escalated.status).toBe(200);
    const blockedCard = cardInColumn(page, blockedId, "blocked");
    await expect(blockedCard).toBeVisible();
    await expect(blockedCard).toHaveClass(/card-blocked/);

    expect(luminance((await readAppearance(page)).bodyBg)).toBeLessThan(0.15);

    const styles = await page.evaluate(
      ({ activeTicketId, blockedTicketId }) => {
        const blocked = document.querySelector(`.card[data-ticket-id="${blockedTicketId}"]`)!;
        const flowing = document.querySelector(`.card[data-ticket-id="${activeTicketId}"]`)!;
        const dot = flowing.querySelector(".dot.active")!;
        const blockedLine = blocked.querySelector(".blocked-line")!;
        const blockedStyle = getComputedStyle(blocked);
        const flowingStyle = getComputedStyle(flowing);
        const dotStyle = getComputedStyle(dot);
        const lineStyle = getComputedStyle(blockedLine);
        return {
          blockedBackground: blockedStyle.backgroundColor,
          blockedBorder: blockedStyle.borderLeftColor,
          blockedBorderWidth: blockedStyle.borderLeftWidth,
          blockedLineColor: lineStyle.color,
          flowingBackground: flowingStyle.backgroundColor,
          flowingBorder: flowingStyle.borderLeftColor,
          flowingBorderWidth: flowingStyle.borderLeftWidth,
          dotColor: dotStyle.backgroundColor,
          dotShadow: dotStyle.boxShadow,
        };
      },
      { activeTicketId: activeId, blockedTicketId: blockedId },
    );

    expect(styles.blockedBackground).not.toBe(styles.flowingBackground);
    expect(luminance(styles.blockedBackground)).toBeLessThan(0.15);
    expect(styles.blockedBorder).not.toBe(styles.flowingBorder);
    expect(parseFloat(styles.blockedBorderWidth)).toBeGreaterThanOrEqual(4);
    expect(parseFloat(styles.flowingBorderWidth)).toBeLessThan(4);
    expect(contrastRatio(styles.blockedLineColor, styles.blockedBackground)).toBeGreaterThan(4.5);
    expect(styles.dotColor).not.toBe(styles.flowingBackground);
    expect(styles.dotShadow).not.toBe("none");
  });

  test("drill-down and transcript panes use dark surfaces", async ({ page }) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await gotoHydratedBoard(page);

    const created = await api("POST", "/api/tickets", {
      title: "dark panes",
      change_id: "add-search",
    });
    const { id } = (await created.json()) as { id: string };
    await expect(cardInColumn(page, id, "proposed")).toBeVisible();

    await card(page, id).locator(".card-title").click();
    const detail = page.locator(".detail");
    await expect(detail).toBeVisible();
    const detailColors = await detail.evaluate((element) => {
      const style = getComputedStyle(element);
      const doc = element.querySelector(".doc");
      return {
        background: style.backgroundColor,
        shadow: style.boxShadow,
        docBackground: doc ? getComputedStyle(doc).backgroundColor : null,
      };
    });
    expect(luminance(detailColors.background)).toBeLessThan(0.15);
    expect(detailColors.shadow).not.toBe("none");
    expect(detailColors.docBackground).not.toBeNull();
    expect(luminance(detailColors.docBackground!)).toBeLessThan(0.15);

    await detail.getByRole("button", { name: "Start session" }).click();
    const sessionRow = detail.locator(".session");
    await expect(sessionRow).toHaveCount(1);
    await sessionRow.getByRole("button", { name: "Transcript" }).click();
    const transcript = page.locator(".transcript");
    await expect(transcript).toBeVisible();
    const transcriptColors = await transcript.evaluate((element) => {
      const style = getComputedStyle(element);
      return { background: style.backgroundColor, shadow: style.boxShadow };
    });
    expect(luminance(transcriptColors.background)).toBeLessThan(0.15);
    expect(transcriptColors.shadow).not.toBe("none");
  });
});

/** Pull the session id out of an OpenCode deep link's `session` query. */
function sessionIdFrom(href: string): string {
  return new URL(href, "http://localhost").searchParams.get("session") ?? "";
}
