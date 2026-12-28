# Agent roles and activation reports

[Issue 751](https://github.com/Caismis/rustX/issues/751) builds on [PR 754](https://github.com/Caismis/rustX/pull/754) after the merge of #755. This review covers the work above `7e6e7fdc6`.

The native role catalog owns built-ins and Markdown definitions. Workflow and interactive admission share that resolution. The native registry owns the conversation, its activations and the completion route. The workflow run retains its own result. Model calls now use the five `agent__` methods. Model-facing aliases, role TOML, role-specific model and timeout settings and per-call tool overrides were removed. Native client control operations remain available. Existing role files must be rewritten explicitly.

## Interrogate

Three independent Astra 6.3 medium reviewers tried to break the change. The goal was to keep the selected child and its answer reachable, apply current restrictions on resume and deliver every accepted ordinary completion exactly once.

| Reviewer and reproduction | Observed before repair | Retest |
| --- | --- | --- |
| Delivery · Kill the server after accepting a follow-up guarded by a1. Restart with a2 pending. | The database marked a2 collected but replay returned `stale_activation`. | The original call returned a2 with `activation_started=true` and an unknown physical outcome. There were two child requests in total. |
| Delivery · Interrupt a batch with one completed and one waiting child by steering or queuing input. Put a third spawn after the batch. | A third task started. The first fix also reported `Missing Code Mode store outcome`. | The fast result remained collected. The other wait detached and its notice was adopted. The provider saw no third task and no store error. |
| Delivery · Ask for the archived answer of a one-shot after restart and read the first line. | The former execution client's path no longer existed. | A 70,013-byte report returned the expected first line from its sealed bytes. |
| Delivery · Start a background Job during a2. Read a1, then a2. | Both answers showed Job 1000. | Only a2 reported the running Job. |
| UI · Open an unpaged child from a Code Mode receipt. | The task link appeared only after manual paging. | Exact status lookup opens the child directly. The previous activation's report remains reachable after resume. |
| UI · Open a detached one-shot while it is running. | The enabled composer sent one rejected message. | Stop stays available. Native status and dispatch receipts both suppress steering. |
| UI · Expand a list with a completed activation in an unavailable conversation. | Only the successful outcome appeared. | Availability and the last outcome are shown separately. |
| Roles · Remove read and extension access from reviewer.md before recovering its conversation. | A valid follow-up returned InvalidState. | The model received the same history and original instructions with zero tools. A revised definition cannot add authority to an existing conversation. |

No findings were dropped from any review. The store diagnostic and extra launch shared the input-detachment path and were retested together. The controls for call limits and earlier deadlines passed.

## Screenshots

All examples use synthetic workspaces and model responses.

| View | Before | After |
| --- | --- | --- |
| Empty catalog | [Installed roles](before-roles.png) | [Built-in and installed counts](after-roles.png) · [Explore](inspect-explore.png) |
| Editing | [Previous form](before-editor.png) | [Markdown role](after-editor.png) · [Capabilities](after-capabilities.png) · [Repair](repair-role.png) |
| Narrow dark layout | [Previous form](before-mobile.png) | [390 px editor](after-mobile.png) · [Task receipts](after-receipts-mobile.png) |

[Workflow profile picker](agent-role-picker.png) · [Dispatch followed by return 42](code-mode-dispatch.png) · [First activation after resume](first-activation-report.png)

## Requests observed with the scripted provider

The same review and follow-up produced two child answers in each run. All totals include one title request. Each binary ran its own harness. The direct-tool version is the parent of the Root tool change. The immediate base already used Code Mode.

| Run | Parent | Child | Total | Unexpected requests |
| --- | ---: | ---: | ---: | ---: |
| Direct tools · ce90785c4 · launch, list, wait, send, wait | 6 | 2 | 9 | 0 |
| Base · launch, list, wait, send, wait | 6 | 2 | 9 | 0 |
| This change · spawn with wait, list, send with wait | 4 | 2 | 7 | 0 |

The direct-tool Root initially had 11 tools. This version had 8, including Code Mode. The script knows which calls to use. There is no measured time to learn a method. Excluding title generation, the original direct-tool run sent 94,088 bytes of compact JSON including 71,268 bytes of tool schemas. This run sent 62,751 bytes including 40,070 bytes of schemas. Different revisions also change prompts and tools unrelated to agents.

The separate compaction scenario made 15 requests with zero failures. These counts describe the scripted conversations, not latency or model quality.

## Local results

All three TLA+ and Lean model pairs, negative controls and 26 Rust witnesses passed. The native subagent suite passed 23 tests and conformance passed 60 with 4 ignored. The focused process suite passed all five scenarios. One concurrent run reported “Fleet database unavailable” during the long report case. The failure did not recur in three isolated runs or the final five-case run. Its cause is unconfirmed.

Clippy passed for default and all features. Generated schema checks, Web lint and type checks passed. The full Web run passed 5,972 tests with six skipped before the last UI fixes. Focused reruns covered those fixes. The TUI run passed 1,459 with one skipped. Browser checks covered the role editor, workflows and native activation receipts. All four current benchmark scenarios passed the capture checks. Altering the follow-up activation or adding an unrelated UUID caused the expected failures. Live provider behavior and model quality were not tested.

## Reproduction

Run these checks from the source checkout. Use the repository's Rust toolchain and Node version. Point `TLC_JAR` and `LEAN_BIN` at the pinned model checkers. The process suite needs the installed product layout in `RUSTX_INSTALLED_PRODUCTS` and a local fake provider.

```sh
python3 test-support/verify_lifecycles.py SubagentLifecycle ExecutionOwnership RecoveryComposition
python3 test-support/prepare_native_tests.py -- cargo test --locked --all-features -p rustx --lib --test process --test subagent --test conformance --no-run
cargo test --locked --all-features -p rustx --test subagent
cargo test --locked --all-features -p rustx --test process -- --ignored parked_agent_wait steering_a_parked_script restart_replays_the_accepted one_shot_report_reopens delegated_mcp_deny
cargo test --locked --all-features -p rustx --test conformance
cargo test --locked -p rustx-durable activation_budget_survives_reopen
uv run --script benchmarks/runtime/model-references/run.py --bin-dir "$RUSTX_INSTALLED_PRODUCTS/rustx/bin" --output /tmp/agent-reference
uv run --script benchmarks/runtime/model-references/measure.py --candidate /tmp/agent-reference
pnpm --dir protocol/app-server check
pnpm --dir protocol/app-server typecheck
pnpm --dir web-console exec vitest run test/subagents.test.tsx test/subagent-tool-details.test.tsx test/workflow-agent-routes.test.ts
pnpm --dir web-console typecheck
pnpm --dir web-console lint
pnpm --dir tui typecheck
pnpm --dir tui test
```

The native browser checks use the repository's Chromium harness with `agent-native.spec.ts`, `agent-tool-selection.spec.ts`, `workflow.spec.ts`, `workflow-node-forms.spec.ts` and the narrow layout and accessibility cases. For the delivery race, the test-only negative control releases the launch gate before registering a waiter and detects the missing inline result. The production path commits ownership and waiter admission before releasing that gate.


For the direct-tool run, start in a clean checkout of `ce90785c4`. Use these commands from that revision. For the immediate base, use `7e6e7fdc6` and change the output directory.

```sh
CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked --workspace --bins
uv run --script benchmarks/runtime/model-references/run.py --bin-dir target/debug --output /tmp/direct-reference --scenarios agents
uv run --with tiktoken==0.12.0 python - <<'PYTHON'
import json, pathlib, runpy
check = runpy.run_path('benchmarks/runtime/model-references/measure.py')['check']
print(check(json.loads(pathlib.Path('/tmp/direct-reference/agents/capture.json').read_text()), True))
PYTHON
```

The final measurement command above checks the direct-tool capture. For the immediate base, inspect the agent request labels and failures in its capture instead.
