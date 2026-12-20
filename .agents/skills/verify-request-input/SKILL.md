---
name: verify-request-input
description: Verify summary previews, fragment coverage, installation and frozen primary request input with Lean, TLC, captured requests and real clients.
---

# Verify frozen request input

A Trace entry belongs to the primary request that committed its start. Its complete logical input must reconstruct the visible header and every ordered occurrence in that request's frozen Snapshot. The contract ends at the local start boundary. Provider continuation, remote receipt and consumption have separate evidence.

## Passive Agent Status

[AgentStatus.tla](model/AgentStatus.tla) explores one natural admission at a time, cancellation and readmission, up to two compactions, one committed logical start, same-window retries and overflow recovery into a replacement window. Clearing Todo, changing the clock or replacing the window can invalidate a prepared snapshot. Only commit advances the logical step. Replacement refreshes the delivered sections without advancing the step. A pair of flags represents the sections in one group. The check covers first and recent time, elapsed time, date and zone changes, visible Todo suppression, restoration and both sides of the 8 and 16 message thresholds.

[AgentStatus.lean](model/AgentStatus.lean) counts arbitrary lists of committed events, including one credit per assistant tool-call message. Equal nonempty lists preserve history. Changes and clearing reset it. Same-window retries preserve both sections and replacement restores Time and any nonempty list. The proofs cover the first cleanup opportunity, subsequent cadence and the 30-minute boundary for arbitrary clock values. The checks assume accurate visibility, content equality and event classification. They do not verify rendering, clock conversion, storage atomicity or eventual admission.

## Passive work monitoring

[Monitoring.lean](model/Monitoring.lean) checks arbitrary timestamps in seconds. Ordinary jobs qualify after 600 seconds of runtime, 300 seconds of silence or 300 seconds without a measured progress change. Silence uses known output first and falls back to launch only under continuous observation. Output cannot substitute for a progress measurement. Expected waits and services suppress routine reminders. Repeat delays double from five minutes to a one-hour cap.

[Monitoring.tla](model/Monitoring.tla) checks two natural starts with one job and one child, including a child awaiting input. Observation cannot schedule a request. Cancellation leaves prior delivery intact. A terminal change invalidates the draft before commit. Compaction restores the live set, including any outstanding request for help. A second unchanged reminder must wait for expiry. A meaningful change or newly due reason can bypass that delay.

The model takes eligibility, expiry and change classification as inputs. It assumes a serialized comparison with owner facts at commit and enough room for both entries. It excludes observation accuracy, truncation, storage failures and eventual admission. ProducerPolicy covers terminal result ownership separately.

## Mailbox adoption

[Mailbox.tla](model/Mailbox.tla) checks admission in `src/runtime/conversation_runtime/admission.rs` and durable ownership in `crates/rustx-durable/src/sqlite/inbox.rs`. Two queued humans, one passive input, one direct input and one required result can race closing, promotion, Stop and resumption. Claim freezes a batch. Restart discards a claim and retains the durable lanes and committed request IDs. Commit transfers ownership atomically. Retry of a frozen request stutters here and is checked separately in RequestInput.

The runner disables wake conversion to reproduce `BeginClosing → Accept → Settle`. Wake requires an unconsumed result at idle to be queued even when Stop prevents admission. [Mailbox.lean](model/Mailbox.lean) proves the FIFO partition for arbitrary queue lengths and a single wake for a fresh result. These safety checks assume serialized transitions and omit storage failures, scheduling fairness, payload edits and tool pairing.

## Web mailbox projection

[WebProjection.tla](model/WebProjection.tla) starts with a scheduled Followup before a human Followup, one human Steer, three informational events and a status group. Acceptance order differs from native admission order. Adoption may precede pending removal. Reconnect rebuilds from the native snapshot. The checks compare order, bubble identity and source attribution across both paths and reject work sent on reconnect.

[WebProjection.lean](model/WebProjection.lean) proves filtering preserves order and removes exactly the ineligible entries for arbitrary lists. Removing adopted IDs before replay preserves the queue. Positioning a page after filtering preserves the full lane even with an arbitrary passive prefix. A Steer retains one bubble across adoption. These checks assume stable unique IDs, native order and correct classification. They cover the projection contract. Browser tests exercise rendering and actual client calls.

