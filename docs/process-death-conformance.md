# Process-death conformance (FND-06 / Issue #111)

The App Server product-shell evidence is
`app_server_reference_host_two_users_and_external_crash_recovery` in
`tests/process/app_server.rs`: SIGKILL after a committed tool result reaches the
next gated provider request, restart with no auto-loaded Sessions, explicit cold
resume, and exactly one filesystem side effect. The other user's running process
is unaffected. This composes the recovery owners below; it does not duplicate
their full before/after commit matrix. Local TUI child death is exercised in
`tui/test/integration.test.ts` and remains a process failure/uncertain response,
never a fabricated runtime outcome.

### Code Mode and direct native waits

The installed test `parked_jobs_recover_twice_without_repeating_a_write`
moves the first write's file away before killing the server. It reconnects
twice to the original conversation and checks the same questionnaire, one
provider request before the answer, one output prefix, the original time and
random value, and absence of a second write. On Linux it also waits for the
worker process to disappear at each park. This cut exercises a pending
questionnaire after the park commit. It does not cover death during dispatch
or final handover.

The direct-call test `direct_question_rejoins_a_completed_write_sibling`
waits for Write and Todo completion in the Journal before moving the file and
killing the server. It checks the original interaction identity, the Write
and question results in the next model request, the committed Todo list and
an empty pending head after settlement.

The installed test `parked_job_recovers_without_starting_another_process`
counts starts with an append-only file. It kills the server after parking,
then requires one start and an unknown outcome for the same Job.
`parked_agent_wait_recovers_the_captured_activation` gates the child
provider and repeats the kill for targeted and untargeted waits. Each
recovered observation must identify the interrupted child. These tests use
the same Linux worker-exit check as the questionnaire test.

A script child can wait for approval with its VM released. The park transaction
checks the existing pending approval. Its audit record cannot restart the child.
`restart_during_a_child_approval_does_not_repeat_a_completed_write` moves the
earlier file aside, kills the server and checks for zero new writes and zero
executions of the child that was waiting.

### Script execution and commit boundaries

The Linux boundary suite `script_receipts_survive_process_death` uses the
external HTTP provider emulator and the real QuickJS worker. The child stops
at an instrumented commit and the parent kills its process group. Every
successful row requires a single Attempt, one outer start and completion,
one canonical tool result, Store value `receipt = 1` and exactly two provider
requests including continuation.

| Kill after | Before death | Recovery check |
| --- | --- | --- |
| Admission or first logical issuance | No file | The original invocation writes once |
| Ready receipt | File moved aside | Kill again after delivery commit, then verify the file stays absent |
| Delivery commit before IPC | File moved aside | Consume the recorded result without another Write |
| Provisional outcome | File moved aside | Commit the staged Store change without a new VM |
| Canonical batch commit before acknowledgement | File moved aside | Use the committed next turn without another result or Store change |

The last two rows install a real command gate and an observer. The marker
file must contain exactly one pre-tool entry followed by exactly one
post-tool entry. The candidate path reuses the recorded gate decision
and commits the frozen observer with the tool batch. The canonical path
reads the reserved observer from the committed batch.

`script_dispatch_requires_admission_and_a_known_outcome` brackets native
admission and child dispatch intent. No admission permits no resumption.
A committed dispatch intent without a receipt cannot prove whether the
effect occurred. Recovery leaves the file absent and Store unchanged.

### Cross-user recovery

Both process roots, Sessions and cross-user catalog checks are prepared before
either turn starts. The other user's provider gate is held through the killed
process's observed disconnect and the unchanged live attempt check, then
released before process restart and cold Session reconstruction. The test
requires a completed outcome and the exact answer, and verifies that subsequent
recovery leaves that settled attempt unchanged. Holding a provider response
across unrelated recovery work would instead spend its normal finite
response-start deadline on test
orchestration; neither model deadlines nor the outer test deadline are extended.

The WebSocket process-drain fixture releases its held SQLite writer lock after
observing `Draining` for graceful settlement and exit zero; the forced case
retains that lock until the exact exit code 3. Admission refusal while settlement
is pending belongs to
`a_draining_host_refuses_attach_before_waiting_for_the_session_catalog` in
`tests/scripted/app_server/protocol/admission.rs`: a held catalog and the
`before_shutdown` barrier establish the ordering without a network round trip
racing SQLite's five-second busy budget or the two-second forced-shutdown
deadline. Those production budgets and the process test's outer deadline remain
unchanged.

## Session ownership and local lifecycle exclusion (Issue #254)

Session deletion cascades along durable ownership, never provenance. `/tree`
nodes belong to the same Session. `/fork` creates an independent Session. Catalog membership and native typed child ownership commits establish
the finite target. Agents and Workflows share the Session workspace and own no
workspace resource, so deletion never removes project files. Shared
environments, capability resources, caches, config, credentials and project
files remain outside it.

Canonical `ProductRoot` identity, `ProductController` admission and target
Conversation lifecycle access are separate. Preflight freezes ownership
transitions, derives native ownership, then locks only target Conversation
allocations exclusively in sorted identity order. A live unrelated Session and
its Runtime Client remain usable; actual target runtime/child/inspection/private
writer access blocks exclusivity. Ordinary activity does not hold the ownership
freeze. Guards release through drop or OS process death; aliases share identity.
The semantic revision hashes only target membership, owned allocations and
final workspace-blocker state, never raw catalog bytes or execution history.
Management reads never create missing stores or directories. See
[the ownership and storage contract](session-deletion-ownership.md) for the exact
lock order, acquisition/release points, participant lifetimes and regression map.


