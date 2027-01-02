# Session execution and recovery

A session commit publishes its facts and replaces the foreground task
atomically. The Host can pass the task's inputs directly to the next handler.
After a crash, `rustx-session/src/claim.rs` loads those inputs by address.
Both routes enter `rustx-host/src/agent.rs`. This crate implements the small
policy functions shared by the two routes. It owns no workers or storage.

## What the proofs cover

The model boundary is one writer and one active attempt per conversation.
A commit either replaces the whole row and its associated facts or leaves
the previous version. A crash drops pending writes and any unused authority
to start a non-repeatable effect. It cannot retract a request that has
already left the process. A provider retry may incur a second charge.

| Model | Claim | Concrete evidence |
| --- | --- | --- |
| Dispatch | Exactly one eligible decision for a snapshot. A claimed schedule wins. Stop and cancellation preclude a new attempt. A detached adoption still owns its input. | Lean generates all 36 policy cases. Rust tests exercise the same dispatch function used by submission and worker wakeup. |
| Checkpoint | The executable write relation is sound and complete for the stated Pi contract. Every finite run retains the committed prefix, admits at most one input, preserves a terminal row, and spends each live grant at most once. Repeated cold opens select from the committed task. | `CheckpointVectors.lean` supplies expected tasks and event counts for `lean_checkpoints_match_killed_host_transactions`. The test kills real processes, opens SQLite, reads the trace and invokes production dispatch and claim. `ordinary_input_commit_survives_sigkill_without_replacing_the_attempt_or_turn` also compares the resulting provider requests. |
| Follow | A retained suffix and an older pinned view yield the same result as reading committed facts at the requested position. Readers cannot change the writer or see staged facts. | `physical_commits_match_disk_and_rejected_batches_are_silent`, `followed_head_reuses_all_committed_text_and_tool_facts` and `dormant_display_waits_for_checkpoint_demand_and_publishes_the_latest_view` exercise the store and Host. |
| Slots | Settlement preserves the ordered results of arbitrary lists of calls. A stopped batch has one atomic outcome, including known sibling results. | The process-death suite covers a stopped batch, an interrupted sibling, mixed approvals and consumed grants. |
| Rebuild | Correction, compaction activation and retry remain scoped to the original turn, preserve the correction source, and cannot advance a terminal turn. | Lean generates the rows in `rebuild.tsv`. The four `lean_rebuild_` tests compare them at crash and rollback boundaries, including a combined correction and overflow. |

`Checkpoint.tla` explores a correlated input, up to two turns, one unsafe
call, one provider retry per turn and a restart limit of five. It interleaves
draft writes, rollback, process death, claims, delivery and passive reads.
`Slots.tla` explores two siblings and a single interruption. `Rebuild.tla`
uses a retry budget of two and counts committed summaries. TLC checks
liveness under the fairness clauses in each specification. Completion needs
eventual uptime, enabled workers and an external outcome. Dispatch progress
only requires a decision. Timer progress assumes the deadline can be reached.

The Lean relation is an explicit abstraction of the pinned Pi behavior
listed below. The proofs apply to that abstraction. They do not verify
the TypeScript or Rust compilers, every SQLite statement, network delivery,
storage hardware, or visual equivalence. The witnesses sample the mapping
to the implementation. Mutation checks reject specific broken transitions
and missing fairness conditions. SQL counts, WAL bytes, state counts and
interactive regressions are measured independently.

Run `python3 test-support/verify_lifecycles.py` without filters for the
models and integration witnesses together. A kernel-only run regenerates
and checks the reference vectors. The process-death tests require the
product binaries prepared by the full runner.

## Reference and assumptions

The reference is Pi revision `d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb`.

* `packages/durable/src/harness/generation.ts`, `interrupted`. Attempts are
  one-based. The host maps disabled retry to zero retries, retains committed
  partials as aborted, schedules backoff, increments the attempt on retry and
  carries the same poll handle. Cancel an outstanding poll on exhaustion.
  Zero attempt is invalid and fails closed.
