/**
 * The full factory flow on the Compose stack (task 8.1): real Postgres +
 * NATS, the orchestrator's runners, and the stub OpenCode.
 *
 * Flow: a ticket created from the baked OpenSpec change is reviewed by the
 * gatekeeper (→ ready), the stub implementer fails three consecutive steps
 * (→ blocked, repeatedly-failing-loop case), a human records the approval and
 * resumes (→ ready), the implementer succeeds (→ implementing, the DoR gate
 * passes on the recorded approval), and the verifier finishes (→ verifying,
 * where the DoD gate refuses — no test results are recorded — and the ticket
 * waits).
 */

import { expect, test } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const e2eDir = path.resolve(here, "..");

interface ComposeState {
  serverPort: number;
  stubPort: number;
}

function state(): ComposeState {
  return JSON.parse(fs.readFileSync(path.join(e2eDir, ".compose-state.json"), "utf8"));
}

const boardUrl = () => `http://127.0.0.1:${state().serverPort}`;

async function api(
  method: "GET" | "POST",
  pathName: string,
  body?: unknown,
): Promise<{ status: number; json: () => Promise<any> }> {
  const response = await fetch(`${boardUrl()}${pathName}`, {
    method,
    headers: body === undefined ? undefined : { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  return { status: response.status, json: () => response.json() };
}

interface TicketDetail {
  id: string;
  status: string;
  approved: boolean;
  blocked: { case: string; case_label: string; reason: string; prior_status: string } | null;
  sessions: Array<{ role: string; session_id: string }>;
}

/** Poll the drill-down until the ticket reaches `status`. */
async function waitForStatus(id: string, status: string, timeout = 45_000): Promise<TicketDetail> {
  let detail!: TicketDetail;
  await expect
    .poll(
      async () => {
        const response = await api("GET", `/api/tickets/${id}`);
        detail = (await response.json()) as TicketDetail;
        return detail.status;
      },
      { timeout, intervals: [500, 1_000] },
    )
    .toBe(status);
  return detail;
}

const cardInColumn = (
  page: import("@playwright/test").Page,
  id: string,
  column: string,
) => page.locator(`.column[data-column="${column}"] .card[data-ticket-id="${id}"]`);

test.describe("8.1 — the full factory flow on the Compose stack", () => {
  test("change → ready → blocked → human unblock → implementing → verifying", async ({
    page,
  }) => {
    test.setTimeout(240_000);

    // The ticket starts from the baked OpenSpec change: proposed, with the
    // DoR inputs derived from the change's checklist and design docs.
    const created = await api("POST", "/api/tickets", {
      title: "Compose full flow",
      change_id: "demo-change",
    });
    expect(created.status).toBe(201);
    const ticket = (await created.json()) as { id: string };
    expect(ticket.id).toBeTruthy();

    // The gatekeeper (stub: always ok) reviews the proposal → ready.
    const ready = await waitForStatus(ticket.id, "ready");
    expect(ready.approved).toBe(false);

    // The implementer fails three consecutive steps; the escalation engine
    // moves the ticket to blocked with the repeatedly-failing-loop case.
    const blocked = await waitForStatus(ticket.id, "blocked");
    expect(blocked.blocked?.case).toBe("repeatedly_failing_loop");
    expect(blocked.blocked?.prior_status).toBe("ready");

    // The board shows the blocked card with the escalation, and the
    // drill-down carries the case, the reason, and the human actions.
    await page.goto(boardUrl());
    const blockedCard = cardInColumn(page, ticket.id, "blocked");
    await expect(blockedCard).toBeVisible();
    await expect(blockedCard).toHaveClass(/card-blocked/);
    await expect(blockedCard).toContainText("repeatedly failing loop");
    await blockedCard.locator(".card-title").click();
    const detailPane = page.locator(".detail");
    await expect(detailPane).toContainText("repeatedly failing loop");
    await expect(detailPane.locator(".escalation")).toBeVisible();

    // Human review: record the approval in the drill-down (resolved
    // ambiguity R1 — the board prompts a human to review the proposal).
    await detailPane.getByRole("button", { name: "Approve proposal" }).click();
    await expect(detailPane).toContainText("proposal approved");
    const approvedDetail = (await (await api("GET", `/api/tickets/${ticket.id}`)).json()) as TicketDetail;
    expect(approvedDetail.approved).toBe(true);

    // Unblock: resume moves the ticket back to its prior column (ready).
    await detailPane.getByRole("button", { name: "Resume" }).click();
    await expect(detailPane.locator(".escalation")).toHaveCount(0);
    await expect(cardInColumn(page, ticket.id, "ready")).toBeVisible();

    // The implementer now succeeds; the DoR gate passes on the recorded
    // approval (ready → implementing) and the implementer hands over to the
    // verifier (implementing → verifying). The intermediate statuses last
    // milliseconds with the stub, so the pass through `implementing` is
    // asserted by its evidence: the verifier only runs once the ticket
    // reached `verifying` — which requires the DoR gate to have passed.
    await waitForStatus(ticket.id, "verifying", 60_000);
    const finalDetail = (await (await api("GET", `/api/tickets/${ticket.id}`)).json()) as TicketDetail;
    expect(finalDetail.blocked).toBeNull();
    const roles = finalDetail.sessions.map((session) => session.role);
    expect(roles).toContain("gatekeeper");
    expect(roles).toContain("verifier");
    // Three failed steps + the two post-resume successes (ready →
    // implementing, implementing → verifying).
    expect(roles.filter((role) => role === "implementer").length).toBeGreaterThanOrEqual(4);

    // The board agrees, and the ticket stays in verifying: nothing (no
    // recorded test results, no agent) moves it past the DoD gate.
    await page.goto(boardUrl());
    await expect(cardInColumn(page, ticket.id, "verifying")).toBeVisible();
    await page.waitForTimeout(4_000);
    const settled = (await (await api("GET", `/api/tickets/${ticket.id}`)).json()) as TicketDetail;
    expect(settled.status).toBe("verifying");
    expect(settled.blocked).toBeNull();
  });
});