FND-01 … FND-05 established the durable runtime contracts. This document is
their proof against **real process death**: a real child process running the
real runtime stack over a real durable file, frozen at a named durable
boundary, ended with an uncatchable `SIGKILL`, then reopened and recovered.

The suite is `tests/boundary/durable/process_death/` (65 conformance tests
plus the child entry point): in-crate **boundary conformance**, selected in CI
by its `boundary_suites::durable::process_death` prefix. Every row of the
tables below names the test that proves it.

## Why the child is the crate's own test binary

A conformance child must run the real `ConversationRuntime`, the real durable
`SQLite` authority, the real Tool Plane, the real publication plane, and the
real filesystem resource loader, while also using two seams that must never
exist in the published API:

- the scripted provider adapter (`ScriptedProviderAdapterFactory`), so a model
  turn is a fixed sequence of canonical events rather than a network call;
- the process-death boundaries in `crate::runtime::process_death`;
- `SubagentRegistry::push_staged_override`, for the subagent rows only (see
  §8), which replaces the spawn and startup handshake and nothing else.

`tests/boundary/mod.rs` explains why such boundary suites compile into the
crate's own test build. FND-06 follows the same rule and the same
re-execute-the-test-binary pattern the M7 MCP stdio fixture uses: the parent
spawns `current_exe()` selecting one child entry point. Everything below the
seam — composition, admission, the Agent Loop, durability, recovery — is the
code the `rustx` binary runs.

## What a boundary is

`process_death::reach` is compiled only under `cfg(test)`; in every other build
its two entry points are empty `const fn`s. A child parks at exactly one
boundary, announces it over its control socket, and blocks forever:

```text
before:<transition>   the durable transaction is open and committed nothing
after:<transition>    the durable transaction committed
```

Both variants park while the store's connection mutex is held, so a parked
child cannot commit anything durable from any other thread. "Killed before P"
therefore means the durable authority provably contains no P.

The Session catalog uses `before/after:publish_session` and
`before/after:publish_node` to bracket its visibility rename under its publication
mutex. The parked thread owns the path that can advance this durable plane.
Configuration application is process-local; its publication and adoption races
are covered by the deterministic configuration test matrix.

The second rendezvous kind is a **control rendezvous**: the child announces a
fact and blocks reading its next command, so it is executing nothing at all.
That is how the parent edits resources underneath a live runtime, and how it
kills a process while a compaction summary side request is in flight.

### Determinism

No conformance assertion depends on a sleep, a poll, or a log ordering.
Ordering claims are read from the durable Event Journal by sequence. The only
wall-clock values in the suite are outer liveness guards whose expiry is a
harness failure, never a verdict. The harness runs each child in its own
process group and ends it with `killpg`, so no OS child and no runtime-private
state survives a test — including the real detached `sleep 300` the background
cases start.

## 1. Canonical history atomicity

| Boundary | Durable before kill | Allowed after reopen | Forbidden | Recovery action | Test |
| --- | --- | --- | --- | --- | --- |
| `before:accept_inbound` | nothing | empty conversation | any pending or canonical trace of the message | none; Class A | `inbound_acceptance_is_atomic` |
| `after:accept_inbound` | pending inbound ×1 | pending ×1, canonical ∅ | canonical adoption | none; Class A, `PendingInboundOnly` | `accepted_inbound_survives_as_pending_only` |
| composed but never activated | pending inbound ×1 | pending ×1 | adoption by a process that never activated | none | `accepted_inbound_is_never_adopted_by_a_dead_process` |
| `before:adopt_pending_batch` | pending ×1 | pending ×1, canonical ∅ | half-adopted Surface | none | `pending_adoption_is_atomic` |
| `after:adopt_pending_batch` | canonical User + its answer obligation | canonical User, pending ∅ | both pending and canonical; an adopted turn without its obligation | `ContinueAdoptedTurn` (see “Defect found”) | `adopted_inbound_is_canonical_and_no_longer_pending` |
| the same, one turn later in a multi-turn conversation | a settled attempt, then canonical User + obligation | the second turn is answerable | the second turn being read as already answered | `ContinueAdoptedTurn` under Class D | `a_turn_adopted_after_a_settled_attempt_continues` |
| the same, drained into a **live** attempt at its safe boundary | a known request outcome, then canonical User + obligation | the drained turn is answerable | the drained turn being stranded by the previous request's outcome | `ContinueAdoptedTurn` under Class E | `a_turn_drained_into_a_live_attempt_continues` |
| a fully answered conversation | request start consumed every obligation | nothing outstanding | re-answering an answered turn | `PendingInboundOnly` | `an_answered_turn_is_not_continued_after_reopen` |
| `before/after:commit_canonical_publication` | ∅ / canonical Assistant ×1 | exactly zero or exactly one Assistant | a partial Assistant | none | `assistant_canonical_commit_is_atomic` |
| `before/after:append_canonical_batch` | ∅ / `ToolResult` batch | whole batch or none | a partial sibling batch | repair only when absent | `tool_result_batch_commit_is_atomic` |
| `before:event:background_terminal_published` | ownership only | no terminal message | a half-published lineage terminal | publish the terminal exactly once | `background_terminal_publication_is_atomic` |
| `before/after:commit_compaction` | see §6 | see §6 | see §6 | see §6 | `compaction_surface_replace_is_atomic` |

