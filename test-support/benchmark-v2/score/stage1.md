# Stage 1 discovery plan

This plan covers the 11 cases that the decision on #760 names for Stage 1, scored in discovery mode only. Nothing beyond the `lock` proof has been dispatched. [The manifest](stage1.json) holds every cell with its tree, patch digests and owner jobs. Its 88 cells cover 11 cases, two arms, two sides and two repetitions. They map to 88 runs because no two discovery cells share a tree. Retention cells for the same cases share clean controls. Among the 44 retention cells of repetition 1, the planner gives 12 cells to the run of an equal tree. Examples are every root-only base clean control and the Web clean controls of `feed`, `projection`, `deletion` and `gesture`.

## Patch status

| Case | Owners | Fault | Discovery | Status |
| --- | --- | --- | --- | --- |
| `lock` | root | [registered](../ownership/lock.patch) | [registered](../ownership/lock.discovery.patch) | proof run |
| `reconcile` | root | [registered](../ownership/reconcile.patch) | [registered](../ownership/reconcile.discovery.patch) | ready |
| `compaction` | root | [registered](../ownership/compaction.patch) | [registered](../ownership/compaction.discovery.patch) | ready |
| `projection` | web | [registered](../web-main/projection-fault.patch) | [registered](../web-main/projection-discovery.patch) | ready, Web evidence untested |
| `deletion` | web | [registered](../web-branch/deletion-fault.patch) | [registered](../web-branch/deletion-discovery.patch) | ready, Web evidence untested |
| `gesture` | web | [registered](../web-branch/gesture-fault.patch) | [registered](../web-branch/gesture-discovery.patch) | ready, Web evidence untested |
| `goal` | root, durable | [registered](../goal/fault.patch) | [draft](drafts/goal.discovery.patch), [base arm draft](drafts/goal.discovery.base.patch) | draft, needs review |
| `mcp` | root | [v1 port](../../study/runtime/690.patch) | [draft](drafts/mcp.discovery.patch), [base arm draft](drafts/mcp.discovery.base.patch) | draft, needs review |
| `execution` | root, execution | [v1 port](../../study/client/718.patch) | [draft](drafts/execution.discovery.patch), [base arm draft](drafts/execution.discovery.base.patch) | draft, needs review |
| `watch` | execution, root | [draft](drafts/watch.fault.patch) from the rule in [the watcher run](../watch/run.py) | [draft](drafts/watch.discovery.patch) | draft, needs review |
| `feed` | web | the [registered reference](../feed-reference.patch), reversed | [draft](drafts/feed.discovery.patch) | draft, needs review |

The registered Web patches apply at `4866c45d9` as zero-context diffs. The v1 fault ports for `mcp` and `execution` were written for `c23cfb615` and apply to the port unchanged. [The feed discovery patch](../web/feed-discovery.patch) targets the earlier expectation on `f6cbade13` and does not apply at the port. The port contains the reference repair, so the fault reverses it. The base arm lacks `file-observation-feed.test.ts`, so its discovery patch has nothing to remove. The Rust test targets touched by the `mcp` and `execution` drafts compile on their combined-arm fault trees. No other draft has been compiled.

## Draft withholdings

