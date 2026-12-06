# Review of L4-16..L4-20 (97fbe2d3e~1..64ff58cd2)

Reviewer: store-review4, magpie/auto/gpt-6.2-sol, fresh session (same family as the author; Claude excluded by operator rule).

| # | Finding | Status | Decision |
|---|---|---|---|
| 1 | Context row hidden when its emission entry is in an unloaded trajectory gap (`web-console/src/app/trajectory/layout.ts:153`) | proven | fix, regression test |
| 2 | Prompt-only change moves Diff/Tools from System row to Request dot; search for `System Prompt Updated` and prompt text returns 0 hits (`layout.ts:146`, `TrajectoryInspector.tsx:72`, `search.ts:18`) | proven | fix to deepseek parity, regression test |
| 3 | Every header/page/byte-range read rebuilds the whole inspection document (`observation_request/frozen_read.rs:34`) | proven by trace | fix with a small per-request in-memory cache of the built layout |
| 4 | Context pagination walks `json_each` arrays of one request (`observation_trace/request.rs:119`) | proven | accept: bounded by one request's contexts, matches pi whole-entry reads (accepted guarantee 7) |
| 5 | Out-of-range offset reported as `ContentSourceUnavailable` instead of `InvalidContentRange` (`read_layout.rs:916,1046`) | proven | fix, regression test |

No crash window between request document and its journal entry (single `BEGIN IMMEDIATE`, probed).
Uncovered deleted assertions worth restoring only where user-visible: Assistant/Tool rows and argument bytes stay visible when request inspection is damaged.