## 1.1 Agent Status opportunity and suppression recovery

`PostToolBatch` is attempt-local eligibility, not a durable obligation. The
Agent Loop sets one marker only after the complete canonical ToolResult batch
commits, and `prepare_model_turn` consumes it together with any pending
FreshInbound member. If the process dies before that next primary step, the
reopened attempt has no marker and recovery does not synthesize one. In the
settled-tool case covered by
`post_tool_batch_marker_is_not_recovered_after_external_side_effect_blocks_continuation`,
the earlier `ToolExecutionStarted` fact proves that external work happened, so
the existing recovery architecture intentionally terminalizes the dead
attempt and reports `PendingInboundOnly` rather than replaying a post-tool
continuation. It does not create a replacement model step merely to consume
the dead marker. (`BlockedIndeterminate` remains the recovery disposition for
the separate case where a started external outcome is still unknown.) A
status candidate prepared but cancelled before model-turn-start likewise
leaves no canonical status message, `ContextContributionEmitted` fact, or
latest-emission head.

The converse boundary is the combined model-turn-start commit: the canonical
Agent Status User message, its canonical-message-bound emission fact(s), and
the bounded latest-emission head(s) commit with the Request Snapshot and
`ModelRequestStarted`. Reopen therefore preserves suppression through one
bounded `(producer, key)` lookup even when compaction has retired the status
message from the active Surface. Todo suppresses an identical bounded
fingerprint while fewer than four later newly committed first requests of
logical primary model steps have followed its store-assigned durable origin,
and is eligible again at exactly four; changed fingerprints bypass that
duplicate window. The origin is assigned after same-start context and status
messages have staged, so those messages contribute zero elapsed progress.
Time, Background, RuntimeToolObservation, compaction, and overflow retries do
not advance the Todo-specific `logical_step_sequence`. Overflow retry reuses
the accepted generation and cannot add a second emission fact.

## 2. Provider / publication / conversation separation

```text
P — ModelRequestCompleted      U — publication terminal      C — canonical Assistant
```

| Boundary | Durable before kill | Settlement after reopen | Forbidden | Test |
| --- | --- | --- | --- | --- |
| `before:event:model_request_completed` (frames staged and released) | staged frames, no P, no U | `Incomplete` | any P; a fabricated Assistant | `kill_before_p_with_released_frames_is_incomplete` |
| structural `assembler.finish()` rejection after released frames | staged frames, no P | `Incomplete` | any P; any tool execution | `structural_finish_failure_is_incomplete_without_p` |
| `after:event:model_request_completed` | P, no U | `Incomplete` | `Unaccepted`; canonical Assistant | `p_committed_and_u_missing_is_incomplete` |
| `after:commit_publication_terminal` | P, U, no C | `Unaccepted` | canonical Assistant from the audit | `u_committed_and_c_missing_is_unaccepted` |
| terminal-only frame path | P, U in one transaction | `Unaccepted` | U preceding P | `terminal_only_publication_reaches_u_atomically` |
| `after:commit_canonical_publication` | P, U, C | canonical only | any audit item | `c_committed_settles_canonically_without_an_audit` |
| every boundary above | — | `C ⇒ U ⇒ P` holds before **and** after reconciliation | durable `U` without `P`, durable `C` without `U` | `no_boundary_creates_u_without_p_or_c_without_u` |

## 3. Model-proposed tool calls never become execution through audit

| Case | Durable before kill | Forbidden after reopen | Test |
| --- | --- | --- | --- |
| partial proposal, no C | staged proposal frames, no P | `ToolExecutionStarted`, `ToolResult` | `structural_finish_failure_is_incomplete_without_p` |
| complete proposal, U, canonical acceptance never committed | P, U, no C | any execution fact; any repaired result slot | `an_unaccepted_proposal_never_becomes_an_execution` |
| audited output vs. later model context | `Unaccepted` audit | no canonical Assistant/User/MessageId or lineage identity; a bounded request-only projection may be frozen once in a later eligible `RequestSnapshot` | `a_publication_audit_carryover_stays_request_only` |

Issue #137 makes that last boundary deliberately narrow. Publication Audit is
still the only body authority. A terminally unresolved audit can leave only
its `PublicationStreamId` in the conversation root. Live settlement and
recovery use the same keyed selector over the last durably started request's
descending retry ordinals, and the selected source is installed/replaced or
cleared in the same durable transaction as the attempt terminal. Recovery
terminalizes publication evidence before that selection, so a crash before the
terminal/pointer commit leaves a valid prefix.

The first successfully started eligible primary model step is the only
consumer. Its start transaction freezes the exact bounded request-only
representation and insertion anchor in the Request Snapshot while clearing
the pointer. Cancellation before the commit preserves the pointer. FreshInbound
places carryover immediately before its first canonical inbound message;
Continuation places it after canonical history and before newly staged current
context. Transient retries reuse the frozen value, while overflow can only
degrade it from full to reduced, metadata-only, or omitted. No carryover event,
Runtime Client state, TUI row, canonical message, tool authority, summary
input, or lineage seed is created.

The second-crash regression
`unresolved_output_carryover_recovery_reuses_the_same_audit_across_second_crash`
parks recovery before the combined attempt-terminal/pointer commit twice. The
third recovery commits it once, and the later eligible start consumes the same
source exactly once. The retry-success regression
`recovery_of_internal_retry_success_does_not_install_old_carryover` proves
that an accepted later retry suppresses earlier failed-generation audits.

