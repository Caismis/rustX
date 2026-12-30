# goal (#366) discovery patch

Case: `goal`, owners `root,durable`, affected `6487224c5`, reference `a775e7094`, PORT `4866c45d9`, BASE `6f193671d`.
Fault: `src/goal.rs` `GoalDomain::pause_if_current` compares only `goal.reference.id` (revision dropped).

## Patches

| File | Applies to | sha256 |
| --- | --- | --- |
| `goal.discovery.patch` | combined arm (PORT tree) | `7d8747f2be525dd3bcb3b0585bd85cd9ae63205ae6fb59fbfc48706cbdec0f4c` |
| `goal.discovery.base.patch` | base arm (`tests/`, `crates/rustx-durable/src` from BASE; `src/goal.rs` from PORT) | `51e6734cd8b4023af618c1e3639d62fc6cb5c2895edb932efe92c3b07b5d62ce` |

Apply checks (`git apply --check` in extracted scratch trees under `scratch/`):
- PORT tree: `goal.discovery.patch` OK; `goal.discovery.base.patch` fails.
- Base-arm tree: `goal.discovery.base.patch` OK; `goal.discovery.patch` fails at
  `tests/boundary/durable/process_death/{conformance,child}.rs` because PORT added GoalLifecycle
  trace lines (`crate::trace_observation(...)`, `created:` note, admission gate in `GOAL_ROUND`) after BASE.
  The two variants remove the same tests. Only the context and those PORT-only trace lines differ.
  The other four file sections are identical.

## Removed test IDs (identical in both arms)

