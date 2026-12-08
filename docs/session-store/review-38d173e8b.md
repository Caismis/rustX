# Review of 38d173e8b (fused commits, held partials)

Reviewer: magpie/group/pro, read-only. Verdict: durability parity with pi durable holds; no blocking finding.

Follow-ups, queued after the current L2b unit:

1. should-fix: `inbox.rs:255` `accept_and_start_attempt` fails a correlated retry (`retried: true`). Return the existing acceptance.
2. accepted tradeoff: auto-approved `ToolExecutionStarted` is durable at settlement, so a crash before dispatch recovers as
   `OutcomeUnknown` instead of not-started. Safe (no rerun); kept to save one commit per tool.
3. should-fix: `publication.rs:106`, `held.rs:67,128` a held generation for an abandoned stream blocks the next stream's
   first hold, and `retire_committed_prefix` ignores query errors. Replace an abandoned generation; surface errors.
4. should-fix: `held.rs:133` live partial reads take the writer lease. Check the held index first.
5. nit: `admission.rs:1275` run `allow_inbound` before `ready_for_attempt`.
6. nit: `stage_publication_frames` test helper can stage held frames twice.
7. nit: 100 ms flush validation runs under the writer lease.