## 4. Tool external-outcome recovery

| Boundary | Durable before kill | Repaired canonical result | Resume | Test |
| --- | --- | --- | --- | --- |
| `before:event:tool_execution_started` | canonical Assistant with the call | `Cancelled { ParentCancelled }` | `PendingInboundOnly` | `kill_before_tool_execution_start_authorizes_nothing` |
| `after:event:tool_execution_started` | start committed, outcome unknown | `OutcomeUnknown` — never inferred from workspace state | `BlockedIndeterminate` | `started_tool_with_unknown_outcome_stays_unknown` |
| `after:event:tool_execution_completed` | outcome durably known, no canonical settlement | the exact durable result, by value | `PendingInboundOnly` | `known_tool_outcome_is_preserved_into_the_canonical_slot` |
| `after:append_canonical_batch` | canonical `ToolResult` | none — nothing to repair | `PendingInboundOnly` | `tool_result_batch_commit_is_atomic` |

No case re-executes the tool: `ToolExecutionStarted` stays at exactly one
occurrence across the crash and the recovery.

## 5. Interaction ordering

| Case | Durable before kill | Allowed after reopen | Forbidden | Test |
| --- | --- | --- | --- | --- |
| waiter pending at death | `InteractionRequested` only | the requested audit as transcript history | any settlement; any execution; a recreated waiter | `a_pending_interaction_leaves_a_requested_audit_and_nothing_else` |
| approval settled, killed before the execution start | `InteractionRequested < InteractionSettled`, no `ToolExecutionStarted` | the settled audit as history | a tool auto-executing on the historical approval | `a_settled_approval_never_authorizes_a_later_execution` |
| approval settled, killed after the execution start | `settled < started` | unknown external outcome | the approval being replayed as authorization | `approval_settlement_and_the_tool_start_boundary_compose` |

These rows describe live interaction authority, not only audit replay. A
Runtime Client detach while the originating runtime is still live leaves its
pending coordinator waiter untouched; a later attachment reconstructs the
root projection from that live state. Conversely, process death destroys the
waiter even though InteractionRequested and any earlier settled fact may
remain as historical audit evidence. A child process death removes only that
child's root-facing actionable projections, and a delayed response receives
interaction_not_pending. No recovery path synthesizes Allow, Deny,
questionnaire decline, cancellation, or execution from historical facts.

Reliable route loss is a third case at the same boundary, not another spelling
of provider absence. A root admission refusal before the permit produces
`Unavailable` without `InteractionRequested`. Once the permit and requested
fact exist, loss of the reliable Requested route interrupts supervised child
execution and leaves the requested fact as evidence; it does not create an
ordinary unavailable ToolResult. If the coordinator has already committed a
settlement but the reliable Settled route fails, that selected outcome remains
audit evidence while the child stops under the existing control-loss
semantics. Reopen never recreates either waiter, treats the settled fact as a
live response, or authorizes a tool from historical `Approved`.

## 6. Compaction

| Boundary | Durable before kill | Projection after reopen | Canonical Ledger | Test |
| --- | --- | --- | --- | --- |
| summary provider in flight | no checkpoint commit | previous head | unchanged | `kill_during_the_compaction_summary_keeps_the_old_surface` |
| `before:commit_projection` | no checkpoint/head/receipt/completion | previous head | unchanged | `compaction_checkpoint_receipt_and_activation_are_atomic` |
| `after:commit_projection` | immutable content, activation/head, operation receipt and local completion | exact committed checkpoint | unchanged | `compaction_checkpoint_receipt_and_activation_are_atomic` |
| project instructions and Skill catalog edited during compaction | admitted resource generation retained | new checkpoint with frozen core input | no invented instruction/Skill fact | `compaction_never_refreshes_resource_derived_authority` |

Compaction is not a configuration application boundary: it does not discover, refresh,
suppress, or remove resource-derived System authority, and the resource
revision of the request after a committed compaction equals the one before it.

## 7. Context / System / resource / lineage authority

Native application/adoption races are mapped in the Issue #380 acceptance report.
Process recreation resolves current sources; in-process residency retains the
Session binding. The lab writes an `AGENTS.md`, one discovered Skill package, one ordinary
workspace file, and a runtime configuration; the parent edits any of them while
a child is live.

| Case | Loaded generation | Mutation point | Process boundary | Request/history observations | Test |
| --- | --- | --- | --- | --- | --- |
| live external edits | R1 | between two attempts of one live runtime | none | requests 1–3 all send R1 project instructions, R1 Skill catalog, R1 Tool definitions and share one resource revision | `live_external_edits_never_expose_a_new_generation` |
| progressive disclosure | R1 catalog | same | none | a later native `Read` returns the **current** `SKILL.md` body while the catalog stays R1 | `live_external_edits_never_expose_a_new_generation` |
| cold resume after external edits | R1 → R2 | while the process is dead | reopen | the first new request is R2; the historical Ledger, transcript order, and old `RequestSnapshot` (prompt + Tool definitions) are unchanged; no replacement message is appended | `cold_resume_uses_current_resources_and_preserves_history` |
| deleted already-discovered Skill | R1 → R2 | between two processes | reopen | the historical `ToolResult` keeps the old body by value; a new `Read` returns the normal read error | `a_deleted_skill_leaves_history_by_value_and_reads_as_an_error` |
| invalid current resources | — | config corrupted before reopen | runtime creation | creation fails explicitly; the historical generation is never used as live authority and no request is admitted | `invalid_current_resources_fail_runtime_creation` |
| death before the first `ModelRequest` | R1 loaded, never recorded | after the death | reopen | no `RequestSnapshot` and no canonical resource/Skill-guidance fact exists; reopen simply loads current resources | `death_before_the_first_request_leaves_no_resource_record` |

