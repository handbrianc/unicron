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
 * implementer succeed and hand off through the specialist role chain
 * (frontend_engineer → data_engineer → ai_ml_engineer → platform_engineer →
 * security_engineer → technical_writer) to `verifying`, where the stub
 * verifier records the suites it ran and its intent proof into the change
 * directory; the runner attaches them before the advance attempt. The ticket
 * continues through devops_release_engineer → site_reliability_engineer →
 * support_engineer → privacy_compliance_engineer, where the final status step
 * runs the post-Done lifecycle and the Definition-of-done gate passes (→
 * done).
 *
 * The `ready` and `implementing` passes between escalations last under a
 * second (the pre-dispatch gate and the stub's failures are instant), so the
 * spec asserts them through their recorded evidence — the escalation's
 * prior_status and the session list — instead of catching the transient
 * column. The `verifying` stage is widened by STUB_OK_DELAY_MS=1500 so the
 * live board card and open drill-down can be asserted there directly; each
 * other successful status agent also takes 1.5s, so the whole role chain
 * advances deterministically.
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
  blocked: { case: string; case_label: string; reason: string; prior_status: string; evidence: string[] } | null;
  sessions: Array<{ role: string; session_id: string }>;
  verification_plan: {
    unit?: { command: string; runnable: boolean; evidence: string; test_paths: string[] } | null;
    integration?: { command: string; runnable: boolean; evidence: string; test_paths: string[] } | null;
    e2e?: { command: string; runnable: boolean; evidence: string; test_paths: string[] } | null;
    environment: string;
  } | null;
  lifecycle: {
    change_id: string;
    completed: boolean;
    archived: boolean;
    archive_path: string | null;
    specs_synced: string[];
    committed: boolean;
    commit_sha: string | null;
    branch: string | null;
    cleaned: string[];
    guidance_updated: boolean;
    error: string | null;
    at: string;
  } | null;
  test_results: {
    unit?: {
      passed: boolean;
      summary: string;
      status?: string;
      evidence?: string[];
      output_ref?: string | null;
      residual_risk?: string | null;
    };
    integration?: {
      passed: boolean;
      summary: string;
      status?: string;
      evidence?: string[];
      output_ref?: string | null;
      residual_risk?: string | null;
    };
    e2e?: {
      passed: boolean;
      summary: string;
      status?: string;
      evidence?: string[];
      output_ref?: string | null;
      residual_risk?: string | null;
    } | null;
    residual_risk?: string | null;
  } | null;
  intent_proof: {
    verified: boolean;
    change_id: string;
    claims: Array<{
      id: string;
      outcome_id: string;
      statement: string;
      theorem: string;
      artifacts: Array<{ path: string; kind: string; sha256: string }>;
      required_suites: string[];
    }>;
    proposal_sha256: string | null;
    error: string | null;
    lean_version: string | null;
    output: string | null;
  } | null;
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
  test("change → blocked (approval) → unblock → blocked (failures) → unblock → verifying → done", async ({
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
    // drill-down carries the case, the reason, and the human actions. Wait
    // for hydration's SSE-open board refresh so the live stream is connected
    // before the human actions drive the orchestrator.
    const initialBoardRefresh = page.waitForResponse((response) =>
      response.url().includes("/fn/board"),
    );
    await page.goto(boardUrl());
    await initialBoardRefresh;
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
    // The already-open drill-down follows the runner-driven re-escalation in
    // place, and the card moves to the blocked column — no closing, reopening,
    // or page reload.
    await expect(detailPane.locator(".detail-head .chip")).toHaveText("blocked", {
      timeout: 20_000,
    });
    await expect(detailPane.locator(".escalation")).toBeVisible();
    await expect(detailPane.locator(".escalation")).toContainText("repeatedly failing loop");
    await expect(cardInColumn(page, ticket.id, "blocked")).toBeVisible();

    // Second human unblock: the approval is already recorded, so only the
    // resume is needed — the runner dispatches the implementer again (the
    // pre-dispatch gate only guards the transition out of ready), the stub
    // succeeds, and the ticket hands off along the specialist status chain
    // (frontend_engineer → … → technical_writer → verifying).
    await detailPane.getByRole("button", { name: "Resume" }).click();
    // Live stage assertions while the original board page and open drill-down
    // stay in place. STUB_OK_DELAY_MS=1500 holds `verifying` open long enough
    // for the live card and drawer to show it before the ticket advances to
    // done.
    const sawVerifying = waitForStatus(ticket.id, "verifying", 60_000);
    await expect(detailPane.locator(".detail-head .chip")).toHaveText("verifying", {
      timeout: 60_000,
    });
    await expect(cardInColumn(page, ticket.id, "verifying")).toBeVisible({
      timeout: 60_000,
    });
    await sawVerifying;
    // The delegated verifier trigger publishes after the step's persist, so
    // the verifier session lands a beat after the status flip — poll for it
    // instead of fetching once.
    const finalDetail = await waitForSession(ticket.id, "verifier");
    expect(finalDetail.blocked).toBeNull();
    const roles = finalDetail.sessions.map((session) => session.role);
    expect(roles).toContain("gatekeeper");
    expect(roles).toContain("verifier");
    // Three failed steps + the post-resume success (implementing, handing off
    // to the specialist chain).
    expect(roles.filter((role) => role === "implementer").length).toBeGreaterThanOrEqual(4);

    // The already-open drawer and board card follow the final transition to
    // done live, with no navigation or reopening.
    await expect(detailPane.locator(".detail-head .chip")).toHaveText("done", {
      timeout: 60_000,
    });
    await expect(cardInColumn(page, ticket.id, "done")).toBeVisible({ timeout: 60_000 });

    // The stub verifier records the suites it ran into the change directory
    // (record-test-results D1); the runner attaches them before the advance
    // attempt from verifying to devops_release_engineer. After the remaining
    // status agents evaluate and hand off, the final status
    // (privacy_compliance_engineer) runs the lifecycle and the
    // Definition-of-done gate passes into done.
    const doneDetail = await waitForStatus(ticket.id, "done", 60_000);
    expect(doneDetail.blocked).toBeNull();
    const results = doneDetail.test_results;
    expect(results?.unit?.passed).toBe(true);
    expect(results?.integration?.passed).toBe(true);
    // The ticket is not dashboard-facing: no browser e2e is required or
    // recorded.
    expect(results?.e2e ?? null).toBeNull();

    // The Definition-of-Ready verification plan was derived from the baked
    // change's verification-plan.json and confirmed runnable.
    const plan = doneDetail.verification_plan;
    expect(plan).not.toBeNull();
    expect(plan?.unit?.runnable).toBe(true);
    expect(plan?.integration?.runnable).toBe(true);
    expect(plan?.unit?.test_paths).toContain("tests/unit.rs");
    expect(plan?.integration?.test_paths).toContain("tests/integration.rs");
    expect(plan?.environment).toBeTruthy();

    // Honest suite results: explicit executed status, repository-relative
    // evidence paths, and a repository-relative output_ref under the change's
    // evidence directory.
    for (const suite of [results!.unit!, results!.integration!]) {
      expect(suite.status).toBe("executed");
      expect(suite.evidence?.length ?? 0).toBeGreaterThan(0);
      for (const path of suite.evidence ?? []) {
        expect(path).toMatch(/^openspec\/changes\/demo-change\/evidence\//);
      }
      expect(suite.output_ref).toMatch(/^openspec\/changes\/demo-change\/evidence\//);
    }
    expect(results?.residual_risk ?? null).toBeNull();

    // The post-Done project lifecycle archived the change, refreshed the
    // project guidance block, and committed the result.
    const lifecycle = doneDetail.lifecycle;
    expect(lifecycle).not.toBeNull();
    expect(lifecycle?.change_id).toBe("demo-change");
    expect(lifecycle?.completed).toBe(true);
    expect(lifecycle?.archived).toBe(true);
    expect(lifecycle?.archive_path).toMatch(/openspec\/changes\/archive\/.*demo-change/);
    expect(lifecycle?.committed).toBe(true);
    expect(lifecycle?.commit_sha).toMatch(/^[0-9a-f]{40}$/);
    expect(lifecycle?.branch).toBeTruthy();
    expect(lifecycle?.guidance_updated).toBe(true);
    expect(lifecycle?.error ?? null).toBeNull();

    // The stub verifier formalized the change's intent; the runner verified
    // the Lean proof against the actual proposal/built-code/test-code bytes
    // before the Definition-of-done gate passed.
    const proof = doneDetail.intent_proof;
    expect(proof?.verified).toBe(true);
    expect(proof?.change_id).toBe("demo-change");
    expect(proof?.error ?? null).toBeNull();
    expect(proof?.proposal_sha256).toMatch(/^[0-9a-f]{64}$/);
    expect(proof?.lean_version).toContain("4.37.0");
    expect(proof?.claims.length).toBe(1);
    const claim = proof!.claims[0];
    expect(claim.outcome_id).toBe("outcome-1");
    expect(claim.theorem).toBe("demo_outcome_holds");
    expect(claim.required_suites).toEqual(["unit", "integration"]);
    const kinds = claim.artifacts.map((artifact) => artifact.kind);
    expect(kinds).toEqual(["proposal", "built_code", "test_code"]);
    expect(claim.artifacts.map((artifact) => artifact.path)).toEqual([
      "openspec/changes/demo-change/proposal.md",
      "openspec/changes/demo-change/evidence/built_code.rs",
      "openspec/changes/demo-change/evidence/test_code.rs",
    ]);
    for (const artifact of claim.artifacts) {
      expect(artifact.sha256).toMatch(/^[0-9a-f]{64}$/);
    }

    // The already-open board and drill-down agree live: the card sits in Done
    // and the drawer renders the verified intent proof with its claims and
    // artifact digests — still without navigating or reopening.
    await expect(detailPane).toContainText("Intent proof");
    await expect(detailPane).toContainText("verified");
    await expect(detailPane).toContainText("demo-change");
    await expect(detailPane).toContainText(claim.theorem);
    await expect(detailPane).toContainText(claim.statement);
    await expect(detailPane).toContainText("outcome-1");
    await expect(detailPane).toContainText(
      "openspec/changes/demo-change/evidence/built_code.rs",
    );
    await expect(detailPane).toContainText(claim.artifacts[1].sha256);
    await expect(detailPane).toContainText("unit, integration");
  });

  test("a verifier ok without recorded results is refused at the final status and blocks at the threshold", async ({
    page,
  }) => {
    test.setTimeout(240_000);

    // The ticket title carries the stub's marker: its verifier answers ok
    // but records nothing (record-test-results D1's failure path). It links
    // its own change directory so the first test's recorded results cannot
    // leak in. The ladder to verifying is the same as the first flow; the
    // actions go through the API — the drill-down interactions are the
    // first test's cover.
    const created = await api("POST", "/api/tickets", {
      title: "Compose no recorded results (no recorded results)",
      change_id: "demo-change-no-results",
    });
    expect(created.status).toBe(201);
    const ticket = (await created.json()) as { id: string };
    expect(ticket.id).toBeTruthy();

    const blockedForApproval = await waitForStatus(ticket.id, "blocked");
    expect(blockedForApproval.blocked?.case).toBe("proposal_approval");
    await api("POST", `/api/tickets/${ticket.id}/approve`, {});
    await api("POST", `/api/tickets/${ticket.id}/resume`, {});

    // The stub implementer fails three consecutive steps again (→ blocked,
    // repeatedly-failing-loop), then a second resume lets it succeed and
    // hand over to the verifier.
    const blockedForFailures = await waitForStatus(ticket.id, "blocked", 60_000);
    expect(blockedForFailures.blocked?.case).toBe("repeatedly_failing_loop");
    await api("POST", `/api/tickets/${ticket.id}/resume`, {});

    // The verifier answers ok with nothing recorded: the runner attaches
    // nothing and hands off along the chain. The DoD gate refuses the final
    // transition from privacy_compliance_engineer to done, and that refused
    // final-status step is recorded as failed (record-test-results D3). The
    // reconcile loop re-derives the final-status trigger — a refused DoD
    // never waits for human input — so the final status step retries until
    // the consecutive-failure threshold blocks the ticket for a human.
    const blocked = await waitForStatus(ticket.id, "blocked", 120_000);
    expect(blocked.blocked?.case).toBe("repeatedly_failing_loop");
    expect(blocked.blocked?.prior_status).toBe("privacy_compliance_engineer");
    // The refusal's unmet criteria ride as the failures' evidence: the
    // blocked card names what the gate found missing.
    expect(blocked.blocked?.evidence).toContain("unit test results are recorded");
    expect(blocked.blocked?.evidence).toContain("integration test results are recorded");
    expect(
      blocked.blocked?.evidence.some((criterion) =>
        criterion.startsWith("the Lean intent proof verifies"),
      ),
    ).toBe(true);
    // Nothing was ever attached: no recorded results on the ticket, and the
    // failed proof result names the missing intent-proof manifest.
    expect(blocked.test_results).toBeNull();
    expect(blocked.intent_proof?.verified).toBe(false);
    expect(blocked.intent_proof?.error).toContain("intent-proof.json");

    // The board shows the blocked card with the escalation.
    await page.goto(boardUrl());
    const blockedCard = cardInColumn(page, ticket.id, "blocked");
    await expect(blockedCard).toBeVisible();
    await expect(blockedCard).toContainText("repeatedly failing loop");
  });
});
