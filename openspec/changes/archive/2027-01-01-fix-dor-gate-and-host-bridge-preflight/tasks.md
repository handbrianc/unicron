# Tasks

## 1. Canonical preflight parser and error surfacing

- [x] 1.1 Replace the preflight deserializer with value normalization accepting `schema_version`, environment summary variants (including nested `environment.summary`), `probes`/`executables`/`probed_executables`/`tools`, `host_bridge_probes`, entry `probe`/`command`/nested `version_probe`/`path_probe`, and `version_or_bounded_output`/`bounded_output`/`output` aliases while preserving strict validation.
- [x] 1.2 Prefer available probed entries in `EnvironmentPreflight::tool`/availability checks, match qualified/probed entry names by effective executable aliases, and merge host-bridge probes so a host-available entry satisfies a host-bridge command.
- [x] 1.3 Add a ticket `environment_preflight_error` field and detailed change-preflight read result; propagate parse/validation errors through runner, server ready-input derivation, and gate refusal criteria instead of silently clearing the preflight.
- [x] 1.4 Add core tests for every live preflight shape, malformed artifact detail, environment summary extraction, host-bridge merge, and canonical validation failures.

## 2. Host-bridge command extraction and prompt schema

- [x] 2.1 Update `command_executable` to tokenize shell words, skip env assignments, unwrap `unicron host-exec`, and unwrap shell `-c`/`-lc` wrappers to the real tool basename.
- [x] 2.2 Add core gate tests for host-exec commands, shell wrappers, compound commands, and required executable coverage via host-bridge probes.
- [x] 2.3 Add exact canonical preflight JSON shape guidance and host-bridge probing rules to planner and gatekeeper prompts.

## 3. Preflight precedence and gatekeeper review refusal

- [x] 3.1 Prefer linked change preflight summary over the project cache for planner prompts; keep project cache as fallback and adjust prompt wording.
- [x] 3.2 Treat gatekeeper `failed:` verdicts at Proposed as review refusals: record a refused Proposal gate result, include it in retry context, and do not increment consecutive failures or block via the repeated-failure loop.
- [x] 3.3 Preserve immediate `contradictory-requirements` escalation and add orchestrator tests covering repeated Proposed review refusals and contradictory requirements.

## 4. Bounded ready remediation and durable checkpoint

- [x] 4.1 Publish a gatekeeper remediation trigger from reconcile for refused ready tickets with recorded approval, respecting in-flight/pending/throttle/bootstrap guards.
- [x] 4.2 Add the Ready/Gatekeeper remediation step ask and gatekeeper refusal context; convert a still-refused remediation advance into a failed remediation outcome.
- [x] 4.3 Add server/orchestrator tests for remediation trigger publication, prompt criteria, pass-through advance, and bounded retry.
- [x] 4.4 Extend `ProjectLifecycle` with checkpointing; implement git checkpoint commits (`unicron: checkpoint <change-id>`) in `SystemProjectLifecycle` and invoke before pre-verification progression; fail the step on checkpoint error.
- [x] 4.5 Add lifecycle and runner tests for checkpoint commit contents/message, `.unicron` exclusion, no-op commits, invocation ordering, and checkpoint failure blocking advance.

## 5. Transcript/session-close 404 cleanup

- [x] 5.1 Treat typed HTTP 404 from transcript fetch as remote-gone in snapshot finalization and close durable session records cleanly without endless retries.
- [x] 5.2 Suppress/avoid snapshot warnings for remote-gone sessions while preserving failures for non-404 snapshot errors and durable snapshot protections.
- [x] 5.3 Add server integration tests for first-attempt 404 snapshot cleanup, 404 close cleanup, and existing transient failure retry behavior.

## 6. Verification and lifecycle closeout

- [x] 6.1 Run `cargo fmt`, `cargo clippy`, and full workspace `cargo test`.
- [x] 6.2 Validate the OpenSpec change strictly, sync/archive the change, commit on the change branch, push, and open a pull request.
