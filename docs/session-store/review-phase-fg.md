# Cross-family review of Phase E fixes + F + G (0d70bced9..701e5ab8e)

Reviewer: store-review7, magpie/auto/deepseek-v4.1-flash (cross-family vs the GPT author), detached worktree.

| # | Finding | Status | Decision |
|---|---|---|---|
| 1 | Product root whose catalog holds an old `clone` node fails to decode (`src/local_runtime/session.rs:96`, `catalog_file.rs:13`), so no Session opens | proven | accept: AGENTS.md forbids compatibility; the whole on-disk layout changed in Phase F, so data from main is not readable by this branch anyway. Operator informed |
| 2 | `retire_unowned_conversation` (`crates/rustx-durable/src/sqlite/schema.rs:679`) never matches owned child rows, returns Ok silently; `remove_durable_store` (`src/runtime/subagent/process.rs:434`) erases nothing; also bypasses the writer queue | proven no-op, impact masked by ordering | fix: retire/delete the child conversation through the writer queue, check affected rows, regression test for rollback after ownership commit |

No findings: concurrent writers from two processes (200+200 appends, no duplicates), batch rejection isolated inside group commit, 3x SIGKILL recovery (prefix, integrity ok), flock leases released on death, 3-level pointer forks and cuts, session-owned artifacts, /fork independence, no stale /clone callers (stale comment `tui/src/app-server/host.ts:745`).
