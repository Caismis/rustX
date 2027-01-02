# Permission modes — P01–P22 evidence map (Issue #544)

The [Automatic dispatch tests](../tests/scripted/agent/automatic.rs) count
executor starts, Auxiliary calls and human requests for 100 invocations per
operation. They verify Write and Edit on disk through the Execution Client
and use counting executors for Bash and MCP. The [permission rules](permission-modes.md)
list the trusted defaults. The table records additional coverage and remaining gaps.

| ID | Requirement (short) | Evidence today | Gap |
| --- | --- | --- | --- |
| P01 | Built-in + external origin matrix | `src/runtime/permission/{matrix,classify,decision}.rs` unit tests; lifecycle Plan / Automatic / Full Access paths in `tests/scripted/agent/lifecycle.rs` | Not every external origin has a dedicated scripted matrix case |
| P02 | Same catalog across modes | The [installed direct Write test](../tests/process/app_server/code_mode_permissions/contracts.rs) compares every declaration across all three modes and checks counts at approval, rejection and cancellation. | This comparison covers the eight direct declarations. |
| P03 | Deny/Ask/Allow/Default precedence | `crates/rustx-declarations/src/runtime/permission/resource.rs`, `matrix::tests::mcp_annotations_change_only_mode_defaults` and the Automatic dispatch tests | Cross-origin Ask/Allow matrix suite incomplete |
| P04 | Workspace shadows Global resource | Runtime composition + MCP binding tests under `src/local_runtime/` | UI visibility covered in Web; TUI still mode-only |
| P05 | `PLAN.md` exact target | `only_bound_ordinary_workspace_targets_skip_automatic_review`, exact PLAN tests and `a_leaf_replaced_between_prepare_and_commit_is_rejected_at_the_target` in the Execution Client | Physical identity remains Client-owned |
| P06 | ZCode Bash AST/argv corpus | `src/runtime/permission/bash/` (brush-parser AST + ZCode@b95ebaffe flag/callback tables); Readonly, Routine and excluded arguments in `bash/mod.rs`, complete-command review in `automatic.rs`; pin/license in `docs/permission-modes.md` | Corpus breadth vs upstream still thinner than ZCode's full suite |
| P07 | Third-party schema and arguments | `crates/rustx-tool-schema/src/schema/tests.rs` checks references, compositions and property counts. `executor_receives_required_root_and_nested_business_fields` checks the execution boundary. | [Web rendering](../web-console/test/trajectory-tool-arguments.test.tsx) |
| P08 | Reviewer decisions and failures | [Installed approval tests](../tests/process/app_server/code_mode_permissions.rs) cover Allow, Deny, Ask, invalid responses, timeouts and cancellation. | [Review limits](../src/runtime/permission/review.rs) |
| P09 | Human multi-client races | Interaction coordinator / lifecycle Ask tests | Cross-client race suite incomplete |
| P10 | Child create / send / resume / old activation | Subagent start `approval_mode` on `SubagentStartSpec`; conformance cases use a Plan Ask rule (`tests/boundary/subagent/conformance.rs`) | Inactive-resume vs new-activation policy contrast case thin |
| P11 | Workflow visit and retry approval | Workflow permission gates in `src/runtime/workflow/` tests | [Installed workflow cases](../tests/process/app_server/code_mode_permissions.rs) |
| P12 | Goal / Scheduler admission policy | Goal Complete/Blocked Allow; create/schedule mutation Deny/Review in matrix + tool surface | Future-trigger admission policy case thin |
| P13 | Frozen permission mode | [Process-death tests](../tests/boundary/durable/process_death/) exercise a pending and a settled oversized Write. | [Activation and handoff tests](../tests/process/app_server/code_mode_permissions.rs) |
| P14 | Concurrent complete C/A/B → results A/B/C | `parallel_tool_results_commit_in_canonical_call_order` in `tests/scripted/agent/lifecycle.rs` | — |
| P15 | Allowed work while sibling awaits Ask | `parallel_batch_allows_independent_work_while_sibling_awaits_ask` in `tests/scripted/agent/lifecycle.rs` | — |
| P16 | Background Bash ownership | Bash background dispatch + text_spill fixtures; Full Access lifecycle fixtures | — |
| P17 | Todo / Goal / Schedule races | Todo sequential barrier + goal revision tests | Conflicting revision stress suite thin |
| P18 | Sparse first / change / compaction reminder | `crates/rustx-transcript/src/runtime/permission/reminder.rs`; agent-loop permission reminder placement | Compaction-trigger reminder proof thin |
| P19 | No Agent Status dependence | Reminder path independent of status extension; child resume inherits mode | Explicit Status-disabled reminder case thin |
| P20 | Process death / reconstruction | `tests/boundary/durable/process_death/` Plan Ask + Full Access fixtures | Archive/reconstruction under broader grant denial case thin |
| P21 | Web, TUI and App Server | [Web approval](../web-console/test/interaction-reading.test.tsx), [TUI presentation](../tui/test/tool-card.test.ts) and [generated contract](../protocol/app-server/v110.ts) | TUI lacks an interactive MCP permission editor. |
| P22 | Sensitive operations and unattended approval | [Scheduled Workflow tests](../tests/scripted/app_server/schedule/workflow.rs) cover invalid review with and without a live responder. | [Automatic trust boundaries](permission-modes.md#automatic-workspace-edits) |
