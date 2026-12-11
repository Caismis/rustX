---
name: verify-request-input
description: Verify the frozen input of started primary requests, compaction adoption, prefix relations and historical inspection with TLC, Lean and the runtime regression suites.
---

# Verify frozen request input

A Trace entry belongs to the primary request that committed its start. Its complete logical input must reconstruct the visible header and every ordered occurrence in that request's frozen Snapshot. The contract ends at the local start boundary. Provider continuation, remote receipt and consumption have separate evidence.

## Reproduce the checks

Run from the repository root. Set `TLC_JAR` to the local `tla2tools.jar` and `LEAN_BIN` to the Lean 4.19.0 executable. `verify.py` uses a temporary directory for both tools and the mutations.

```sh
python3 .agents/skills/verify-request-input/verify.py
```

[verification.txt](artifacts/verification.txt) records the tool revisions, jar checksum, state counts, counterexample paths and theorem axiom audit. This package was checked against the product at `693a429bb`. It is independent of the external reference evidence and the FinalSettlement model.

To reproduce the lifecycle diagram, set `STATECHART` to pstack's `skills/pstack/statechart/scripts/statechart` executable. The recorded run used pstack `43009e013b84e2a40fab2841d293bec884afe943`. The smaller `Chart.cfg` selects one start so the chart can show the adoption boundary. Java TLC uses `RequestInput.cfg` for the larger safety and liveness check.

```sh
cd .agents/skills/verify-request-input
chart_dir=$(mktemp -d)
"$STATECHART" model/RequestInput.tla --config model/Chart.cfg \
  --view model/RequestInput.view.mjs --out "$chart_dir"
diff artifacts/chart.mmd "$chart_dir/chart.mmd"
diff artifacts/report.md "$chart_dir/report.md"
```

Run the implementation regressions serially from the repository root. The `conformance` target also needs the repository's provider-emulator and native test prerequisites. The cost assertions use test-only counters. `--nocapture` prints the measured relation visits.

```sh
export CARGO_TARGET_DIR=/tmp/rustx-trajectory-target CARGO_BUILD_JOBS=2
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0
cargo test -p rustx-durable --lib --all-features --locked -- \
  request::document::tests:: observation_request::input_tests:: --test-threads=1 --nocapture
cargo test -p rustx --lib --all-features --locked -- \
  automatic_compaction_reminder_survives_cancellation_before_start \
  automatic_compaction_refreshes_only_the_native_reminder_once \
  automatic_compaction_reuses_already_staged_native_reminder \
  asynchronous_compaction::tests:: \
  manual_compaction_commits_and_restores_the_idle_conversation \
  repeated_proactive_compaction_preserves_canonical_evidence_through_the_runtime \
  repeated_overflow_compaction_invalidates_continuation_once_and_retires_complete_tool_units \
  transient_retry_uses_shared_identity_and_frozen_request \
  deferred_trace_headers_are_readable_by_exact_journal_sequence \
  request_owner_missing_conflicting_or_mismatched_facts_fail_closed \
  full_agent_plain_text_append_reuses_native_input_at_100_300_1000 --test-threads=1
python3 test-support/prepare_native_tests.py -- cargo test -p rustx --test conformance --all-features --locked --no-run
RUSTX_REQUIRE_PROVIDER_EMULATOR=1 cargo test -p rustx --test conformance --all-features --locked \
  detached_summary_outlives_two_attempts_and_installs_only_after_idle -- --nocapture
```

## Model to code

| Property | Implementation | Implementation witness |
| --- | --- | --- |
| Preparation and cancellation before start create no adoption entry. Only the first committed primary using the installed checkpoint has one. | `src/agent/execution/start.rs` start arbitration, `crates/rustx-durable/src/sqlite/request.rs` start commit, `request/document.rs` `compaction_adoption` | `automatic_compaction_reminder_survives_cancellation_before_start` covers cancellation. `compaction_adoption_survives_a_cold_open_and_requires_a_committed_request` covers a rejected start missing the installed summary, a rolled-back start and adoption after reopen. |
| A ready result can wait across a step or attempt. Its adopter owns the input entry. | `ConversationRuntime` background coordination, `request/document.rs` primary predecessor lookup, `src/runtime_client/trace/record.rs` request summary | `tests/support/audit.rs` compares every Trace request against the persisted request key, Attempt, Step, retry and immediately preceding primary. See the scenarios below. |
| Reuse and Append imply exact header equality and ordered prefix equality, including prior media bindings. Missing predecessor evidence gives an independent view. | `request/document.rs` `input_relation` and `CommittedInput::publish`, `rustx-types` `shares_frozen_prefix` and `preserves_frozen_bindings` | `sqlite/request/input_relation_tests.rs` covers cold open, rollback, idempotence, JSON signed zero, media replacement, repeated occurrences and header identities. The full-agent append and transient retry tests exercise the real start path. |
| Complete replay preserves each occurrence. Partial access retains the current request's readable scope. | `sqlite/observation_request/frozen_read.rs` `RequestRead::build` reconstructs the bound request. `observation/trace/content.rs` shapes model-visible tool output. Each client reads missing ranges from that request. | `sqlite/observation_request/input_tests.rs` checks original, derived and request-only content, frozen media and ordered descriptors. `web-console/test/request-input.test.tsx` reads a deferred occurrence beside valid and corrupt rows. `tui/test/request-input.test.ts` covers partial reads and fixed request selection. |
| Reading old input cannot replace the start cache or make a stale layout authoritative. | One committed predecessor in the store connection slot, released at the statement-cache idle threshold. One reader layout keyed by start sequence, SQLite `data_version` and `total_changes`. | `long_idle_releases_predecessor_evidence_until_the_next_start`, `relation_work_does_not_read_old_bodies_or_rehash_them`, `frozen_occurrences_read_the_model_projection_across_pages_and_ranges`, `cached_input_expires_when_an_external_connection_removes_its_frozen_catalog` |
| History reads remain bound to their conversation, journal cut and request owner. | `runtime_client/trace/mod.rs` `TraceProjection::at_cut`, `sqlite/observation_request.rs` `validate_start` and the native request owner reader | `trace_reads_requests_with_and_without_frozen_relation_evidence_in_one_page` reads both frozen sources when one summary lacks comparison evidence. `deferred_trace_headers_are_readable_by_exact_journal_sequence` rejects a foreign conversation and an early cut. `request_owner_missing_conflicting_or_mismatched_facts_fail_closed` corrupts the owner facts and asserts rejection. |

