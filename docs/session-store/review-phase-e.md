# Review of Phase E (2cca54d86..705efbe0f)

Reviewer: store-review6, magpie/auto/gpt-6.2-sol, fresh session in a detached worktree (same family as the author; Claude excluded by operator rule).

| # | Finding | Status | Decision |
|---|---|---|---|
| 1 | Preparation failure after a queue edit/remove returns before the request-start revision check (`src/agent/execution/step.rs:385`); terminal settlement then adopts current rows by watermark (`terminal.rs:262`, `crates/rustx-durable/src/sqlite/request.rs:230`). Edited or remaining queued input disappears without a provider request | proven | fix: a failed preparation leaves the queue untouched (pi: input stays queued until a request actually starts); regression test for edit and remove-one-of-several |
| 2 | Queued follow-up that triggers blocking compaction: planner gets draft IDs as fresh inbound but reads committed history, returns `MalformedHistory` (`request.rs:404,816`, `src/context/compaction.rs:553`, `src/context/planning.rs:72`) | likely (trace) | reproduce with a test first; fix so the planner sees the same private view as preparation |
| 3 | Session statistics re-read all qualifying journal events per call (`observation_statistics.rs:36`, `src/local_runtime/session_controller/reads.rs:119`): 1.9 M VM instructions at 100k events | proven | fix: carry totals forward on the anchor like the trace count (E3), O(1) read |
| 4 | Historical cut inside a fork seed walks back through seed rows to find a wire sequence (`reading.rs:129`, `src/app_server/connection/history.rs:471`): 300k VM instructions at 100k seed rows | proven | fix: seed boundary wire value kept on the conversation record; O(1) lookup |

Crash safety, wire contiguity, reactivation, paging and lineage: no findings (571 durable + 18 focused tests).
