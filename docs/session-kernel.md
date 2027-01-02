# Running and observing a session

The durable unit of execution is one foreground task per conversation.
The most recent commit tells the Host what to do next, including after
the writer dies. A session can run without an attached UI.

Use App Server protocol 110 and Session format 5 together. Older Session
databases are refused before opening a writer. Keep the previous installation
and its data together, or start a fresh runtime root. There is no importer,
upgrade procedure or old protocol path. A session archive is a record for
inspection.

## Follow one submission

1. The App Server [decodes the input mode](../src/app_server/connection/submission.rs).
   The [session manager](../src/local_runtime/session_runtime_manager/submission.rs)
   validates the input key and routes the target to the Host. A Web or terminal client can lose the
   reply and recover the receipt with the same identity.
2. [Admission](../src/runtime/driver/admission.rs) serializes configuration,
   shutdown and local ownership with the attempt launch. The writer checks
   the durable gate, an occupied foreground slot and, when scheduling is
   enabled, a claimed schedule. When the input can start now, the same
   transaction accepts it, adopts its messages and creates the attempt and
   task. A queued input is itself durable work. A second caller cannot
   replace a task after restart.
3. The transaction gives the Host a `Ready` value on success. On a wake,
   [dispatch](../src/runtime/driver/dispatch.rs) reads the slot and eligible
   inbox and schedule heads. An already claimed schedule finishes first.
   Cancellation and stop allow cleanup. An active task precedes new inputs,
   which precede unclaimed scheduled work. A goal can supply work at idle.
   [Task::claim](../crates/rustx-session/src/claim.rs) loads inputs at the
   addresses in the task and returns `Ready` or settles an interrupted task.
   Both routes use `launch_task` and the same
   [Host loop](../crates/rustx-host/src/agent.rs).
4. Each handler gives the next handler its in-memory result after committing
   its facts and successor together. The durable slot and the handler's
   owned arguments have the same meaning. The arguments disappear on death.
   A claim reserves a bounded restart when required. Advancing to a new
   checkpoint resets that count. An uncommitted change has no effect on
   the next claim.
5. The Host selects model inputs, owns the model stream, controls permission
   and schedules tools. Workspace reads, mutation commits and process launch
   go through the [Execution Client](../crates/execution-client/src/main.rs).
   Local mode starts a Client process. Remote mode uses a separately
   enrolled Client. The App Server and Host are separate responsibilities
   in one process. The Host still writes its own session data.

The [journal writer](../crates/rustx-session/src/sqlite/journal.rs)
allocates the next sequence. The [task writer](../crates/rustx-session/src/sqlite/work.rs)
applies the just-committed operation to the same transaction. The record
is stored on the conversation row. Reading the last event, scanning old
messages or asking an observer which activity it shows is unnecessary.
No `recovered_continuation` or second recovery scheduler participates.

## Why the slot contains these values

Compare [the policy and proofs](../crates/rustx-kernel/README.md) with Pi
Durable revision `d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb`. Its
`GenerationCheckpoint` has nine tagged phases and `ToolTaskCheckpoint`
has three. Its generic task status has six cases. Roam uses the worker's
Durable scheduler. The rustX [foreground tag](../crates/rustx-session/src/work.rs)
has ten cases. Empty means there is no foreground task. The table includes
nested choices so the top-level count cannot hide additional states.

| Stored phase | What a restart needs | Failure if omitted |
| --- | --- | --- |
| Begin | Adopted input sequence numbers, possibly before an attempt is attached | A committed input could be lost or adopted twice |
| Prepare | Input adopted for the next model preparation | Steering or a post-tool input could miss its single contribution opportunity |
| Request | Request identity, optional deferred handle and correction source | A lost connection could spend the wrong attempt, repeat a provider job or reset the correction budget |
| Retry | Absolute due time, delay and the same poll and correction inputs | A restart could bypass backoff, double the delay or lose the job |
| Rebuild | Corrective input, overflow compaction, activation or prepared input | Restart could repeat compaction, change the original turn or grant another semantic retry |
| Tools | Assistant identity, order from the committed batch, applicable pre/post hooks | Completed siblings might run twice, or an approval might grant a different call |
| AfterTools | Assistant, committed batch position, adopted inputs, post-hook key and optional script binding | A reminder could target a later message, or a script or hook could be lost or repeated |
| Stop | Stop boundary and arbitration with queued input | A hook could run on the wrong attempt or a stop could consume a later input |
| Complete | Completion before final settlement | Crash recovery could ask for another answer after output was committed |
| Failed | Final failure and any provider cleanup still owed | Recovery could retry a final error or abandon a poll handle |

A poll can be waiting until a deadline or in flight. A lost poll and a
lost initial request have different provider effects. The active attempt,
last closed turn and primary request also address trace and request data.
The attempt ordinal prevents reuse. The goal revision prevents a stop from
pausing a successor. The malformed-batch count enforces the existing limit
across restarts. The interruption count is separate from provider attempts.
A due claim can run at most five times without progress. The cancellation
marker belongs to its attempt. Draft frames and durable results remain
bound to the original request.

Only work that can outlive a single call stack needs its own identity.
A running foreground call records its intent. Approval changes the call
to waiting. A safe read or a resumable script retains its normalized input
and principal. Uncertain non-repeatable effects are reported as interrupted.
A completed result wins. A child and a job have their own terminal delivery
and acknowledgement rules. An imported unmatched call belongs to a frozen
copy and can only be settled. [Startup](../crates/rustx-session/src/recovery.rs)
closes dead publications and orphaned process ownership, preserves supervised
jobs, and routes child completion to the correct owner. It leaves runnable
root work to dispatch. Provider billing can repeat after an ambiguous
request. Neither system can roll back an external side effect.

## Reads and publication

The writer hands facts to the [mounted view](../crates/rustx-session/src/sqlite/mounted.rs)
only when a reader holds it. The store holds a weak reference. A successful
commit releases the messages, events, request summaries, tool proposals
and trace frontier together. Rollback releases nothing. Consumers of the
same active conversation share a view. A slow reader can miss an in-memory
suffix and read the missing facts at a pinned cut. A passive history request
can open a read-only session without mounting a running conversation.

The [Host checkpoint](../src/session_view/host/checkpoint.rs) reads missing
domains outside the publication lock. It can install them only if the
published snapshot and read positions still match. Otherwise the reader
finishes its pinned snapshot. When hydration confirms unchanged contents,
the Host clears the read request and keeps the cursor. A pure wakeup has
no content revision. A newly connected client still receives its own
checkpoint. Newer commits and trace requests may legitimately deliver
more data.

Older pages seek the visible transcript range and fetch the committed
events of the selected attempts. A retry chain and a terminal result are
folded with the same rules as for a live page. Stored request snapshots,
media, ordered content witnesses and source positions remain available
for full trace and archives. The UI does not choose a restart point.
Version selection, edit and retry use the tree and the original input.
A same-session version refers to its retained prefix. An independent fork
must copy its dependencies so deletion of the source cannot break it.

## Verification

Run `python3 test-support/verify_lifecycles.py` in FULL mode with the
repository's Lean and TLC versions. The [model guide](../crates/rustx-kernel/README.md)
describes assumptions, checked bounds, negative controls and implementation
witnesses. The [process-death suite](../tests/boundary/durable/process_death)
compares real transactions and process kills with generated expectations.
[Session acceptance](../test-support/session_acceptance.py) checks the
external trace, media, versions, source deletion and archive. The
[workload guide](../benchmarks/runtime/pi-comparison/README.md) separates
latency, storage work, subscriptions and browser tests. Neither a model nor
a performance measurement establishes visual parity.