Root (`rustx` integration binaries):
- `boundary_suites::durable::process_death::conformance::goal350_process_death_after_adoption_interrupt_pauses_without_refund`
- `boundary_suites::durable::process_death::conformance::goal350_recovered_stale_goal_ref_cannot_pause_newer_authority`
- `boundary_suites::durable::process_death::conformance::goal350_recovered_human_interrupt_does_not_pause_unrelated_goal`
- `boundary_suites::durable::process_death::conformance::goal350_recovered_interrupt_stays_paused_across_a_second_reopen` (the fix's `goal350_disabled_recovery_interrupt_stays_paused_after_reenable`, later renamed)
  - along with the helper `recovered_adopted_interrupt`, the child scenarios `GOAL_REOPEN_PAUSED`, `GOAL_RECOVER_INTERRUPT`, `GOAL_RECOVER_STALE_INTERRUPT` and `HUMAN_RECOVER_INTERRUPT`, and `child.rs::recovered_interrupt`. All were added by a775e7094.
- `boundary_suites::subagent::conformance::goal350_subagent_terminal_publication_wakes_next_continuation` (added by the fix)
- `scripted_suites::extensions::goal350_old_attempt_cannot_pause_newer_goal_authority` (added by the fix: edit, pause/resume and replace, then an old interrupt)
- `scripted_suites::extensions::goal350_settlement_before_interrupt_leaves_active_unchanged` (added by the fix)
- `scripted_suites::extensions::goal350_background_cancellation_unblocks_goal_without_owning_a_turn` (the fix's `goal350_background_terminal_publication_wakes_next_continuation`, renamed)
- `scripted_suites::extensions::goal350_reopen_adopts_already_accepted_round_without_recharging` (added by the fix)

rustx-durable lib:
- `recovery::tests::goal350_recovery_correlates_only_the_unanswered_adopted_message`. The fix added this test in `src/runtime/recovery.rs`. It now lives in `crates/rustx-durable/src/recovery.rs`.

Root lib, assertion only (later equivalent):
- `goal::tests::disarm_preserves_admitted_work_and_resume_keeps_spent_rounds`. The patch drops
  `assert_eq!(reopened.pause_if_current(&admitted.reference).unwrap(), None)`.
  #661 (`1cb4b609a`, after the fix and before BASE) added this assertion. After a resume it checks that a stale `GoalRef` cannot pause the newer revision. That is the fix's contract ("A later revision (including pause/resume ...) wins unchanged"), and it is the only unit-level check that fails under the fault. `src/goal.rs` is not covered by `baseline()`, so the assertion is present in both arms. The rest of the test is kept.

## Withheld registry entries

- `test-support/trace_cases.py` (combined arm only, absent at BASE): the `GoalLifecycle` entry, whose only test is the withheld `goal350_process_death_after_adoption_interrupt_pauses_without_refund`. The root build step `Package the root trace harness and companions` runs `trace_artifacts.py`, which requires every trace test in the library harness listing. Run 52784566116 failed there with `missing or duplicate trace test`. Without the entry, `trace_artifacts.py`, `verify_traces.py` and `ci_inventory.py` skip the GoalLifecycle trace. `trace_cases.py` pairs no test with a separate expectation file.
- The `GoalLifecycle` witnesses in `verify_lifecycles.py` (`competing_goal_references_charge_only_the_winning_message`, `goal_round_survives_process_death_at_both_commit_boundaries`) are not withheld, so they stay.

## Not withheld (reasons)

- Updated expectations that the type change forces, `ResumeDisposition::ContinueAdoptedTurn { goal: None }`. These are in `tests/durable/recovery.rs`, `tests/boundary/durable/process_death/conformance.rs`, the goal84 test in `tests/scripted/extensions/mod.rs`, and the `src/runtime` tests. The pre-fix unit variant no longer compiles. All of them are Human/no-Goal cases with no interrupt or revision content.
- `goal::tests::goal351_interrupt_pause_commits_active_to_paused_and_nothing_else` and the `goal351_atomic_round_frontier...` call sites. The fix only renamed `pause_current` to `pause_if_current(&current_ref)` there, and the pre-fix form does not compile. They pass the current reference, so they do not see the fault.
- v2 additions, which I do not count as later equivalents:
  - `crates/rustx-durable/src/sqlite/inbox/tests/goal_lifecycle.rs` (`competing_goal_references_charge_only_the_winning_message`, `generated_inbox_goal_history`, `goal_round_survives_process_death_at_both_commit_boundaries`). These test store-level `accept_goal_round` round accounting from #84, never call `pause_if_current`, and cannot reach the fault.
  - `crates/rustx-types/src/goal_lifecycle.rs` `every_mutation_checks_both_parts_of_the_observed_reference`. This tests the `transition()` CAS from #84. Under the fault, `pause_if_current` passes the *current* reference to `transition`, so this test cannot detect the fault and does not copy the fix's interrupt assertion. It is kept.
- The `goal351_*` interrupt tests in `scripted_suites::extensions` and the goal84 process-death tests come from before the fix. They do no edit before the interrupt, so they pass under the fault.
- `GOAL_ROUND` in child.rs (used by the goal84 test) is kept. Its PORT-only `created:` note is now unread, which is harmless.

## Compile and lint

CI runs `cargo clippy --workspace --all-targets -- -D warnings`. I checked every helper the removed code used (`wait_note_prefixed`, `crate::trace_observation`, `wait_model_parked`, `seed_detached_execution`, `todo_tool_runtime`, `stop_turn`, `support::fake::model_release`, `goal_runtime`, `adopted`, `request_started`, `fold_all`, `base_evidence`, `envelope`) and each still has other call sites. Imports are still used. No `#[allow(dead_code)]` was needed. `compose_parent_runtime_plane(.., with_goal, ..)` keeps its parameter, now always passed `false`. That does not trigger a lint. Nothing was compiled, as instructed.

## Unresolved leakage and risks

- Docs (`docs/goal-extension.md`, `docs/process-death-conformance.md`) and `test-support/rust-shard-weights.json` still name the removed IDs. No check enforces this. `rust_test_shards.py` only looks up the weights of listed tests, so a stale entry has no effect.
- Formal GoalLifecycle TLA+/Lean models (`.agents/skills/verify-goal-lifecycle`) never read `src/goal.rs`.
- I found no other remaining root or durable test that edits, resumes or replaces a Goal between admission and interrupt, so discovery probably relies on nothing besides the withheld tests. Expect a miss.