The current `RuntimeResourceSnapshot` is process-local, not durable recovery
authority. There is no
durable half-generation to recover, only a fresh load.

### Lineage authority: the cut, and what history may not resurrect

These rows compose the **real** native `SessionCatalog` and
`SessionController` over the lab's runtime-private root, so fork and branch
are the production App Server `session/fork` / `session/branch` owner
operations rather than a harness re-implementation. The child scripts its provider and answers no protocol
input; everything else — the catalog transaction, the seed `initialize`, the
quiescence, the new lineage's own runtime and recovery — is the real path.

A cut is not a copy. The new lineage is seeded through `initialize` with the
exact canonical prefix *before* the selected human message, and `initialize` is
not an adoption: it commits no answer obligation, no attempt, and none of the
source's durable ownership.

What makes that non-vacuous is **where the cut is taken**. The source lineage
first starts a detached background execution and delegates to a real subagent
child, and only then is the boundary chosen — so the copied prefix genuinely
carries the source's ownership identities as canonical text:

```text
tool result      execution_id "exec_<source-uuid-v7>", plus the source lineage's own private
                 output path .../conversations/conv_<source-uuid-v7>/...
tool result      subagent_id "conv_<source-uuid-v7>-subagent-1",
                 child_agent_id "agent-conv_<source-uuid-v7>-subagent-1"
user message     source = Agent { agent-conv_<source-uuid-v7>-subagent-1 }
Agent Status ×2  "Background executions:\n- exec_<source-uuid-v7> | bash | running"
```

The supervisor quiesces the old runtime *before* the publication, so the
source's own terminals are published in the source lineage; what the
destination inherits is the words, and the rows below are what it must not do
with them.

| Case | Durable before kill | Allowed after reopen | Forbidden | Test |
| --- | --- | --- | --- | --- |
| `/fork` at a boundary after both ownership turns | four answered turns; one background ownership; one subagent ownership | the new lineage holds the exact prefix — both tool results, the child's own `UserSource::Agent` message, and both Agent Status footers — by value; its Journal is **empty**; recovery reports `NotStarted` / `PendingInboundOnly` with zero background and subagent ordinals | inheriting any ownership, ordinal watermark, attempt, or obligation; changing the source lineage | `a_forked_lineage_cuts_the_history_and_inherits_no_durable_ownership` |
| `/branch` at the same boundary | the same | the same — a new node inside the active Session is a different catalog transaction with a different parent linkage, so it is proven separately | the same | `a_branched_lineage_cuts_the_history_and_inherits_no_durable_ownership` |
| the cut lineage then answers a turn that starts **nothing** | a destination context naming `exec_<source-uuid-v7>`, `conv_<source-uuid-v7>-subagent-1`, `agent-conv_<source-uuid-v7>-subagent-1`, the source's private output path, and two live-execution status footers | every copied `MessageId` is reissued; the attempt domain starts at that lineage's own ordinal zero; the newly composed Agent Status carries **no** background section while the copied ones still name `exec_<source-uuid-v7>` | resolving, adopting, reattaching, or relaunching any copied identity; publishing a terminal — that is, spuriously cancelling — for work this lineage never owned | `a_cut_lineage_never_resolves_the_copied_source_identities` |
| historical Agent Status naming a live execution, in the **same** lineage | a status message literally containing `Background executions: exec_<source-uuid-v7> \| bash \| …` | the historical status is retained **by value**; the status composed after the reopen contains no background section at all | reconstructing ownership from what history *says*; a second ownership commit; a second terminal | `historical_status_and_history_never_revive_background_ownership` |

The last two rows are the sharpest. Agent Status is a canonical message, so the
text naming a live execution stays in the Ledger forever, survives a cut into a
different lineage, and is read back by a reopened runtime as ordinary history.
Ownership authority is the durable ownership facts plus the process-local
registry, never the message text — so the same rendered section is the evidence
on both sides: history keeps it, and the runtime's own newly composed status
does not.

### Lineage publication atomicity

The rows above describe what a *completed* publication leaves behind. That the
publication is atomic at all is a separate claim, and it needs its own
boundary: `prepare_*` seeds the destination database on disk **before** the
catalog transaction opens, so there is a real window in which a fully formed
conversation exists that nothing names.

The `before:`/`after:publish_session` and `before:`/`after:publish_node`
boundaries bracket the catalog **visibility commit** — the single atomic rename
inside `SessionCatalog::commit` — and nothing else. The two sides are therefore
the only two durable worlds a crash can leave:

```text
before  a seeded destination the catalog does not name
        -> the source lineage is still active; the seed is an inert orphan:
           complete on disk, named by no Session and no node, so it is neither
           selectable nor resumable
after   a catalog naming the complete new lineage
        -> the destination is active and holds the whole cut prefix, owes
           nothing, and is immediately resumable
```

There is no third state — in particular no catalog entry pointing at a missing
or partial database, which would be unrecoverable. `/fork` and `/branch` are
proven separately because they are different catalog transactions that allocate
a new Session and Conversation for a fork, versus a new Node and Conversation
inside the original Session for a branch. All four durable identity domains
use typed UUIDv7; catalog ordinals express lineage order.

