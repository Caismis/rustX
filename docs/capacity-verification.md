# Capacity contract verification record

## Summary quality samples

Using the same GPT-6.3 Astra route, Pi ran with tools and sessions disabled and loaded the summary prompt, field descriptions, and shortening instructions separately from `b0ede1f45` and the candidate branch. Each version used four independent calls per sample. After each of the first three rounds, the accepted structured result was rendered as Markdown and passed to the next round. The fourth round only shortened the summary. Each call validated the sets of top-level JSON fields and `progress` fields. Input token counts include Pi's invocation wrapper. Elapsed time is the sum of wall-clock times for all four calls. There were no retries or format fallbacks. Pi reported zero reasoning tokens, which tells us nothing about the model's internal cost.

| Sample | Strategy | Input tokens | Output tokens | JSON bytes by round | Total call time (s) |
|---|---|---:|---:|---|---:|
| Post-fix handoff | Baseline | 32114 | 1571 | 1359, 2458, 2719, 1529 | 75.79 |
| Post-fix handoff | Initial head and tail preview | 31418 | 1021 | 1016, 1057, 1414, 1143 | 65.07 |
| Multi-tool handoff | Baseline | 33874 | 2210 | 1906, 3046, 4625, 1685 | 94.51 |
| Multi-tool handoff | Revised head and tail preview | 33158 | 1578 | 1507, 1954, 2288, 1463 | 77.22 |

The first sample placed 400 repetitions of `test pending; ` before `ZETA-79`. The baseline lost the error in the first round. The initial head and tail preview also lost it after approval in the third round. The candidate prompt was then revised to require retention of diagnostic IDs and test names needed for handoff, along with their resolution status.

In the second sample, each tool report began with 300 repetitions of `pending report item; `. Round one reported compilation error `ZETA-79`. Round two reported that compilation was fixed, the `parser::escaped_pipe` test failed, and web audit finding `LIME-35` depended on the old delimiter. Round three corrected the recipient from Mei to Li, added MCP recommendation `R-382` to keep the old parser switch, and reported 37 passing tests with handoff still pending. In round four, the candidate retained all four pieces of evidence from the ends of the reports, distinguished recommendations from actual changes, and preserved the deployment prohibition and incomplete handoff status. The baseline retained the recipient correction and deployment prohibition but missed the four pieces of evidence. The two samples had different task requirements, so the results cannot be attributed solely to changes in the prompt text.

A separate run repeated the multi-tool fixture with three successive shortening calls after round three. With no new reports, JSON sizes fell from 2,550 to 1,683, 1,501 and 1,457 bytes. The final handoff still identified `ZETA-79`, `QX-42` and `parser::escaped_pipe` as resolved, preserved `LIME-35` and `R-382`, and distinguished the 37 passing tests from the unsent handoff to Li. It retained the deployment prohibition.

This sampling covered only the model and preview strategy. It did not measure preprocessing in the full rustX execution path, token counts by component of the actual request, the final primary request token count, or installation latency. A single sample cannot establish consistent gains in speed or quality.

## Durable fragment progress

`client_replays_257_durable_fragments_and_continues_to_complete_coverage` splits 260 ASCII payload bytes and the eight-byte `[User]: ` prefix into 268 one-byte fragments. Each fragment has a settled fixture Summary call. SQLite rejects a repeated 256 and a skipped 258 before accepting 257. After fragments 257 and 268, the test reopens the database and reads 64 events per page. It checks every projected ordinal and rebuilds a fresh cursor against the frozen input. The final checkpoint commits with complete coverage and restart evidence reports 268 accepted fragments. The test reconstructs the cursor in the fixture. Production restart reconciles interrupted work and does not automatically resume model calls.

## Recovery budget for exceptional conditions

Each compaction operation shares a budget of 7 recovery attempts, of which at most 2 may shrink the input. Normal chunking advances as coverage increases. On input overflow, the next budget uses the smaller of the rejected estimate and half the remaining input. Two halvings leave at most a quarter of the original input, subject to the minimum usable input size. When output is exhausted, a retry is allowed only if the output reservation can still grow. If progress stalls or the result cannot fit the primary request, rolling and final shortening share a limit of 3 attempts. Format fallback, transport retries, and reductions in handoff content also consume the shared budget. Cancellation, persistence failure, and expiration terminate the operation immediately.

