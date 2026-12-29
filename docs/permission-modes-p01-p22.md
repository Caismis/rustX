# Permission modes — P01–P22 evidence map (Issue #544)

The [Automatic dispatch tests](../tests/scripted/agent/automatic.rs) count
executor starts, Auxiliary calls and human requests for 100 invocations per
operation. They verify Write and Edit on disk through the Execution Client
and use counting executors for Bash and MCP. The [permission rules](permission-modes.md)
list the trusted defaults. The table records additional coverage and remaining gaps.

| ID | Requirement (short) | Evidence today | Gap |
| --- | --- | --- | --- |
| P01 | Built-in + external origin matrix | `src/runtime/permission/{matrix,classify,decision}.rs` unit tests; lifecycle Plan / Automatic / Full Access paths in `tests/scripted/agent/lifecycle.rs` | Not every external origin has a dedicated scripted matrix case |
| P02 | Mode change keeps tool set/schema | Mode reminders + schema decoration in `src/tools/schema.rs`; protocol `ExecutionPermissionMode` | Dedicated “same catalog across modes” conformance case thin |
| P03 | Deny/Ask/Allow/Default precedence | `crates/rustx-types/src/runtime/permission/resource.rs`, `matrix::tests::mcp_annotations_change_only_mode_defaults` and the Automatic dispatch tests | Cross-origin Ask/Allow matrix suite incomplete |
| P04 | Workspace shadows Global resource | Runtime composition + MCP binding tests under `src/local_runtime/` | UI visibility covered in Web; TUI still mode-only |
| P05 | `PLAN.md` exact target | `only_bound_ordinary_workspace_targets_skip_automatic_review`, exact PLAN tests and `a_leaf_replaced_between_prepare_and_commit_is_rejected_at_the_target` in the Execution Client | Physical identity remains Client-owned |
| P06 | ZCode Bash AST/argv corpus | `src/runtime/permission/bash/` (brush-parser AST + ZCode@b95ebaffe flag/callback tables); Readonly, Routine and excluded arguments in `bash/mod.rs`, complete-command review in `automatic.rs`; pin/license in `docs/permission-modes.md` | Corpus breadth vs upstream still thinner than ZCode's full suite |
| P07 | Complex MCP schema / elevation strip | Schema elevation strip + decoration in `src/tools/schema.rs`; executor prepare strips before business validate | MCP composition/cardinality corpus incomplete |
| P08 | Reviewer allow/deny/timeout/cancel | `src/runtime/permission/review.rs` + lifecycle Automatic paths | Broader malformed/truncation matrix thin |
| P09 | Human multi-client races | Interaction coordinator / lifecycle Ask tests | Cross-client race suite incomplete |
| P10 | Child create / send / resume / old activation | Subagent start `approval_mode` on `SubagentStartSpec`; conformance Ask proofs use Plan + `elevation_reason` (`tests/boundary/subagent/conformance.rs`) | Inactive-resume vs new-activation policy contrast case thin |
| P11 | Workflow visit and retry approval | Workflow permission gates in `src/runtime/workflow/` tests | [Installed workflow cases](../tests/process/app_server/code_mode_permissions.rs) |
| P12 | Goal / Scheduler admission policy | Goal Complete/Blocked Allow; create/schedule mutation Elevate/Review in matrix + tool surface | Future-trigger admission policy case thin |
| P13 | Mode edit vs new Attempt / old background | Attempt admission freezes mode; process_death Plan Ask fixtures (`tests/boundary/durable/process_death/`) | Explicit mode-edit-while-background linearization case thin |
| P14 | Concurrent complete C/A/B → results A/B/C | `parallel_tool_results_commit_in_canonical_call_order` in `tests/scripted/agent/lifecycle.rs` | — |
| P15 | Allowed work while sibling awaits Ask | `parallel_batch_allows_independent_work_while_sibling_awaits_ask` in `tests/scripted/agent/lifecycle.rs` | — |
| P16 | Background Bash ownership | Bash background dispatch + text_spill fixtures; Full Access lifecycle fixtures | — |
| P17 | Todo / Goal / Schedule races | Todo sequential barrier + goal revision tests | Conflicting revision stress suite thin |
| P18 | Sparse first / change / compaction reminder | `src/runtime/permission/reminder.rs`; agent-loop permission reminder placement | Compaction-trigger reminder proof thin |
| P19 | No Agent Status dependence | Reminder path independent of status extension; child resume inherits mode | Explicit Status-disabled reminder case thin |
| P20 | Process death / reconstruction | `tests/boundary/durable/process_death/` Plan Ask + Full Access fixtures | Archive/reconstruction under broader grant denial case thin |
| P21 | WebUI / TUI / protocol | Web `PermissionSelect` + MCP `ResourcePermissionSet` editor; TUI `/settings … approval`; protocol v79+ | TUI lacks interactive MCP three-mode editor (TOML/Web carry authoring) |
| P22 | Self-edit / injection / credentials / unattended Ask | Hard deny non-elevatable; review treats tool args as untrusted; unattended Ask fails closed (no silent Allow) | Sensitive paths have positive and negative fixtures. Ordinary files receive no secret scan |
