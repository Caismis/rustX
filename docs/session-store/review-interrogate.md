# Interrogation of pi-durable-store (947dea653..f7793c7ba)

Adversaries (one per family, own worktrees): glm-5.3 (adv-1), minimax-m4 (adv-2), deepseek-v4.1-flash (adv-3), kimi-k3.1-pro (adv-4). Every finding below was rerun by the coordinator and reproduced.

| # | Finding | Found by | Coordinator rerun |
|---|---|---|---|
| A | Session writer thread exits on any SQL error incl. SQLITE_BUSY after 5 s (`crates/rustx-durable/src/sqlite/writer.rs:239`); dead writer stays cached, every later write in the process fails with `Session writer failed` | adv-1 | `writer_poison` test: `Storage("Session writer failed")` after contention cleared |
| B1 | /tree node: historical entry cut inside the inherited prefix rejected with `ObservationCutExpired` once the node advances; `conversation_entries` not fork-aware (`sqlite/reading.rs:128`, `sqlite/forks.rs`) | adv-3, adv-4 | `tree_fork_serves_a_client_head_cut_after_the_head_advances` and `adversary_tree_inherited_entry_cut_remains_readable` fail with `ObservationCutExpired` |
| B2 | /tree node transcript page reports `inherited_through = 0` while returning inherited entries (`sqlite/canonical/transcript.rs`) | adv-4 | `adversary_tree_transcript_reports_inherited_frontier`: left 0, right 2 |
| B3 | /tree inherited reads reopen a connection and re-read the whole parent cut per view (`sqlite/forks.rs:56`): turn page 565 ms / 828 ms / 3.12 s at 100/200/400 turns vs 5 / 2.4 / 2.3 ms on root | adv-1 | `fork_transcript_scaling` numbers reproduced |
| C1 | Duplicate `ToolExecutionStarted` to Runtime Client under load | adv-2 | stress 80 iterations, 28 burners: 6/80 |
| C2 | `checkpoint_get` returns `ContentSourceUnavailable` under load | adv-2 | same run: 5/80 |

Repros: adv-1 `f57b05096` (writer_poison.rs, fork_transcript_scaling.rs), adv-2 `8eb399b57` (adversary-repro/stress_runtime_client_conformance.sh, FINDINGS.md), adv-3 `2002fc099` (sqlite/tests.rs, tests/scripted/app_server/protocol/history.rs), adv-4 uncommitted patch in its worktree (src/local_runtime/session/tests/lineage_cuts.rs), saved at /tmp/adv4.patch.
Dropped: none (adv-2 also reported stale `/clone` mention in README.md:165 and "v85" in source-inventory.json as docs drift; folded into the fix round).
