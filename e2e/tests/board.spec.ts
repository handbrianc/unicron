/**
 * Playwright suite for the factory board (tasks 7.2-7.5).
 *
 * The stack is owned by global-setup: a stub OpenCode server (SSE feed +
 * transcripts) and the unicron dashboard with an ephemeral port, seeded only
 * through the public API / the UI itself.
 */

import { expect, test } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const e2eDir = path.resolve(here, "..");

interface E2EState {
  serverPort: number;
  stubPort: number;
}

function state(): E2EState {
  return JSON.parse(fs.readFileSync(path.join(e2eDir, ".state.json"), "utf8"));
}

const boardUrl = () => `http://127.0.0.1:${state().serverPort}`;
const stubUrl = () => `http://127.0.0.1:${state().stubPort}`;

const COLUMNS = [
  "idea",
  "proposed",
  "ready",
  "implementing",
  "verifying",
  "done",
  "blocked",
] as const;

async function api(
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
}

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

const cardInColumn = (
  page: import("@playwright/test").Page,
  id: string,
  column: string,
) => page.locator(`.column[data-column="${column}"] .card[data-ticket-id="${id}"]`);

test.describe("7.2 — the board renders", () => {
  test("all seven pipeline columns render server-side, without JS", async ({
    browser,
  }) => {
    // SSR-first: with JavaScript disabled the board must still be readable.
    const context = await browser.newContext({ javaScriptEnabled: false });
    const page = await context.newPage();
    await page.goto(boardUrl());
    for (const column of COLUMNS) {
      await expect(
        page.locator(`.column[data-column="${column}"] .column-title`),
      ).toContainText(column, { ignoreCase: true });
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
    await page.goto(boardUrl());

    // Create a ticket from the OpenSpec change (proposal on disk) via the UI.
    await page.fill('input[placeholder="Ticket title"]', "search bar");
    await page.fill('input[placeholder="OpenSpec change id (optional)"]', "add-search");
    await page.getByRole("button", { name: "Create ticket" }).click();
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
  });

  test("the active-work indicator tracks the session's generating state", async ({
    page,
  }) => {
    await page.goto(boardUrl());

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

test.describe("7.4 — drill-down, docs, sessions, transcript", () => {
  test("drill-down shows proposal, supplemental docs, sessions and deep links", async ({
    page,
  }) => {
    await page.goto(boardUrl());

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

    // OpenChamber is not configured: the badge shows and the deep link
    // points at OpenCode instead.
    await expect(detail.locator(".badge.warn")).toContainText("OpenChamber not connected");

    // Start a session from the UI; it shows up with its role.
    await detail.getByRole("button", { name: "Start session" }).click();
    const sessionRow = detail.locator(".session");
    await expect(sessionRow).toHaveCount(1);
    await expect(sessionRow).toContainText("gatekeeper");
    const link = sessionRow.locator("a.link");
    await expect(link).toHaveAttribute("href", new RegExp(`/session/`));
    const href = await link.getAttribute("href");
    expect(href!.startsWith(stubUrl())).toBe(true);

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

  test("a ticket without a proposal shows the missing-proposal state", async ({
    page,
  }) => {
    await page.goto(boardUrl());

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
    await expect(detail.locator(".missing-proposal a")).toHaveAttribute(
      "href",
      /openspec\/config\.yaml$/,
    );
  });
});

test.describe("7.5 — blocked UX", () => {
  test("escalated tickets are distinct, show the case, and resume/stop work", async ({
    page,
  }) => {
    await page.goto(boardUrl());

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
});

/** Pull the session id out of an OpenCode deep link. */
function sessionIdFrom(href: string): string {
  return href.slice(href.lastIndexOf("/") + 1);
}