## Producer policy and wait ownership

[ProducerPolicy.tla](model/ProducerPolicy.tla) follows one stable result or occurrence ID. Notify produces one pending row except for successful failure-only Jobs, which retain a terminal receipt without model input. An owning wait and mailbox adoption then compete to consume it, as in `sqlite/inbox.rs` and `sqlite/jobs.rs` under `crates/rustx-durable/src`. Timeout ends the wait without consuming the row. Stop freezes the adoption count even if publication or recovery follows. The model checks the lane at notification and after settlement or recovery. Passive means no independent start. External means the dedicated Workflow executor retains ownership.

[ProducerPolicy.lean](model/ProducerPolicy.lean) proves that monitored success stays silent, settlement agrees with idle routing for each intent, collection requires publication, any finite sequence of callbacks and waits preserves the first terminal owner, and timeout leaves the row unchanged. These models assume atomic claims and an unchanged producer identity across retries. Mailbox checks FIFO admission and Stop separately. The checks do not establish that a callback eventually runs.

## Tool ownership at a primary start

Checked against `9b57644a5b95afc490bc08340e06c6135d41f37b`. The previous verification revision was `8e07ae251`. Under `crates/rustx-durable/src/sqlite/`, `request.rs::advance_logical_step_tx` points to the frozen request only at retry zero. A successful installation in `projection.rs` stores an inline replacement. `request/configuration.rs::presentation` resolves either representation.

`PresentationOwner` reconstructs the latest eligible start after installation from the committed history. With no such start the checkpoint owns the tools, or the initial state has no owner if nothing was installed. `PrepareRetry` preserves the entire frozen input. `PrepareOverflow` keeps the attempt and adopts the newly installed checkpoint. Both leave the tool owner unchanged. See `overflow_retry_preserves_checkpoint_tool_presentation` and `code_mode_tracks_committed_starts_and_replacements_in_one_conversation` in the durable test command below.

Lean proves that any finite sequence of positive retries preserves the preceding owner, including a replacement checkpoint, and that a fresh start supersedes arbitrary history. Owner IDs abstract catalog content. SQLite decoding, transaction rollback and fork isolation are covered by Rust tests.

## Reproduce the checks

Run from the repository root. Set `TLC_JAR` to the local `tla2tools.jar` and `LEAN_BIN` to the Lean 4.19.0 executable.

```sh
python3 .agents/skills/verify-request-input/verify.py
```

[verification.txt](artifacts/verification.txt) records the tool revisions, jar checksum, state counts, counterexample paths and theorem axiom audit.

To reproduce the lifecycle diagram, set `STATECHART` to pstack's `skills/pstack/statechart/scripts/statechart` executable. The recorded run used pstack `43009e013b84e2a40fab2841d293bec884afe943`. The smaller `Chart.cfg` selects one start so the chart can show the adoption boundary. Java TLC uses `RequestInput.cfg` for the larger safety and liveness check.

```sh
cd .agents/skills/verify-request-input
chart_dir=$(mktemp -d)
"$STATECHART" model/RequestInput.tla --config model/Chart.cfg \
  --view model/RequestInput.view.mjs --out "$chart_dir"
diff artifacts/chart.mmd "$chart_dir/chart.mmd"
diff artifacts/report.md "$chart_dir/report.md"
summary_dir=$(mktemp -d)
"$STATECHART" model/Summary.tla --config model/Summary.cfg \
  --view model/Summary.view.mjs --out "$summary_dir"
diff artifacts/summary.mmd "$summary_dir/chart.mmd"
diff artifacts/summary.md "$summary_dir/report.md"
```

Run the implementation regressions serially from the repository root. The `conformance` target also needs the repository's provider-emulator and native test prerequisites.

```sh
export CARGO_BUILD_JOBS=1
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

## Summary evidence

Run these tests from the repository root with the Cargo settings above.

```sh
cargo test -p rustx-types --lib --all-features --locked tools::types::
python3 .agents/skills/verify-request-input/fragments.py
cargo test -p rustx --lib --all-features --locked -- summary_capture_reprices \
  context:: conversation_runtime::asynchronous_compaction:: conversation_runtime::compaction:: \
  --test-threads=1 --nocapture