The initial cost policy allows 7 attempts so that one operation can accommodate two input corrections, three shortening attempts, one output expansion, and one format fallback. No category has reserved slots. Compared with the previous limit of 12, this authorizes 5 fewer additional starts in the worst case. The 4 calls for the multi-tool candidate in the table took 77.22 seconds in total. At roughly 19.3 seconds per call, 5 calls would take about 97 seconds. This estimate illustrates only how serial calls can compound delays. It cannot predict response times during failures or establish an optimal limit. `compaction_budget` covers concurrent contention, reentry, lost acknowledgments, and confirmed rollback. `output_recovery` covers recalculating costs after output exhaustion and maintaining source continuity.

## Integration verification scope

- The final local run passed 596 Durable tests with one ignored, 391 Types tests and nine focused checkpoint, manifest and Workflow tests. Both default and all-feature workspace Clippy checks passed with `-D warnings`. The vendored `rmcp` dependency emitted dead-code warnings in the default build.
- With mock services enabled, 1,421 TUI tests passed and 1 was skipped. Web unit tests recorded 5,614 passes and 6 skips.
- All 20 Chromium tests across `trace-parity`, `workflow-list-aggregate`, and `workspace-changes` passed. Coverage included viewport widths of 390 and 1440 pixels.
- A total of 34 tests passed across `local_runtime::mcp_probe::tests` and `tools::shared_workspace`, covering catalog invalidation, complete input, dual interpreters, standard output references, and promotion failures.
- `subagent_terminal_pair_retry_must_be_unambiguous` passed. Altering only the body so it no longer matched the source digest returned `InvalidReference`. Replacing both body and source with another valid report returned `CorrelationConflict` for the same terminal state key.
- All 3 immutable stdin tests passed on rerun in an isolated directory with the matching `bash-supervisor` and `interactive-supervisor`. They covered replay, missing pages, corruption, partial write failures, and cancellation.
- The request input verification script ran the Lean 4.19.0 proofs and rejected 6 mutations. TLC rejected 4 mutations. The proofs cover only the selection, budget, coverage, and installation properties defined in the model.

## Images and STEP

A Linux debug test process ran `twelve_megapixel_jpeg_preserves_source_and_freezes_only_the_model_view` in isolation. GNU time recorded 3.51 seconds of wall-clock time and a maximum RSS of 174908 KiB. These measurements include the test fixture, generation of a synthetic 4000 × 3000 JPEG, a storage round trip, and derivative image processing. The original bytes were unchanged, and the model view was a separate PNG. `image_cancellation_on_each_side_of_artifact_commit_is_deterministic` passed in 0.21 seconds. These results do not establish readability across real photo collections, peak memory use during decoding alone, or a production concurrency budget.

The benchmark ran in `web-console` with the command `node scripts/benchmark-cad-native.mjs --runtime vendor/occt-import-js/dist --fixture test/fixtures/geometry/lod-assembly.step --runs 1 --output /tmp/step-baseline.json`. All three settings returned 3 meshes and 6,136 triangles for the 9,206-byte assembly sample and released the source buffer. Each setting ran once in a separate process. Measurements include Node and WASM overhead.

| LOD levels | Cold start to final result (ms) | First coarse preview (ms) | Peak process RSS (bytes) |
|---|---:|---:|---:|
| 0 | 201.90 | No coarse preview | 321081344 |
| 1 | 165.33 | 100.54 | 321134592 |
| 2 | 175.33 | 101.64 | 346341376 |

The largest STEP sample in the repository is about 200 KiB. No local STEP sample larger than 190 MiB was found. The existing source file admission policy remains in place. Measurements are still pending for assemblies around 300 MB, the proposed 512 MiB boundary, the native converter, and peak browser GPU usage.