The 1,024-occurrence fixture measured one immutable node for Reuse, two for Append and zero for cold comparison. Each visited zero value leaves and hashed zero bytes. The full-agent small-append tests at 100, 300 and 1,000 historical items require zero flattened items and zero request-input reconstructions before their reference check.

The reader fixture has seven occurrences and a tool result over 60,000 bytes. It requires zero layout builds at start and on summary lookup, one across four message pages and their range reads, and a second build after a canonical write invalidates the cache. The range read still returns the original bytes after that write. These counts cover layout builds and immutable-prefix operations. They exclude the cost of the existing snapshot commit and the contents of a reader cache miss.

## Runtime scenarios

Request numbers below count committed primary starts from one. The scripted cases compare Trace entries with frozen Snapshots. The HTTP case compares native start facts and their stored summaries with the provider's captured requests.

| Scenario | Primary starts | First use of the compacted input |
| --- | ---: | --- |
| Idle manual compaction | 2 | Request 2 in the next Attempt. Before submission only request 1 exists. |
| Blocking pressure before first start | 2 | Request 1, once. Request 2 in the next Attempt keeps the checkpoint. |
| Cancel after installation and before start | 0 at cancellation, 1 after a later submission | The cancelled Attempt has no row. Request 1 belongs to the next Attempt. |
| Ready background result wins a competing blocking operation | 1 | The recovered foreground Attempt's first request. Both physical summary scopes settle. |
| Background result becomes ready during foreground tool execution | 2 | Request 2 in the triggering Attempt's next Step, after the tool result. While Ready, only request 1 exists. |
| Background result waits through an already running primary | 3 | Request 2 in the following Attempt. Request 3 has no repeated adoption. |
| Detached HTTP summary outlives two Attempts | 51 in the recorded run | Attempt 0 made 49 primary requests. Attempt 1 made one and was cancelled. Only Attempt 2's first request recorded adoption. The provider recorded 22 physical summary calls separately. |
| Joined Ready worker cancelled during shutdown | 0 | No adoption. The operation retains its own cancelled terminal. |
| Two successive pressure-triggered compactions | 3 | Requests 2 and 3 own distinct checkpoints in native Attempts 1 and 2. |
| Two overflow recoveries | 6 | Requests 4 and 6. Each keeps the rejected request's Attempt and Step and starts with retry 1. |
| Transient retry of a frozen input | 2 | No adoption. Retry 1 uses Reuse under the same Attempt and Step. |

The same-Attempt fixture holds the foreground tool and admits a background summary through the runtime coordinator. This fixes the order of Ready and tool completion. The HTTP case exercises the automatic pressure trigger.

## Proof boundaries

`RequestInput.cfg` explores two owners, up to three starts, one installable checkpoint and one appendable tail. Preparation can be cancelled. Reopening drops cached evidence. The `PreparedResolves` property assumes weak fairness of commit-or-cancel while a preparation stays pending. Removing this assumption admits a run that stutters with a pending request. Discarded or merely ready work need never be used. The model assumes the Context Engine has accepted any checkpoint that reaches `Install`. Coverage validation, storage-engine transaction internals and provider scheduling are outside the model.

`RequestInput.lean` proves soundness for arbitrary finite occurrence lists. A header identity denotes its exact visible value. An immutable item key with its frozen media binding determines its normalized content. These are obligations of the freeze and reader implementations. Lack of a reusable prefix can yield `unconfirmed` even if the values happen to be equal. The replay theorem takes complete, correctly sourced material as a premise. Separate lemmas cover missing prior content and incomplete current reads. Pixel layout, transport encoding and hash collision resistance are outside the proof.

For a changed contract, update the matching property and its negative witness. For a changed implementation, run the paired Rust regression and inspect the counterexample before refreshing the recorded evidence.
