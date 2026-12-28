# Workflow admission and execution

[Issue 752](https://github.com/Caismis/rustX/issues/752) builds on [PR 754](https://github.com/Caismis/rustX/pull/754) at fbd7c8517. The reviewed commit is [fa6d3f305](https://github.com/Caismis/rustX/commit/fa6d3f3054be66ab6395196d7ea77db4c95408e4). All screenshots use synthetic workspaces.

## What changed

An effective YAML file gives the caller a way to request a workflow. The native compiler checks every branch. Admission resolves roles and exact selectors, prepares the selected sources, validates contracts and binds the resulting program to the caller. Each invocation keeps its own Run, evidence and deadline. The workflow can give a reviewer the original change and plan without giving that reviewer the Git method.

| Removed behavior | Remaining callers and owner |
| --- | --- |
| Root membership list, membership writer, switch benchmark and generated fields | No membership writers remain. Native discovery owns the catalog. CLI, Web, templates and scheduling consume effective definitions. Session grants still constrain execution. |
| Preparing the union of workflow services on startup | Explicit policy requirements and ordinary tool selection still declare their own demand. Workflow request and schedule admission use InvocationResources. The capability coordinator revokes changed connections under the dispatch lock. |
| Repeating output corrections and resetting time at child entry | Native execution owns the Run deadline. The activation store records a single consumed correction. The registry supervises node Jobs until settlement. |
| Joining script children by a display name or shared top-level ID | Native trace binds the Run to its invocation. Web and TUI project each occurrence and child sequence separately. |

Omitting timeout_seconds now allows an hour. Explicit 600 and 7200.001 remain unchanged. Old agent.workflows keys are rejected. No rewrite runs on open.

## Interrogate

The goal was to catch any path that could issue a call before admission, advance without evidence or hide the correct Run or repair result. Two independent Astra 6.3 medium reviewers returned findings. The timing reviewer stopped before returning a verdict. The checks below cover timing separately.

| Reviewer and reproduction during review | Failure before the fix | Verified result |
| --- | --- | --- |
| Native · bash probe/check arg | One tools/call occurred before the later selector failed with a missing pr. | One catalog read, zero business calls. |
| Native · bash probe/trace stale | A provider required patch but the node expected text. The plan received “Wrong contract.” | One catalog read, zero business calls. |
| Native · bash probe/trace empty | An empty content array reached the plan and produced “Missing rollback tests.” | One call, then “Tool result has no text part”. No plan or child. |
| UI · node --test test/repro-752.test.ts in TUI | The plain script rendered both children. Native and descriptor-backed history failed to show them. | Four repro cases passed, including reused IDs. The committed projection tests cover correlation and pagination. |
| UI · vitest run test/repro-752.test.tsx in Web | The alert still contained “Check failed: offline” after repair. | The committed workflow-fields test observes the error, rechecks and verifies the alert disappears. |

The native probes used a temporary release fixture and a fake Git server. Each rejection produced only the outer request and its follow-up. One preliminary denial report was dropped because it used an earlier binary. Repeating it against the updated server gave zero catalog reads and zero business calls. No UI reports were dropped. The timing review returned no findings to evaluate. The commands in the table identify the scratch reproductions. Use the committed equivalents below for a fresh checkout.

The plugin regression additionally kept a lease open while replacing the source twice. The old version initially remained callable. The coordinator now revokes workflow connections on observation and publication. Only the current package may append a call.

## Browser evidence

The inspector keeps role and task visible, with node tools and error handling collapsed. “Configure agent here” is the description authored in the fixture. Repair retains the selected node, draft, viewport and exact custom seconds.

| View | Before | After |
| --- | --- | --- |
| Desktop | [Agent inspector](before1280.png) | [Agent inspector](after1280.png) |
| Narrow | [Agent inspector](before390.png) | [Agent inspector](after390.png) |
| Dependencies | [Missing reviewer and Git](missing-reviewer-and-git.png) | [Only reviewer missing](missing-reviewer.png) |
| Ready for preparation | [Desktop](cold1280.png) | [Narrow](cold390.png) |
| Time | [Presets and exact seconds](timeout-presets.png) | [Review waiting on a decision](review-en.png) |

The browser suite used the repository's pinned Playwright image. The first run passed 53 of 58. Four cases needed the matching installed Code Mode worker and one opened a namesake fixture. The affected cases passed on rerun, including history at both widths, delivery after restart, template creation, repair and English and Chinese Review. All 11 run canvas cases passed. The template flow stages two workspaces and sends a conversation request from the second. Opening the template or repairing a dependency does not execute the workflow.

## Reproduction

Run these from the repository root with the repository toolchains. Set TLC_JAR and LEAN_BIN and provide local product bundles with matching server, client and Code Mode binaries through RUSTX_INSTALLED_PRODUCTS. The checks here used local debug binaries in the product layout, a provider emulator and fake Git. They did not use real credentials.

```sh
python3 test-support/verify_lifecycles.py WorkflowComposition WorkflowExecution ScheduledWorkflow
python3 test-support/prepare_native_tests.py -- cargo test --locked --all-features -p rustx --lib --test process --test conformance --test tools --test subagent --test contracts --test cfg3_catalog --no-run
cargo test --locked --all-features -p rustx --lib -- --test-threads=7
cargo test --locked --all-features -p rustx --test process -- --include-ignored workflow capability_startup release_review
cargo test --locked --all-features -p rustx --test conformance -- --include-ignored workflow
cargo test --locked --all-features -p rustx --test tools -- workflow mcp_runtime
cargo test --locked --all-features -p rustx --test subagent --test contracts --test cfg3_catalog
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
python3 -m unittest discover -s test-support
cargo run --locked --all-features -p rustx --example generate_schemas
cargo run --locked --all-features -p rustx --example generate_app_server_protocol
(cd protocol/app-server && node generate.mjs)
git diff --exit-code -- schemas protocol/app-server
pnpm --dir web-console typecheck
pnpm --dir web-console lint
pnpm --dir web-console exec vitest run
pnpm --dir web-console test:e2e workflow composer-workflow removed-capability-history mcp-cold-navigation mcp-startup fleet-resources resources
pnpm --dir tui typecheck
pnpm --dir tui test
```

### Observations

- Release review uses the issue YAML, the reviewer with read access, an offline docs server and a Git server excluded from ordinary selection. Discovery has zero prepares and calls. The single selector makes one catalog read and one business call. The repeated selector makes one catalog read and two calls. The child sees the original change and plan without the Git method.
- The inactive-branch witness deliberately bypasses admission in a test run. It detects one early call. Normal admission blocks the same graph with zero calls. The other committed checks include release_check_rejects_incompatible_fixed_contracts_before_any_call, native_failure_matrix_and_explicit_projection_commit_no_business_values, workflow_child_collects_output_before_returning_a_result and script_workflow_runs_project_the_exact_parent_and_child_after_reverse_completion.
- Web passed 5,967 tests with six skipped. TUI passed 1,460 tests with one skipped. Both type checks and Web lint passed, including keyboard, theme, modal and effect checks. Generated schemas and protocol types matched on a second generation. All 46 test-support checks passed.
- The three FULL models rejected their named mutations and verified 32 native witnesses. Both Clippy configurations, formatting, 16 process cases including release review and returning 42, 10 conformance cases, 20 tool cases, 23 subagent cases, 29 catalog cases and 36 contract cases passed. The HTTP profiling case needs a live endpoint and was skipped.
- The full library invocation completed with 5,833 passes, nine failures and 48 ignored tests. The affected failures were a cold workflow shown as disabled during offline inspection, two tests still relying on membership to reject or publish changes, and two ordinary delegation tests caught by the workflow generation check. The corrected CLI reports unprepared, requestable and exit code 3. The publication test creates the file at edit time. Only a workflow binds the prepared generation to a Run.

The final build passed 602 focused library checks. A separate six-case retest passed all five affected failures and the plugin revocation case. For a targeted rerun use the following filters.

```sh
cargo test --locked --all-features -p rustx --lib -- cfg237 web08_source_and_session_cas workflow capability_inspection resource_source plugin_packages mcp_readiness issue459_native tools::native::subagent::tests
cargo test --locked --all-features -p rustx --lib -- cfg237_cold_workflow_is_requestable web08_source_and_session_cas issue459_new_inherited_agent_does_not_hold_back_catalog_publication sealed_task_reaches_the_child_through_the_intrinsic t02_subagent_created_after_publication_inherits_admitted_policy plug641_p3_version_and_force_move_directory_and_adopted_binding
```

### Existing failures and coverage limits

These four library failures also reproduced on the retained #751 build. Reproduce with the same library command and the filters below. They involve retry feedback, Skill reader availability, Code Mode registration and the tool selection fixture. They remain for the parent branch follow-up. The broad suite count above predates the focused fixes.

```sh
cargo test --locked --all-features -p rustx --lib -- \
  corrective_overflow_transient_retry_retains_latest_input_and_context \
  skill_prompt_uses_the_available_reader \
  script_values_cannot_forge_native_receipts_or_controls \
  exact_selection_reaches_provider_requests_and_domain_skill_projection
```

The tests separate the native double call, reverse completion in history, human Review, restart, focus and delivery checks. There was no single browser scenario combining two simultaneous Reviews, process death, a lost response and paginated reconnect. Static compatibility checks cover the workflow schema subset. Rendered arguments and real results are validated at runtime. No claim is made about a live third-party Git service.