| Boundary | Durable before kill | Allowed after reopen | Forbidden | Test |
| --- | --- | --- | --- | --- |
| `before:publish_session` | destination database seeded, catalog unchanged | the source lineage is still active and fully recoverable; the orphan seed is named by nothing | a catalog naming the destination; a changed active selection | `death_before_the_fork_visibility_commit_keeps_the_source_active` |
| `after:publish_session` | the visibility rename committed | the new Session is active and holds the complete cut prefix with an empty Journal | a partial prefix; a missing destination database | `death_after_the_fork_visibility_commit_publishes_the_whole_lineage` |
| `before:publish_node` | the same, for a branch node | the same | the same | `death_before_the_branch_visibility_commit_keeps_the_source_active` |
| `after:publish_node` | the same | the same | the same | `death_after_the_branch_visibility_commit_publishes_the_whole_lineage` |

In every one of the four, the source lineage keeps both owning turns, still
owns exactly its own background execution, and terminalizes it exactly once in
its own lineage: a lineage publication is not a conversation-store transition
and never leaves the source half-written.

## 8. Background / subagent recovery

| Boundary | Durable before kill | Recovery action | Forbidden | Test |
| --- | --- | --- | --- | --- |
| `after:event:background_execution_committed`, real `sleep 300` child alive | one ownership fact | terminalize and publish exactly once; a repeated recovery adds nothing | a second terminal; a reattached or relaunched owner | `committed_background_ownership_terminalizes_exactly_once` |
| the same, followed by a full reopen | one ownership fact | one terminal | a second ownership commit; resurrecting the dead process's execution | `a_reopened_runtime_never_relaunches_a_dead_background_execution` |
| `before:event:background_terminal_published` | ownership, terminal candidate known | publish the terminal exactly once | a half-published lineage terminal | `background_terminal_publication_is_atomic` |

The killed child's whole process group dies with it, so the `sleep 300` is a
genuine orphan candidate: the proof that nothing reattaches it is that the
reopened runtime commits no second ownership and starts no second process.

Subagent ownership is proven **directly**, not by analogy with the background
rows: the subagent plane has its own durable ownership and terminal facts, its
own recovery evidence and reconciliation, its own ordinal domain, and its own
child-process lifecycle, so none of those is covered by proving the background
plane.

| Boundary | Durable before kill | Recovery action | Forbidden | Test |
| --- | --- | --- | --- | --- |
| `after:event:subagent_ownership_committed`, real child process alive | one ownership fact, no terminal | terminalize and publish exactly once; the ordinal domain is recovered for reseeding | a second terminal; a reattached or relaunched child | `committed_subagent_ownership_terminalizes_exactly_once` |
| `before:event:subagent_terminal_published`, terminal candidate known | ownership, no terminal | publish the terminal exactly once | a half-published lineage terminal; a second publication | `subagent_terminal_publication_is_atomic` |
| the same, followed by a full reopen and a live turn | one ownership fact | one terminal | a second ownership commit; re-adopting the historical `SubagentId` ordinal | `a_reopened_runtime_never_readopts_a_dead_subagent` |

The child process is real, runs in the conformance child's process group, and
is reaped by the same `killpg`. What the harness replaces is only the spawn and
the startup handshake, through `SubagentRegistry::push_staged_override` — the
same `cfg(test)` seam the in-crate registry tests use — because a conformance
child's `current_exe()` is the test binary rather than `rustx`. Everything the
rows above assert is the real path: the real `subagent` intrinsic, the real
registry commit, the real durable ownership transaction, the real driver and
control channel, the real recovery evidence, and the real terminal
publication.

### Nested supervised process units inside a subagent child (Issue #145)

A subagent child that runs Bash, MCP stdio (a synthesized `python:<folder>`
server included), or Managed Python uv
work owns supervised units whose inner `setsid()` group is deliberately
outside the child's own process group, so killing the child's group cannot
reach them. The generic anchor protocol makes every death boundary decidable
without scanning:

| Boundary | State at the kill | Required outcome | Forbidden | Test |
| --- | --- | --- | --- | --- |
| child dies **before** the anchor ACK | offer outstanding | the inner never received `START`, so the semantic command was never spawned; the unit settles as a process-control failure | starting the command anyway; reporting success | `a_refused_anchor_never_starts_the_nested_command` |
| child dies **after** the anchor ACK | the parent holds the exact `pgid` | on Linux the parent contains the adopted group (`WNOWAIT` retention, one anchored `SIGKILL`, group-scoped `ECHILD`) before it publishes settlement | publishing settlement on the direct child's reap alone; signalling a `pgid` whose identity is not retained | `a_committed_child_settles_its_nested_anchors_before_publishing` |
| pre-commit rollback with a retained anchor | `StagedChild` owns child + anchors | the rollback kills and reaps the direct child, then contains every retained anchor; an unprovable one returns `RollbackError::NestedContainment` | reporting a rolled-back ownership decision while owned work may be alive | `staged_rollback_contains_every_retained_nested_anchor` |
| several units, one proves terminal | multiple retained anchors | exactly that unit's anchor is released; every other retention survives | correlating releases by ordering or by approximate `pgid` | `releasing_one_unit_removes_only_that_anchor`, `an_offered_anchor_is_retained_before_it_is_acknowledged` |
| the platform cannot adopt the orphaned anchor | anchor retained, `waitid` answers `ECHILD` | the settlement is published as explicitly unproven and appended to the terminal's bounded diagnostic | claiming Linux-level terminality; signalling the cached `pgid` anyway | `an_unadoptable_anchor_is_reported_unproven` |

