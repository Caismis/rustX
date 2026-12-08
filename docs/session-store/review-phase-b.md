# Review of review fixes + L4-10..L4-13 (86cbfc24a..00bff6e47)

Reviewer: store-review5, magpie/auto/gpt-6.2-sol, fresh session (same family as the author; Claude excluded by operator rule).

| # | Finding | Status | Decision |
|---|---|---|---|
| 1 | Stop (cancel) bypasses the held-frame flush: no aborted entry if no checkpoint yet, or held suffix dropped (`crates/rustx-durable/src/sqlite/publication.rs:264`). pi converts the in-memory live partial in the abort transaction (`pi generation.ts:464`, `session.ts:1555`). The accepted 1 s loss covers crash only | proven | fix: abort transaction converts held in-memory text, regression test |
| 2 | Provider error while text is still in the coalescer leaves no assistant entry (`src/agent/execution/stream.rs:311`); pi appends the error message with retained partial (`generation.ts:902`) | proven | fix to pi behavior; update `tests/scripted/agent/retry.rs:1009` expectation |
| 3 | Aborted entry with a tool proposal renders a broken Tool card with a useless Retry (`ledger.rs:670`, `Message.tsx:30`, `CanonicalTool.tsx:21`) | proven | fix: render as non-executed proposal, regression test |
| 4 | Stopped response lost Copy button and timestamp (`AgentTranscript.tsx:688`) | proven | fix, regression test |

Durability: revision retirement, aborted append and journal event share one transaction; recovery idempotent (probed). Long reply: 1 base + 1 append revision per second, removed at settlement.
Flakes: 4 Rust suites 20/20 on 00bff6e47; ContentSourceUnavailable failures not reproduced.