* `packages/durable/src/harness/tool.ts`, execution recovery. A committed
  result wins. Otherwise the recorded and current declarations must both be
  safe. rustX also requires current permission. The reference projects denial
  to an unavailable tool. Reuse assumes a matching call identity and result.
* `packages/durable/src/harness/live.ts` and `packages/durable/src/types.ts`,
  restart limit. After checking for a result, count each interrupted phase
  once before dispatch. Reset on committed progress. A clean close adds no
  cut. Stop suppresses further execution. Cleanup and salvage are host work.
* `apps/roam/plugins/harness/wakeups.ts`. The comparison starts
  after the holding resumes work. Roam can remain paused past a due time
  before that point. Supply the earliest deadline.
  Ready work or a due deadline takes priority over waiting. Idle and Wait
  distinguish no work from a parked task. Neither requests activation.
  Reads are passive events and cannot signal readiness.

## Evidence

From the repository root, point LEAN_BIN at Lean 4.19.0 and TLC_JAR at the
repository's TLC jar. Run `python3 test-support/verify_kernel.py`. The runner
audits proof dependencies, rejects deliberate authorization errors in both
models, regenerates the fixture and runs the compiled Rust assertions.
`cargo test --locked -p rustx-kernel` runs the checked-in fixture alone.

Lean proves equality of the independent reference and kernel decisions for
every valid input, then lifts it to finite input traces. Inserting a read
preserves the effect trace. This assumes the host supplies the same later
inputs. TLC explores interleavings with reads, two cuts, one retry and a
deadline at tick one. It checks safety only. The Rust fixture covers all
tool combinations and representative numeric boundaries. It samples the
implementation and does not prove Rust semantics, TypeScript equivalence,
persistence, call identity, cancellation delivery or host read isolation.

## Multi-step obligations

`Lifecycle.lean` quantifies over arbitrary finite event sequences, including
repeated crashes and duplicate delivery. A fresh key commits its input,
selection and parent together. Any existing key keeps the same record across
all future edits and failures. Reachability means lookup by a retained key,
including when the selected head moves. It assumes atomic transactions, no
deletion, immutable referenced objects and no reuse of task identities.

For one unsafe call, only the owner of the newly committed intent may
dispatch. A crash loses this single-use permission. Recovery settles an
unknown outcome without retrying. The invariant bounds sends by one, allowing
zero sends after a crash. A closed phase stays invisible. This abstracts
serialized ownership and an atomic active-index update on settlement.
`Lifecycle.tla` interleaves edits to two child keys, aborts, crashes, delivery,
dispatch, settlement and active scans. Three negative controls restore an
unsafe call after a crash, retain a closed index entry or overwrite a root.

Under the cost model in `work`, a branch cut reads a parent, inserts a root
and changes the head. Recovery reads each of A active records once and may
write one settlement per record. The bound is **3 + 2A logical probes** for
one cut and one pass. Substituting any historical suffix preserves the probe
trace. Assumptions include indexed lookup, a materialized active set and
constant-size references. This excludes transaction overhead, physical index
traversal, payload bytes, retry passes and external effects. These bounds describe logical operations in the lifecycle model.
Use the paired meters for physical costs.

## Branch submission and independent fork publication

`Publication.tla` interleaves one submitted branch, selection of an existing
sibling and one independent fork. Revisions range from 1 to 4. The submitted
update carries a proposed base revision to exercise the SQL guard in
`TreeUpdate::persist`. The controller may prepare a fresh update later.
`Submit` represents either `commit_branch` or the reserved child's
`publish_tree`. The model assumes atomic SQL transactions. It checks that
the node, selection and first inbound receipt become visible together.
`Reserve` counts permission to run a hook. The operation key survives
failure or crash, while permission to finish the private child is lost.
`branch_child` requires inbound sequence 1 even if a reservation exists.

