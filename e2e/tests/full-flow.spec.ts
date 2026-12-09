/**
 * The full factory flow on the Compose stack (task 8.1): real Postgres +
 * NATS, the orchestrator's runners, and the stub OpenCode.
 *
 * Flow: a ticket created from the baked OpenSpec change is reviewed by the
 * gatekeeper (→ ready). The implementer trigger fires, but the Definition of
 * Ready is unmet — no human has approved the proposal — so the runner
 * escalates BEFORE any agent acts (→ blocked, proposal-approval case; the
 * spec's "proposal awaits human approval"). A human records the approval and
 * resumes (→ ready, and the pre-dispatch gate moves the ticket straight on
 * to implementing); the stub implementer fails three consecutive steps (→
 * blocked, repeatedly-failing-loop case). A second resume lets the
 * implementer succeed (implementing → verifying, where the DoD gate refuses
 * — no test results are recorded — and the ticket waits).
 *
 * The `ready` and `implementing` passes between escalations last under a
 * second (the pre-dispatch gate and the stub's failures are instant), so the
 * spec asserts them through their recorded evidence — the escalation's
 * prior_status and the session list — instead of catching the transient
 * column.
 */

import { expect, test } from "@playwright/test";

import { cardInColumn, makeApi, state } from "./helpers";

const stateFile = ".compose-state.json";

const boardUrl = () => `http://127.0.0.1:${state(stateFile).serverPort}`;

const api = makeApi(stateFile);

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

/** Poll the drill-down until a session with `role` exists on the ticket. */
async function waitForSession(id: string, role: string, timeout = 30_000): Promise<TicketDetail> {
  let detail!: TicketDetail;
  await expect
    .poll(
      async () => {
        const response = await api("GET", `/api/tickets/${id}`);
        detail = (await response.json()) as TicketDetail;
        return detail.sessions.some((session) => session.role === role);
      },
      { timeout, intervals: [250, 500] },
    )
    .toBe(true);
  return detail;
}

test.describe("8.1 — the full factory flow on the Compose stack", () => {
  test("change → blocked (approval) → unblock → blocked (failures) → unblock → verifying", async ({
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

    // The gatekeeper (stub: always ok) reviews the proposal → ready; the
    // implementer trigger fires, but no human has approved the proposal, so
    // the runner pre-checks the Definition of Ready and escalates BEFORE
    // any agent acts (spec: "proposal awaits human approval"). The ready
    // pass is milliseconds long — its evidence is the escalation's
    // prior_status.
    const blockedForApproval = await waitForStatus(ticket.id, "blocked");
    expect(blockedForApproval.blocked?.case).toBe("proposal_approval");
    expect(blockedForApproval.blocked?.prior_status).toBe("ready");
    const approvalRoles = blockedForApproval.sessions.map((session) => session.role);
    expect(approvalRoles).toContain("gatekeeper");
    expect(approvalRoles).not.toContain("implementer");

    // The board shows the blocked card with the escalation, and the
    // drill-down carries the case, the reason, and the human actions.
    await page.goto(boardUrl());
    const blockedCard = cardInColumn(page, ticket.id, "blocked");
    await expect(blockedCard).toBeVisible();
    await expect(blockedCard).toHaveClass(/card-blocked/);
    await expect(blockedCard).toContainText("proposal approval");
    await blockedCard.locator(".card-title").click();
    const detailPane = page.locator(".detail");
    await expect(detailPane).toContainText("proposal approval");
    await expect(detailPane.locator(".escalation")).toBeVisible();

    // Human review: record the approval in the drill-down (resolved
    // ambiguity R1 — the board prompts a human to review the proposal).
    await detailPane.getByRole("button", { name: "Approve proposal" }).click();
    await expect(detailPane).toContainText("proposal approved");
    const approvedDetail = (await (await api("GET", `/api/tickets/${ticket.id}`)).json()) as TicketDetail;
    expect(approvedDetail.approved).toBe(true);

    // Unblock: resume moves the ticket back to its prior column (ready);
    // the DoR gate now passes on the recorded approval and the pre-dispatch
    // gate moves the ticket straight on to implementing, where the stub
    // implementer fails three consecutive steps (re-derived by the
    // reconcile loop). The escalation engine moves the ticket to blocked
    // with the repeatedly-failing-loop case — its prior_status is
    // implementing, the status the failed steps ran in.
    await detailPane.getByRole("button", { name: "Resume" }).click();
    await expect(detailPane.locator(".escalation")).toHaveCount(0);
    const blocked = await waitForStatus(ticket.id, "blocked", 60_000);
    expect(blocked.blocked?.case).toBe("repeatedly_failing_loop");
    expect(blocked.blocked?.prior_status).toBe("implementing");
    // The open drill-down is a fixed drawer covering the board's right edge
    // (the blocked column): close it, then re-open the ticket to see the
    // runner-driven re-escalation.
    await detailPane.locator("button.close").click();
    await cardInColumn(page, ticket.id, "blocked").locator(".card-title").click({ timeout: 10_000 });
    await expect(detailPane).toContainText("repeatedly failing loop");

    // Second human unblock: the approval is already recorded, so only the
    // resume is needed — the runner dispatches the implementer again (the
    // pre-dispatch gate only guards the transition out of ready), the stub
    // succeeds, and the step hands over to the verifier (implementing →
    // verifying).
    await detailPane.getByRole("button", { name: "Resume" }).click();
    await waitForStatus(ticket.id, "verifying", 60_000);
    // The delegated verifier trigger publishes after the step's persist, so
    // the verifier session lands a beat after the status flip — poll for it
    // instead of fetching once.
    const finalDetail = await waitForSession(ticket.id, "verifier");
    expect(finalDetail.blocked).toBeNull();
    const roles = finalDetail.sessions.map((session) => session.role);
    expect(roles).toContain("gatekeeper");
    expect(roles).toContain("verifier");
    // Three failed steps + the post-resume success (implementing →
    // verifying).
    expect(roles.filter((role) => role === "implementer").length).toBeGreaterThanOrEqual(4);

    // The board agrees, and the ticket stays in verifying: nothing (no
    // recorded test results, no agent) moves it past the DoD gate. Poll the
    // API instead of sleeping a fixed wait — the status is sampled
    // repeatedly, so a wrong move is caught by the poll instead of a single
    // check after 4 s.
    await page.goto(boardUrl());
    await expect(cardInColumn(page, ticket.id, "verifying")).toBeVisible();
    let settled!: TicketDetail;
    await expect
      .poll(
        async () => {
          const response = await api("GET", `/api/tickets/${ticket.id}`);
          settled = (await response.json()) as TicketDetail;
          return settled.status;
        },
        { intervals: [250], timeout: 5_000 },
      )
      .toBe("verifying");
    expect(settled.blocked).toBeNull();
  });
});
