---
name: verify-workflow-execution
description: Verify parallel workflow admission, cancellation and terminal publication.
---

# Verify parallel workflow admission, cancellation and terminal publication

**syncCommit** `41ba8462d756daf42d5815a8093c82289d762239`

## Run

From the repository root with Java, TLC, Lean 4.19.0 and the Rust toolchain, run

```sh
python3 test-support/verify_lifecycles.py WorkflowExecution
```

Set `TLC_JAR` and `LEAN_BIN` for nonstandard installations. Use `--formal-only` to skip the Rust witnesses. The runner checks [TLC](model/WorkflowExecution.tla) with [these rules](model/WorkflowExecution.cfg), audits [Lean](model/WorkflowExecution.lean) and requires each [mutation](model/mutations.json) to fail at its named check.

## Trace a counterexample

Compare the first divergent step with the corresponding Rust witness. Reproduce the ordering in Rust before reporting a defect. If Rust rules out the trace, refine the transition and rerun both checks before advancing the sync commit.

| Rule | Rust boundary | Witness |
| --- | --- | --- |
| Capacity | `src/runtime/workflow/execution.rs` limits pending work in `execute_graph`. Release frees a slot. | `parallel_runtime_capacity_one_waits_and_releases_for_every_branch` |
| ClosedAdmission | `admit` checks cancellation before charging a node. Cancel records the admitted set. | `cancellation_before_node_admission_starts_zero_executors` |
| DrainBeforeReport, EventuallyTerminal | `execute_graph` drains pending futures before returning the cancellation. | `parallel_runtime_cancellation_drains_every_admitted_child` |
| SingleTerminal | In `src/runtime/workflow.rs` the outer executor checks cancellation after awaiting the graph. Publish represents `run.settle` for the outer run. | `simultaneous_leaf_completion_outer_deadline_and_cancellation_have_one_terminal` |

## Bounds and assumptions

TLC explores three independent nodes sharing two slots. The winner represents only the outer decision. Cancellation can still win after all nodes join, including when a child already committed output. Cancel can close admission sooner. Release models local child settlement. Weak fairness of Next assumes the finite graph keeps making progress, excluding stuck children. Failure aggregation, retries and result contents are outside this graph.

Lean’s `first_wins` models one child’s `WorkflowOutputLatch`, exercised by `workflow_output_and_cancellation_have_one_linearized_winner`. This local latch does not determine the outer result. The separate `publish_once` proof checks that outer publication cannot increase the terminal count while any child remains live. It assumes the live count accurately represents ownership.

Use pstack’s `/statechart` to inspect the shortest failing trace. Reproduce the ordering in Rust and use `/maintain-formal-verification-skill` to update the mapping, checks and sync commit together.