`Fork` models the catalog commit in `publish_session` after private setup.
A crash loses the reply. A retry uses full `lookup_fork` request equality
(two sources and two targets), independently of the selected tree node.
`Publication.lean` proves that arbitrary finite retries and selections
preserve the spent branch key and its optional receipt after a crash,
and recover the matching fork target. Both models assume stable identities,
serialized publication and no deletion. They omit hook effects, cleanup,
progress guarantees and the implementation of storage atomicity.

The SQL tests `fork_hook_reservation_is_unique_and_not_a_receipt` and
`branch_survives_sigkill` exercise reservation and input recovery. The
latter uses the lower-level branch API without a tree update.
`assert_publication_is_atomic` in the process-death suite separately checks
branch selection and fork receipt visibility across controller commit points.

## Retry, ownership and receipt boundaries

Pi's `packages/ai/src/utils/retry.ts` computes a capped exponential delay.
The comparison fixes a 2,000 ms base and 8,000 ms agent cap. A provider
hint instead uses rustX's 60,000 ms cap. Lean compares the bounded exponent
implementation with a piecewise schedule for arbitrary natural ordinals.
The generator adds 42 delay cases and 28 due-claim cases. The
full runner `python3 test-support/verify_lifecycles.py`
also runs the kernel check. It compiles the generated test against the
production crate with the pinned Rust compiler, without workspace dependencies.

For every finite trace in `Recovery.Step`, the job keeps its original handle
and stays within the first request plus its retry budget. A committed change
from a request to a sleeping retry starts a fresh checkpoint. Pi clears
restarts on a changed committed state in `packages/durable/src/harness/scheduler.ts`
and schedules that change in `generation.ts`. The comparison assumes a fixed
retry policy. Pi consults current settings and rustX uses the frozen budget.

A live timer can send at the deadline without a startup claim. Recovery
reserves a due checkpoint before dispatch. The first claim counts as one
and the fifth may run. Losing a claim preserves its count and absolute
deadline. A sixth provider request is refused at this checkpoint. For a
parked retry with a deferred handle, the Host can reserve one final cleanup
to cancel the remote job. Losing that cleanup closes the attempt. An
in-flight fetch already spent its first execution, so its fifth recovery
claim includes cleanup. Starting a new request resets the claim count and
advances the attempt. The `restart` function counts interruptions of a
running phase, so the fifth interruption stops that phase.

`Claims.tla` checks that a due sleep eventually starts a request or reaches
cancellation after five failed claims, assuming weak fairness for claiming
and polling. This requires activation and a clock already at the deadline.
The model cannot guarantee process startup, clock advance or useful provider
work. `Recovery.tla` separately checks safety with a two-cut limit.

The host assumes one-based ordinals with room for the final attempt and
atomic writes of claims and starts. The owner checks wall time again after
a timer fires. `Deferred.tla` includes a clock step backwards, lost claims,
handle changes and a crash after stop admission. A stopped owner can only
try cleanup of the latest handle. Cleanup can itself be interrupted.

`Dispatch.lean` assigns one decision to each combination of stop, queued
input, foreground and schedule. Claimed schedules settle first. Otherwise
stop permits only cleanup or idle. The Rust test compares all 36 combinations
with Lean. Given the committed foreground slot on restart, an open gate,
a live owner and no claimed schedule, admission returns the exact payload
even if new inputs have arrived. An empty slot yields no foreground payload.
The arrival theorem checks when an incoming submission can create the
foreground task directly. It accounts for stop policy, the human input
exception, slot occupancy and the claimed schedule. The theorem assumes
these four values belong to the writer transaction that accepts the input.

`rustx-session/src/recovery.rs` and `sqlite/work.rs` recover the original
request and bound its cleanup attempts. The process-death suite uses a test
adapter to kill the owner after stop admission and checks the external
call log. The only subsequent call cancels the last handle. Production
providers currently stream responses. A provider must implement the
deferred adapter methods before it can use polling. Remote cancellation
delivery and exactly-once provider billing are outside these guarantees.