The Linux prerequisite (`PR_SET_CHILD_SUBREAPER`) is established **before**
the child is spawned — a subreaper installed afterwards does not retroactively
adopt — and a spawn that cannot establish it fails with
`SpawnError::ContainmentPrerequisite` rather than claiming containment
authority it does not have
(`the_containment_prerequisite_precedes_child_staging`).

## 9. Transcript recovery

After a real process death and reopen, the derived transcript still pages
committed user messages, canonical Assistant/`ToolResult` history, the
interaction audit, both publication-audit kinds, and history retired from the
current Surface by compaction — `the_transcript_pages_every_durable_owner_after_process_death`.

Client presence at crash time is not part of the durable contract: a child
composed with **no** observation bridge at all yields the same canonical shape
and the same audit settlement as one with a client-facing consumer attached —
`client_presence_at_crash_time_changes_no_durable_result`.

## Combination scenarios

Bounded, chosen to prove that independently owned planes compose, not to
enumerate the state product.

| Scenario | Composition proven | Test |
| --- | --- | --- |
| streaming model + inbound accepted mid-stream + kill before P | the open stream settles `Incomplete` while the new inbound stays ordinary pending work; `BlockedIndeterminate` blocks continuation, not acceptance | `streaming_output_and_pending_inbound_compose` |
| background-capable turn + streaming publication + kill before C | one audit settlement, no execution, no background ownership to reattach | `background_capable_turn_and_streaming_publication_compose` |
| settled tool result + continuation request in flight + new inbound | the settled result stays canonical and unrepaired, the continuation is indeterminate, the new inbound stays pending | `settled_tool_result_and_new_inbound_compose_with_an_indeterminate_request` |
| approval + tool-start boundary + process death | `settled < started`, unknown outcome preserved, exactly one settled audit | `approval_settlement_and_the_tool_start_boundary_compose` |

## Defect found and fixed

`adopted_inbound_is_canonical_and_no_longer_pending` exposed one real contract
gap that only a real process-death boundary can reach.

Canonical adoption commits **before** the admitted attempt publishes its
`AttemptStarted` fact. A process that dies in that window leaves an
adopted-but-unanswered canonical human turn with *zero* attempt evidence, and
the reopened runtime — finding no pending inbound — would never answer a
message it had already accepted into canonical history.

The first fix was local: let that one attempt class continue, and exclude a
lineage whose immutable bootstrap prefix ends in a human message. It was
wrong in the same way the original bug was wrong, because it still *inferred*
an answer obligation from canonical shape. Two counterexamples survive it, and
both are ordinary:

```text
turn 2 of any conversation      attempt 0 settles, message 2 is adopted, the
                                process dies before AttemptStarted
                                -> attempt facts exist, so the class is D
                                -> the trailing message looks exactly like the
                                   answered one

drain into a live attempt       the attempt answers turn 1, drains message 2 at
                                its safe boundary, and dies before the next
                                request start
                                -> the attempt's request plane reports the
                                   previous request's *known* outcome, so the
                                   class is E
```

The real fix is a durable **answer obligation** owned by the transition that
creates it. `RuntimeEvent::InboundTurnAdopted` is committed inside the
canonical adoption transaction, naming exactly the messages it adopts, and the
store rejects any adoption whose obligation names anything else. It is consumed
by the first `ModelRequestStarted` that carries the turn to the provider, or by
the first attempt terminal that **decides** the turn — whichever commits first.
That is the explicit persistent ownership chain across adoption, request start,
and attempt terminal, and it makes the rule uniform:

```text
an external outcome is indeterminate  -> BlockedIndeterminate
otherwise, an obligation is open      -> ContinueAdoptedTurn
otherwise                             -> PendingInboundOnly
```

### Which terminals decide the turn

Every terminal a *live* runtime commits decides the turn: completion,
cancellation, timeout, limit exhaustion, and an ordinary runtime or model
failure all mean the runtime finished with it, answered or not.

`RuntimeError::RestartInterrupted` is the one terminal no live runtime ever
commits — recovery writes it, about an attempt whose process-local execution
state is gone. Counting it as a decision would make recovery destroy its own
permission, and the destruction is durable:

```text
adopt turn 2, AttemptStarted, SIGKILL
  recovery #1 -> ContinueAdoptedTurn, and commits AttemptFailed(RestartInterrupted)
  the continuation starts a new attempt and dies before ModelRequestStarted
  recovery #2 -> the journal holds an adopted canonical turn, a terminal
                 attempt, and no obligation; nothing is pending, so nothing
                 ever re-admits the message
```

The obligation therefore **survives** a `RestartInterrupted` terminal and
transfers to whichever attempt continues the turn next. Recovery stays
absorbing in every other respect — no second terminal, no re-adoption, nothing
resent — and an arbitrarily long chain of deaths in the
adoption/request-start window never strands an accepted message.

Recovery therefore continues exactly the turns a live runtime would still owe
an answer for. A turn the user cancelled before any request stays unanswered
across the restart, because that terminal *did* decide it — exactly as it does
live. Supplied bootstrap history enters through
`initialize`, which is not an adoption and commits no obligation, so the
bootstrap-prefix probe (and its `load_bootstrap_history()` read, which
deserialized a whole forked prefix to compute one boolean) is deleted rather
than optimized: the evidence is one `Option<MessageId>`.

