---
name: verify-workflow-composition
description: Verify workflow agent budgets, fixed leaf admission and nested control outcomes.
---

# Verify workflow agent budgets, fixed leaf admission and nested control outcomes

**syncCommit** `41ba8462d756daf42d5815a8093c82289d762239`

## Run

From the repository root with Java, TLC, Lean 4.19.0 and the Rust toolchain, run

```sh
python3 test-support/verify_lifecycles.py WorkflowComposition
```

Set `TLC_JAR` and `LEAN_BIN` for nonstandard installations. Use `--formal-only` to skip the Rust witnesses. The runner checks [TLC](model/WorkflowComposition.tla) with [these rules](model/WorkflowComposition.cfg), audits [Lean](model/WorkflowComposition.lean) and requires each [mutation](model/mutations.json) to fail at its named check.

## Trace a counterexample

Compare the first divergent step with the corresponding Rust witness. Reproduce the ordering in Rust before reporting a defect. If Rust rules out the trace, refine the transition and rerun both checks before advancing the sync commit.

| Rule | Rust boundary | Witness |
| --- | --- | --- |
| AllDependenciesBeforeEffects | `InvocationResources::prepare` in `src/runtime/workflow/admission.rs` requires admission of every branch before dispatch. | `workflow_discovery_is_cold_and_admission_prepares_only_selected_sources`, `release_check_reports_both_blockers_before_dispatch`, `invalid_fixed_arguments_in_an_inactive_branch_block_the_first_call` |
| SharedBudget | `admit` in `src/runtime/workflow/execution.rs` charges the shared run budget under a lock. Finish leaves cumulative charges intact. | `shared_admission_counts_agents_separately_and_rejection_commits_nothing`, `sibling_agents_share_one_budget_across_serial_graph_waves` |
| OnlyLeaves | `src/runtime/workflow/tool.rs` filters fixed tools by eligibility and foreground policy. Agents enter through their own node type. | `fixed_admission_rejects_orchestration_background_and_composite_leaves`, `agent_tool_branch_return_uses_committed_typed_binding` |
| UnknownDominates | `tool.rs` converts unproven terminality into OutcomeUnknown when the nested settlement guard expires. | `nested_control_guard_failure_preserves_unknown_instead_of_outer_timeout` |
| StableCommit | The outer executor in `src/tools/native/workflow.rs` preserves an already committed result across a later deadline. | `committed_completion_is_not_overwritten_by_later_cancel_or_deadline` |

## Bounds and assumptions

Two inspections represent an initial dependency and a final branch that may have a missing reference. Lean generalizes this check to any dependency count. TLC explores two competing agent siblings, one agent allowance, a fixed leaf and a forbidden composite candidate. A successful path joins one agent and one leaf. The second agent represents an alternative contender for the last allowance. Expire models the outer deadline. GuardFailure ends the local wait without establishing physical settlement. The model omits tool payloads, permissions and elapsed time.

Lean checks atomic rejection at the agent limit, a leaf step charge independent of that limit and unknown status through deadline arbitration. It assumes node classification is correct.

Use pstack’s `/statechart` to inspect the shortest failing trace. Reproduce the ordering in Rust and use `/maintain-formal-verification-skill` to update the mapping, checks and sync commit together.