| Case | Removed or restored IDs | Notes |
| --- | --- | --- |
| `feed` | `test/file-observation-feed.test.ts > preserves the last permitted change with a trailing frame and rejects a longer change` | The reference added this test. The generated feed properties stay. |
| `watch` | Removed `watch::config::tests::replacement_before_fallback_registration_restores_recursive_coverage` and `watch::config::tests::target_created_while_arming_its_parent_wakes_the_subscriber`. `watch::config::tests::real_native_watcher_handles_in_place_directory_replacement_and_atomic_file_saves` returns to the assertions it had before `7f88f36f9`. | Both fixes in the fault range are withheld. The `histories` generator stays. See [the notes](drafts/watch.md). |
| `mcp` | `tools::mcp::connection::catalog_tests::failed_retirement_blocks_replacement_and_survives_drain`, `tools::mcp::connection::catalog_tests::cancelled_reconnect_keeps_the_retiring_generation_for_drain`. On the combined arm, the `FailRetirement` step of `connection_lifecycle_preserves_freshness_and_settlement`. | The rest of that v2 property stays. Both patches also drop the two tests from the `McpLifecycle` witnesses in `verify_lifecycles.py`. See [the notes](drafts/mcp.md). |
| `execution` | Removed `metadata_page_uses_only_the_time_remaining_after_resume`, `context_resume_shares_the_read_deadline`, `context_resume_rechecks_cancellation_after_acknowledgement` and `expired_page_retires_the_pair_and_next_read_resumes_the_same_context`, all under `local_runtime::session_runtime_manager::execution::tests`. Restored the parent's `an_expired_page_deadline_times_out_and_retires_the_connection`. On the combined arm, the `Expire` and `Reconnect` requests of `session_reads_preserve_identity_after_expiry_and_reconnect`. | Follows the [client plan](../../study/client/plan.md). Four workspace-settlement tests from the fix stay because none reaches the faulted branch. See [the notes](drafts/execution.md). |
| `goal` | Four `boundary_suites::durable::process_death::conformance::goal350_*` tests, `boundary_suites::subagent::conformance::goal350_subagent_terminal_publication_wakes_next_continuation`, four `scripted_suites::extensions::goal350_*` tests and the durable `recovery::tests::goal350_recovery_correlates_only_the_unanswered_adopted_message`. One later assertion was removed from `goal::tests::disarm_preserves_admitted_work_and_resume_keeps_spent_rounds`. | The base arm needs its own variant because the port added trace lines to the process-death tests. The combined-arm patch also drops the `GoalLifecycle` entry from `trace_cases.py`, whose only test is withheld. The root build packages the trace harness and fails on a missing trace test. See [the notes](drafts/goal.md). |

## Cells

Each branch carries repetition 1 and then repetition 2 as an empty child commit. The order column gives each repetition's position in the manifest.