The rows that prove it, all under a real `SIGKILL`:

| Claim | Test |
| --- | --- |
| adoption/attempt-start window | `adopted_inbound_is_canonical_and_no_longer_pending` |
| a later turn of a multi-turn conversation (Class D) | `a_turn_adopted_after_a_settled_attempt_continues` |
| a turn drained into a live attempt (Class E) | `a_turn_drained_into_a_live_attempt_continues` |
| an answered conversation is never re-answered | `an_answered_turn_is_not_continued_after_reopen` |
| the obligation survives recovery's own terminal, across a second real death | `an_adopted_turn_survives_the_recovery_terminal_of_a_second_death` |

with the consumption rules, the cancelled-turn case, and indeterminacy
dominance proven beside the abstraction in `src/runtime/recovery.rs`, and the
lineage case (a fork or tree node owes an answer only for its own adopted turns) in
`tests/durable/recovery.rs::a_seeded_lineage_owes_no_answer_for_its_bootstrap_prefix`
— and its real-process-death counterpart in §7 below.

The obligation's survival rule is proven twice more in
`tests/durable/recovery.rs`, at the durable-fact level:
`the_answer_obligation_survives_a_chain_of_recovery_terminals`,
`a_decided_terminal_still_consumes_the_answer_obligation`, and
`a_known_outcome_terminal_transfers_the_obligation_of_a_later_adopted_turn`.

Because the obligation is a durable fact recovery depends on, reading a
database that never recorded it as "no answer is owed" would strand exactly the
crash states above; the store requires Session format 4 and has no
legacy reader. An Event Journal envelope carries no version:
adding a `RuntimeEvent` variant changes what a journal may contain, not how an
envelope is framed.

Session deletion's `deletion_process_death_after_commit_and_mid_cleanup_converges_without_discovery`
uses the real lib-test child process with flushed pipe gates at durable logical
commit and after one durable cleanup item. Parent kill/reap establishes death;
restart reads the frozen catalog record, tolerates removed residue and converges
even when unrelated storage cannot be scanned. See
[Session deletion lifecycle](session-deletion-lifecycle.md).

## Adopted Goal interruption (Issue #350)

The `after:adopt_pending_batch` SIGKILL boundary now covers autonomous Goal work
as well as Human inbound. `goal350_process_death_after_adoption_interrupt_pauses_without_refund`
proves that the already-canonical unanswered turn resumes with the exact
`RoundAdmitted.current` reference correlated through its adopted message ID.
The model watch establishes recovered execution; the attempt-exit gate establishes
settlement. Interrupt commits Paused, retains the consumed round, and repeated
ordinary admission frontiers admit no work while Paused.

`goal350_recovered_stale_goal_ref_cannot_pause_newer_authority` advances the Goal
by an explicit edit while the recovered model is parked, then proves cancellation
leaves the newer snapshot unchanged. `goal350_recovered_human_interrupt_does_not_pause_unrelated_goal`
uses Human adoption and proves no Goal authority is invented for its recovery.
Both gate further admission until shutdown so a valid newer Active Goal cannot
obscure the exact cancellation assertion. These complement, rather than replace,
the accepted-but-still-pending Goal-round recovery test.

`goal350_disabled_recovery_interrupt_stays_paused_after_reenable` adds a current
composition change to that same process-death boundary. Admission happens with
Goal enabled; the killed conversation reopens with Goal disabled. Recovery still
carries the exact admitted Goal reference, and interrupt must durably pause it.
The model watch establishes recovered execution and the attempt-exit gate proves
settlement before repeated admission checks. After shutdown, Goal is enabled
again on the same durable conversation: repeated actual idle admission produces
no request or new round, and the Paused snapshot remains exactly unchanged.
Current composition gates future automation, not interrupt authority over
already-admitted work. No sleep establishes any of these orderings.

### Automatic Title ownership (Issue #475)

The Title rows use the same real child process and native Session owner. A
canonical Human boundary is committed before activation without creating a
primary answer obligation. The production Title owner then crosses its own
Call, Request and Catalog boundaries. Reopen uses native composition and no
scripted provider work; the process proves that consumption cannot dispatch
again.

| Kill boundary | Durable after reopen | Forbidden | Test |
| --- | --- | --- | --- |
| `after:auxiliary_call_start_confirmed` | the exact stranded zero-request Call settles once during inert startup recovery; its source becomes eligible | replaying the old Call or releasing a different association | `title_call_death_recovery_releases_only_a_confirmed_zero_request_association` |
| `after:auxiliary_request_start_confirmed` | the Request remains unfinished and source consumption remains permanent | provider replay or an invented terminal | `title_confirmed_request_death_preserves_consumption_without_cold_dispatch` |
| `before:publish_generated_title` | model settlement and consumption exist; the title remains absent | reconstructing lost model output or admitting another Title Call | `title_catalog_visibility_is_atomic_after_model_settlement_and_never_replayed` |
| `after:publish_generated_title` | the exact generated text and local source provenance remain visible | another Call or duplicate Catalog publication | `title_catalog_visibility_is_atomic_after_model_settlement_and_never_replayed` |

`title_timestamp_less_human_after_runtime_preview_wakes_the_native_owner`
additionally composes the same native owner with an already-settled Runtime
opening preview, commits a Human without a timestamp after the watch is armed,
and proves one Title request and publication despite unchanged preview and
activity scalars.