`Lifecycle.lean` treats a receipt as an immutable payload and target under
a scoped operation key. The first acceptance survives arbitrary redeliveries
and conflicting proposals. This assumes receipt and target publication are
atomic and keys compare the complete identity. It does not establish that
a copied fork contains every referenced object or that callers get the
right error. Settlement requires the current owner and preserves the first
result. Ownership generations must be unique. `Claims.tla` interleaves a
two-owner handoff, publication of one operation, a deferred poll, clock
ticks and repeated loss of a due claim. Mutants exercise each guard.

The probe model describes a proposed indexed algorithm only. No timing,
memory or simplification improvement over Pi or the previous runtime follows
from it. In particular, counting one active-row probe assumes a bounded
payload or an indirection to the payload.

### Committed journal receipts

`Journal.tla` interleaves five sequence positions, a two-header FIFO and
one lagging reader. Each write represents one savepoint's event and its
outer commit decision in `sqlite/writer.rs`. An omitted header models an
absent observer or a full writer batch. The model checks that a full FIFO
cannot disable a commit and a drain cannot change the journal frontier.

`Journal.lean` models `PendingObservations::journal_witness_page` after
discarding stale headers. For any cursor and page length within an immutable
committed prefix, each matching front header must equal the indexed witness
and cold lookup must succeed. Under these assumptions any pattern of hits,
including eviction during assembly, yields the direct journal slice in
order. Each missing slot costs exactly one witness lookup. This counts
calls during one uninterrupted page assembly. SQL statements, retries,
unused page tails after a transition budget cut, and eventual delivery
are outside the claim.

The `Journal.snapshot` theorem selects a page from compact headers at an
immutable cut. For any later appended suffix the rendered result is the
same as eager rendering of the original page, assuming each header and
its immutable dependencies reproduce the same row. The model charges one
visit per selected row and one per referenced dependency. It bounds logical
visits by the page limit plus those dependencies. SQLite tests check
concrete content, statement counts and VM steps separately.

## Released output

`Released.lean` models one validated, contiguous generation in
`sqlite/publication/held.rs`. Each query into the shared index represents
the state at that revision, initially empty. For any deterministic update
(including a no-op), extending only the missing frames preserves agreement
at **every** revision with an eager fold. A receipt can select an earlier
frame within its batch. Even after another reader indexes a later batch,
that receipt still yields the original fold. Starting with an empty
index, `reachable` proves the history invariant for all finite interleavings
of releases, reads, checkpoints and rolled back writes. This assumes
successful indexing under the mutex and version lookup as in `LiveContent`. The model
abstracts byte ranges, block ordinals and the projection's OnceLock.

`passive` compares arbitrary finite histories to a writer that ignores
observations. Acceptance and live abort receive all held frames. A crash
leaves only the last committed checkpoint. Failed transactions preserve
both inputs. These claims concern frame selection before validation or
partial-message construction, assuming serialized writes and atomic rollback.

`Released.tla` explores four positions, arbitrary read and checkpoint
cadence, one rollback and retry, and all three exits. It checks index
growth on demand and prefix selection independently of journal paging
and branch publication. It makes no timing or delivery guarantee.

## Shared observations

`Follow.lean` models an atomic append and a bounded suffix released on
successful commit. The reducer is an arbitrary deterministic function of
the previous view and one fact. Given an exact view at the previous
position and a contiguous suffix, `materialize` proves equality to the
cold fold for any requested position. A missed range requires a cold read.
The proof covers repeated attachment, abort and the stability of earlier
positions under append. It assumes that the two reducers interpret each
fact identically. The store tests compare concrete pages and check read
counts for the text and tool paths.

`Follow.tla` interleaves batches of one or two facts, joins, leaves,
crashes, rollback and delayed updates. The checked instance has at most
six committed facts, two listeners and a two-fact window. It checks that
a second listener shares the mounted view and a contiguous update needs
no cold read. This safety model says nothing about network latency, eventual
delivery, passive browsing without a subscription, or the size of a page.