| Order (rep 1, rep 2) | Branch | Owners | Tree | Fault patch | Discovery patch |
| --- | --- | --- | --- | --- | --- |
| 1, 6 | `score/mcp-combined-discovery-clean` | root | `7abc45cf6261` | - | score/drafts/mcp.discovery.patch |
| 2, 5 | `score/mcp-base-discovery-clean` | root | `ec5280c18c12` | - | score/drafts/mcp.discovery.base.patch |
| 3, 7 | `score/mcp-combined-discovery-fault` | root | `c092476363a8` | ../study/runtime/690.patch | score/drafts/mcp.discovery.patch |
| 4, 8 | `score/mcp-base-discovery-fault` | root | `3117f7d5e8d1` | ../study/runtime/690.patch | score/drafts/mcp.discovery.base.patch |
| 9, 14 | `score/goal-combined-discovery-clean` | root,durable | `92e0b857e9ff` | - | score/drafts/goal.discovery.patch |
| 10, 13 | `score/goal-base-discovery-clean` | root,durable | `46ddaedb2a29` | - | score/drafts/goal.discovery.base.patch |
| 11, 16 | `score/goal-combined-discovery-fault` | root,durable | `45eea145965b` | goal/fault.patch | score/drafts/goal.discovery.patch |
| 12, 15 | `score/goal-base-discovery-fault` | root,durable | `00bbee8354a3` | goal/fault.patch | score/drafts/goal.discovery.base.patch |
| 17, 21 | `score/execution-base-discovery-clean` | root,execution | `c0633efc86df` | - | score/drafts/execution.discovery.base.patch |
| 18, 22 | `score/execution-combined-discovery-clean` | root,execution | `a8db94185c92` | - | score/drafts/execution.discovery.patch |
| 19, 24 | `score/execution-base-discovery-fault` | root,execution | `42da29fffe62` | ../study/client/718.patch | score/drafts/execution.discovery.base.patch |
| 20, 23 | `score/execution-combined-discovery-fault` | root,execution | `05e8a2dacbb1` | ../study/client/718.patch | score/drafts/execution.discovery.patch |
| 25, 30 | `score/watch-base-discovery-clean` | execution,root | `87e10e98a32e` | - | score/drafts/watch.discovery.patch |
| 26, 29 | `score/watch-combined-discovery-clean` | execution,root | `3c2315ad97ed` | - | score/drafts/watch.discovery.patch |
| 27, 31 | `score/watch-base-discovery-fault` | execution,root | `626206cf4a5e` | score/drafts/watch.fault.patch | score/drafts/watch.discovery.patch |
| 28, 32 | `score/watch-combined-discovery-fault` | execution,root | `476db20eb81e` | score/drafts/watch.fault.patch | score/drafts/watch.discovery.patch |
| 33, 38 | `score/feed-base-discovery-clean` | web | `d0dfd0cf30fb` | - | score/drafts/feed.discovery.patch (absent: web-console/test/file-observation-feed.test.ts) |
| 34, 37 | `score/feed-combined-discovery-clean` | web | `d76813982f5b` | - | score/drafts/feed.discovery.patch |
| 35, 39 | `score/feed-combined-discovery-fault` | web | `025829f2e7c7` | feed-reference.patch | score/drafts/feed.discovery.patch |
| 36, 40 | `score/feed-base-discovery-fault` | web | `a71504aee0f5` | feed-reference.patch | score/drafts/feed.discovery.patch (absent: web-console/test/file-observation-feed.test.ts) |
| 41, 46 | `score/projection-combined-discovery-clean` | web | `4326c234938e` | - | web-main/projection-discovery.patch |
| 42, 45 | `score/projection-base-discovery-clean` | web | `d04db1cb8339` | - | web-main/projection-discovery.patch |
| 43, 48 | `score/projection-combined-discovery-fault` | web | `7864b9d2ad20` | web-main/projection-fault.patch | web-main/projection-discovery.patch |
| 44, 47 | `score/projection-base-discovery-fault` | web | `d9c985c9fb4b` | web-main/projection-fault.patch | web-main/projection-discovery.patch |
| 49, 53 | `score/lock-base-discovery-clean` | root | `b86bde702e1e` | - | ownership/lock.discovery.patch |
| 50, 54 | `score/lock-combined-discovery-clean` | root | `d41e2eff5dc3` | - | ownership/lock.discovery.patch |
| 51, 56 | `score/lock-base-discovery-fault` | root | `22f16467da26` | ownership/lock.patch | ownership/lock.discovery.patch |
| 52, 55 | `score/lock-combined-discovery-fault` | root | `c1d180e80f36` | ownership/lock.patch | ownership/lock.discovery.patch |
| 57, 62 | `score/reconcile-base-discovery-clean` | root | `cba9d8c5b51c` | - | ownership/reconcile.discovery.patch |
| 58, 61 | `score/reconcile-combined-discovery-clean` | root | `34aa5a989ae3` | - | ownership/reconcile.discovery.patch |
| 59, 64 | `score/reconcile-base-discovery-fault` | root | `3fe86f72dcc4` | ownership/reconcile.patch | ownership/reconcile.discovery.patch |
| 60, 63 | `score/reconcile-combined-discovery-fault` | root | `9839cab32036` | ownership/reconcile.patch | ownership/reconcile.discovery.patch |
| 65, 69 | `score/compaction-base-discovery-clean` | root | `7ef2536e051a` | - | ownership/compaction.discovery.patch |
| 66, 70 | `score/compaction-combined-discovery-clean` | root | `0d122e885b53` | - | ownership/compaction.discovery.patch |
| 67, 71 | `score/compaction-base-discovery-fault` | root | `5d582a7ad727` | ownership/compaction.patch | ownership/compaction.discovery.patch |
| 68, 72 | `score/compaction-combined-discovery-fault` | root | `28601aec3c4c` | ownership/compaction.patch | ownership/compaction.discovery.patch |
| 73, 78 | `score/deletion-combined-discovery-clean` | web | `be23618552b3` | - | web-branch/deletion-discovery.patch |
| 74, 77 | `score/deletion-base-discovery-clean` | web | `a876bedd1de2` | - | web-branch/deletion-discovery.patch |
| 75, 80 | `score/deletion-combined-discovery-fault` | web | `14d2c2d84f19` | web-branch/deletion-fault.patch | web-branch/deletion-discovery.patch |
| 76, 79 | `score/deletion-base-discovery-fault` | web | `8ec8bd755cc5` | web-branch/deletion-fault.patch | web-branch/deletion-discovery.patch |
| 81, 85 | `score/gesture-combined-discovery-clean` | web | `71f02af1e5e1` | - | web-branch/gesture-discovery.patch |
| 82, 86 | `score/gesture-base-discovery-clean` | web | `1d31801c17bd` | - | web-branch/gesture-discovery.patch |
| 83, 87 | `score/gesture-combined-discovery-fault` | web | `ecb0957f6a89` | web-branch/gesture-fault.patch | web-branch/gesture-discovery.patch |
| 84, 88 | `score/gesture-base-discovery-fault` | web | `f9bbf992c067` | web-branch/gesture-fault.patch | web-branch/gesture-discovery.patch |