cargo test -p rustx-durable --all-features --locked projection::coverage::
```

| Claim | Code and witness |
| --- | --- |
| One scalar-safe preview for the LF-joined stream, with typed feedback and media order preserved | `ToolExecutionResult::text_projection` and `summarizer::render_tool`. Run `preview_charges_lf_once_and_keeps_structural_feedback` and `summary_preview_does_not_change_primary_or_canonical_output`. |
| Each source renders once. Pricing includes the wrapper, notice, schema and accepted carry. | `ChunkPlan::next` and `auxiliary::summary::prepared_request`. The capture compares each prepared fingerprint with the adapter request and reconstructs sources from accepted byte ranges in two windows and both formats. |
| Failed attempts leave coverage unchanged. Recovery consumes a shared allowance. | `ChunkPlan::accept`, `generate_compaction` and `CompactionBudget`. See `reduction_format_change_reprices_without_repeating_accepted_source`, `reasoning_output_growth_reprices_fragments_and_commits_once` and `simultaneous_reentries_admit_exactly_eight_starts_and_two_shrinks`. |
| Only a complete candidate with commit authority can replace a compatible prefix. | `commit_compaction` and SQLite projection coverage. See `competing_native_head_must_have_less_compatible_coverage`, `installation_retains_every_current_suffix_occurrence_once` and the asynchronous cancellation tests. |

[Summary.tla](model/Summary.tla) explores two fragments, two recoveries, one concurrent tail and one start. Grant assumes valid head, coverage, fit and owner checks. No cancellation can revoke a grant. The [chart](artifacts/summary.mmd) groups internal steps. [Summary.lean](model/Summary.lean) counts Unicode scalars by UTF-16 width and charges UTF-8 bytes. It takes typed feedback and a nonempty omission notice as inputs. Rust tests cover their construction and order. Provider tokenization, generated text quality and database atomicity lie outside these proofs.

### Compare the same history

Build the Linux library test harness twice with `cargo test -p rustx --lib --all-features --locked --no-run`. Use separate target directories. For the baseline, export `a04a55235` with `git archive` and copy only `src/runtime/auxiliary/executor_tests/{structured,summary_capture}.rs` into it from this branch. In that temporary copy replace the final call-count and preview-marker assertions with `assert_eq!((small.calls, large.calls), (17, 2));`. Pass the two executables printed by Cargo to the comparison.

```sh
python3 .agents/skills/verify-request-input/compare.py "$baseline_binary" "$preview_binary"
```

[Six alternating pairs](artifacts/comparison.txt) use the same scripted adapter and model settings. `estimated` sums final request estimates across calls. `schema` includes format instructions. Body, arguments, previous summaries and fixed replies use UTF-8 bytes. Each timing triple gives the minimum, median and maximum in microseconds. `sum_us` includes planning and local dispatch. It excludes installation and model generation. A head preview can lose late diagnostics. The fixed reply tests carryover, so it cannot tell us whether a model would retain the right facts.

### Inspect adoption in the clients

Build and launch an isolated stack with [verify-rustx](../verify-rustx/SKILL.md). Use a fresh run for each scenario below. After the doctor passes, run `node test-support/verify-trajectory-input-tui.mjs "$state"` with the launch state file and tmux installed. Open the same session in Web Trajectory through the remote connection. Compare the frozen role, text and tool definitions with the provider's captured primary request, then reload at narrow width. Run the stack cleanup even if a check fails.

| Scenario | Expected adoption and evidence |
| --- | --- |
| `web_compaction` | Request 2 uses the manual summary. The earlier system prompt stays open while a question arrives. The terminal saves a 48-column view. |
| `blocking_compaction` | Request 2 follows a blocking summary. No earlier start uses it. |
| `proactive_compaction` | Request 2 continues while the summary is gated. Request 3 adopts it in the next turn. |

The terminal saves screens, request reads and before/after counts under `artifacts/verify-rustx/<run-id>/tui/`.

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
