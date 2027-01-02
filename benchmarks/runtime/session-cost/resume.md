# Opening and inspecting a long conversation

[Issue #774](https://github.com/Caismis/rustX/issues/774) asks what a user
waits for when reopening a conversation, examining a request or changing
course. The [write experiment](long-context.md) showed a tradeoff.
Persisting a cut in place of a list of Original references reduced the
bytes written on each turn. Expanding a cold cut of 100,000 messages cost
roughly three seconds in the development build. The [paired measurements](history-reads.md)
separate opening the conversation, activating execution and reading an
entire request. This page explains which steps each operation needs.

## What we borrowed

Pi Durable records the parent and cutoff of a fork in
[transaction.ts](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/session/transaction.ts#L411-L447).
It [constructs a bounded context](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/context.ts#L184)
and [fills gaps in the transcript](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/transcript.ts#L1-L84)
when the reader moves. Two reads starting at the same gap
[share a load](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/transcript.ts#L165-L183).
The [record cache](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/session/cached-storage.ts#L300-L328)
freezes a result and checks whether a write overlapped the read before
keeping it. Pi Roam shows a [short preview of each step](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/apps/roam/plugins/debug/steps.ts#L1-L28),
[paginates those steps and fetches a selected entry by ID](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/apps/roam/plugins/debug/session-debug.ts#L77-L95).

Roam's [first view](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/apps/roam/docs/sessions.md#L339-L350)
shows the newest 50–100 entries. The [conversation model](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/apps/roam/plugins/transcript/conversation-model.ts#L58-L87)
can reveal an item without loading the intervening history.
Codex [first tries the running thread](https://github.com/openai/codex/blob/968b7400427309832ef8574308d3b51673a34d49/codex-rs/app-server/src/request_processors/thread_processor.rs#L4288-L4319).
On a cold resume it can [omit turns from the response](https://github.com/openai/codex/blob/968b7400427309832ef8574308d3b51673a34d49/codex-rs/app-server/src/request_processors/thread_processor.rs#L4354-L4408).
The [history reader](https://github.com/openai/codex/blob/968b7400427309832ef8574308d3b51673a34d49/codex-rs/core/src/session/rollout_reconstruction.rs#L226-L283)
uses a compaction checkpoint and suffix where possible. Some facts, such
as rejected audio uploads, survive compaction and require a wider scan.
We measured the work under the response separately from response size.

In rustX the trace must also reproduce an earlier request after a retry,
tool call, compaction or edit. The stored selection identifies the messages
the provider saw. A new projection of today's history may differ. We use
that selection for both targeted reads and complete reconstruction.

## What opens without a runtime

Pi Durable exposes [entries and watch](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/harness.ts#L166-L191)
separately from [task resumption](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/harness.ts#L329-L337).
In rustX, [opening a saved session](../../../web-console/SESSION-LIFECYCLE.md#opening-a-saved-session)
resolves the authorized branch. A status of `notLoaded` alone tells us
nothing about outstanding work. The [store](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/recovery_frontier.rs)
checks the journal anchor and pending work in one read transaction.
Unanswered inputs, tool calls awaiting a result, live documents, open
tasks and unfinished compaction can all require recovery. The
[App Server](../../../src/app_server/connection/catalog.rs) also checks
the active conversation and current runtime status. An inconclusive
check takes the ordinary attachment path.

The browser also needs a live subscription for composed controls. The
store probes the current Goal document and the partial Todo index.
For a resident conversation the manager checks the published Workflow,
child Agent and Job lists. Those controls can keep a settled conversation
on the attachment path. A time annotation alone cannot. The initial
window can carry the resident's bounded Agent Status list at the same
publication. After retirement, the original model request still carries
the exact status contribution in Trace.

For quiet history, the browser reads 32 entries per page. It may fill a
sparse window with up to 16 pages. Opening Trace uses its own cursor.
The display needs no runtime, checkpoint subscription, model call or
complete request reconstruction. This is a snapshot. An active status
moves the view to a live subscription. Reconnecting renews the read.
The [summary reader](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/src/runtime_client/history_observation.rs)
pages compression markers at the transcript cut. An exact tool jump
can cross more ancestors than one list page. It stops at the retained
execution and uses that record's original cut.
[Native tests](../../../tests/scripted/app_server/protocol/history.rs)
hold execution loading and check which reads succeed with zero claims.

An expanded [file preview](../../../web-console/src/app/preview-workspace.ts)
needs a live attachment to read the file. A collapsed tab keeps its
position without activating the runtime. If the panel closes before
dispatch, the [Session actor](../../../web-console/src/client/session-lifecycle/machine.ts)
can retain the observation for the same branch. A waiting Send must then
pass admission itself. If a dispatched resume is refused for capacity,
the selected history and Trace remain readable. Neither case repeats
a submitted operation.

The [statistics reader](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation_statistics.rs)
uses a checkpoint every 64 journal entries plus the remaining local
events. Before the first checkpoint it folds the inherited turns.
[Occupancy](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation_occupancy.rs)
also consults the parent when there is no local reading. To avoid
expanding a parent just to display a window, the browser asks for
inherited totals only on a click on Session statistics. The ordinary
local case updates the meter after the first page. Returning to a
recent branch reuses the existing display budget while checking its
identity again. No cached text authorizes paging or execution.
The Turn rail reads a local directory page of up to 64 identities and
retains the tail page while the user jumps to earlier results at that
cut. Inherited directories can traverse the parent, so the browser
requests them only when the user opens navigation.

### Cold window cost

The [page reader](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/canonical/transcript/window.rs)
seeks the local ordered index and walks only the required branch segments.
Each ancestor has a frozen physical cutoff, ledger ordinal and journal
boundary. A later parent write cannot expand the child's range.
The [branch queries](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/forks.rs)
seek the first excluded message by ordinal. Its journal bound is useful
only when the adjacent wire entry confirms the ordering. A visible
terminal can still follow the last retained message. The reader checks
its predecessor and membership against the frozen branch.

The ordinary work consists of index seeks, walking the branch chain and
reading the window. Sorting the chain costs at most `O(d log d)` for
depth `d`. A selected response can require a further walk of that chain
and the facts of its own attempt. The [page owner](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/forks/page.rs)
checks the selected identity, tool call, block and occurrence. Browsing
does not certify every unrelated body. Complete audits retain those checks.

The [SQLite work tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/reading/tests.rs)
measure the engine with fresh readers, including the extra pagination row.
These are VM steps, separate from browser timing.

| Fixed request | Small history | Larger history |
| --- | ---: | ---: |
| First eight entries at the root, 32 then 320 messages | 1,387 | 1,387 |
| Same request after five forks | 6,529 | 6,529 |
| Two visible rows with 4 then 160 excluded parent attempts | 1,522 | 1,522 |
| Same window with those attempts appended after the fork | 1,468 | 1,468 |
| Three terminal rows from 8 then 80 attempts, page query alone | 557 | 557 |

The last row excludes the exact total. The total starts from local
transcript ranks, subtracts noninherited events and adds eligible
terminals. The indexes still examine those special events in the
retained range. A dense gap of hidden control events also costs more
to cross. The worst case for mixed history therefore grows with the
number of those events. We removed the separate transcript count cache.
A proposed shortcut saved the last terminal, a rank sum and a count on
the child. In a SQLite probe, changing an interior terminal into a
configuration event preserved all three hints. The shortcut reported six
visible entries where the read transaction saw five. We kept the exact
query and added no durable hints.

The [Turn directory](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation_turn.rs)
now reads the total once per page. For eight local turns the
[statement counter](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/bounded_work_tests.rs)
fell from nine queries for that total to one. Each row still matches a
separate read by ordinal and by identity in the same committed prefix.
The index finds the last attempt start at or before the cut. SQLite can
walk back over starts that did not require a turn. A cold inherited
directory still validates the parent history when requested.

## What must finish before the first send

The [manager](../../../src/local_runtime/session_runtime_manager/lifecycle.rs)
returns a resident runtime or joins a load in progress. On a cold attach,
[bootstrap](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/src/runtime/conversation_runtime/bootstrap.rs) verifies
the seed, claims the runtime, reconciles interruptions and checks the last
permission reminder against the active projection. The command must have
the correct authority, target and subscription before dispatch.

The session composer used to read the bootstrap messages, then supply
them to initialization for verification. SQLite now owns that read and
verification in one transaction. Explicit caller-supplied seeds still
have to match. Imported history can have a large seed. On an ordinary
session with an empty seed, this change by itself saves no ledger decode.
Permission restoration uses the verified activation ID. It no longer
constructs a second model projection to compare activation IDs.

The first send uses the installed checkpoint and the suffix visible
to the model. With a stable origin and frontier, the suffix query reads
zero rows. With an append of `k` rows it visits `k` new rows. A changed
origin or invalidated proof can require a fresh projection. The provider
still needs the selected content. The [test](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/bounded_work_tests.rs)
checks the empty and one-row suffixes. Timings must include the first
send as well as attach.

## Who owns each fact

| Fact | Authority and cost |
| --- | --- |
| Original messages and order | The SQLite ledger stores messages and positions. A transcript page projects visible items. A single [field reader](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/content.rs) resolves one position and decodes an inline body once for its descriptors. Large indexed fields remain independently readable. |
| History and editing | The Surface supplies revision boundaries. The [boundary reader](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/canonical/transcript.rs) still checks all `n` canonical rows, including a damaged suffix. It retains the requested page and one current row instead of a second ordered map of all messages. The Surface count catches extra entries. A minimum canonical count also catches a missing last ordinal. |
| Model context | A checkpoint supplies retained items and provenance. It can omit or reorder originals. The current suffix extends it. A trace uses the selection frozen at that start, including dynamic occurrences and media. A rendered preview cannot recover this information. |
| A branch in one session | The branch stores parent boundaries. Identical unchanged ancestors can share one retained history. Each child verifies inherited positions. A fully inherited root seed also has to match its digest before any child-specific directory reset. A partial seed has no standalone digest. Its reader checks the cut and identities without consulting the excluded suffix. |
| Independent session | A copy reads and writes the retained history and transfers provenance and attachments. Building the retained ID set costs up to `O(n log n)`. A distinct cut can require another scan. Copying many distinct cuts costs up to the sum of their retained histories and proofs. Receipts, raw arguments and child reports still need validation. |

[Warm request admission](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/projection.rs)
uses the ordered, unique contributions already checked at the start.
It compares the new Context occurrences to the messages just appended
inside that transaction. Retried contributions can refer to older rows.
An unordered membership test used to admit an input the cold validator
would reject. The [rollback test](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/request/input_relation_tests.rs)
checks that a reversed input leaves both the frontier and request catalog
unchanged.

## Reuse and invalidation

| Owner | Reusable data | Limits |
| --- | --- | --- |
| [Session manager](../../../src/local_runtime/session_runtime_manager/lifecycle.rs) | One resident runtime or loading operation per bound conversation | Binding and retirement govern attachment. An old incarnation cannot authorize commands. |
| [History owner](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/history_cache.rs) | Ordered branch segments, verified originals and a projected prefix in the same store | The epoch follows local history mutations, rollback and SQLite data or schema version changes. Proofs learned during a dirty lease cannot be published as stable. A projection also has to match its origin and frontier. |
| [Frozen parent reader](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/forks.rs) | Up to 16 file identities and immutable parent cuts, including the parent, ledger, physical, journal and projection bounds | Concurrent misses share the in-flight result. Failed loads are evicted. Later appends outside the cut leave the inherited history unchanged. A new file or changed cut has a different key. This relies on immutability of committed parent facts. |
| [Trace reader](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/schema.rs) | One read-only handle per App Server connection | Conversation, file identity, access and external version must match. Authorization and lifecycle checks still run for each call. |
| [Request inspector](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation_request/frozen_read.rs) | A complete detail, a message window and a field-only read, each bound to its start. A covered window can serve smaller requests. | The pinned SQLite version and local change count invalidate all three and the prefix proof together. The full detail survives paging or looking up the preceding prompt. The current cut still limits the result. |

The trace handle protects file access. The inspector protects a layout
inside an SQLite snapshot. A writer can commit between those two checks.
Historical inspection cannot replace the predecessor used to admit the
next request. None of these readers publishes a second durable history.

### Request identity, comparisons and outcomes

The [read transaction](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation/store.rs)
validates the conversation, the primary Agent start and the journal
bound before consulting the request layout. A complete request and a
single field use the same reader. The start event and its document
must agree. The [snapshot loader](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/request/snapshot.rs)
uses the [journal decoder](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/journal.rs)
to check the event against its stored identity. Both paths verify the
stored selection. On an observed read the loader also checks the event
digest, the requested sequence and the cumulative count of Trace anchors.
That count must be one greater than the previous indexed count. A missing
or damaged observation field can therefore prevent inspection without
blocking native recovery of an otherwise valid request.

The previous local request depends only on the current start within
that branch. The inspector retains one result, including an empty
result, for the validated start and database version. A request detail,
a comparison and a single field on the preceding prompt or tools all
use that result. The inherited predecessor still belongs to the
frozen parent cut. It never enters the local slot.

The first visible completion or failure has its own journal sequence.
The inspector seeks it by the verified request ID and event kind.
The [Trace event reader](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation_trace.rs)
checks its digest, scope and position. The normalized fields share the
request's lifetime. An earlier cut sees no terminal. A lookup before
completion cannot make the request look unfinished at a later cut.
A local write or another connection's commit retires the layouts,
predecessor and prefix proof together. There is no timer or second
invalidation path. See the [fragment measurements](history-reads.md#why-the-full-request-needed-another-fix)
for the cost of repeated metadata reads.

## Which work a read performs

- The timeline uses committed request summaries. For the request preview,
  the inspector resolves up to 32 inputs, the maximum number of nodes
  its JSON preview can visit. It reports the total for pagination.
  Message reads resolve the selected ordinals. Field reads address
  the same frozen values as a full read, including nested paths,
  UTF-8 offsets and message occurrence numbers.
- For a literal selection, the reader checks the stored digest and scans
  the array to count entries. It decodes only the selected entries. For
  a range, it checks the proof against the frozen boundary. A second
  window can address the ledger directly if every position in the
  verified prefix corresponds to one input. A gap such as an aborted
  answer prevents that shortcut. The first request after compaction
  can need the full manifest to count the messages kept in the summary.
- On a complete read, the inspector builds one searchable preview.
  If there are more than 32 inputs it also writes the full JSON to an
  anonymous temporary file, using the same serializer as the audit.
  Every subsequent fragment reads its byte range. This avoids the
  five-second index construction deadline on the rest of the archive.
  It needs temporary space proportional to one open detail. A reader
  that runs out of space can still request individual messages.
- Editing and Fork preserve usage. The occupancy formula needs the full
  model name, context window, system prompt and tool sizes. The display
  summary can omit a long model name. We use checked request metadata
  and validate stored inputs. Consecutive plain cuts share prefix work
  inside one transaction. A nested Fork shares history only if the
  intermediate record still matches the creation record, the boundary
  is identical and it has no entries or documents of its own. Other
  branches use the ordinary lineage reader.
- Historical model reconstruction now resolves the request identity
  and its frozen bytes in one store transaction. It still checks source
  identity and content, the selected model input and its associations.
  No recovery path uses a rendered preview to make a model call.

## Slow edits and Forks

The Web client normally stops waiting after 30 seconds. A copy may still
commit after that deadline. The shared method policy now lets
`thread/fork` and `session/branch` wait for a result while the connection
stays open. A hung server can therefore leave the call pending until
disconnection. Request capacity, session checks and lost-reply handling
still apply. The [Web test](../../../web-console/test/request-lifetime.test.ts)
holds each request for two minutes of virtual time, drops the socket and
checks for one uncertain outcome and one submission.

## What the models cover

We ran the paired checks for 13 models, including the ones below. TLC explored each configured state space. Lean checked the stated theorems over abstract data. The linked tests exercise the Rust and browser behavior outside those assumptions. The checks do not prove SQLite behavior, byte-level equivalence or latency.

### History and edits

[SessionLineage](../../../.agents/skills/verify-session-lineage/model) assumes a resolved cut before or after the second of three messages. TLC checks `ExactPrefix`, `AtomicPublication`, `ReadableArtifacts`, and `NoInheritedAuthority`. Lean's `frozen_prefix` shows that mapping a retained list prefix ignores later appends for any fixed copy function.

- [Fork reads](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/forks.rs) must enforce every ancestor cut. [History tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/history/tests.rs) cover concurrent appends to a captured scope and sibling exclusion in a nested Fork. The model assumes stable source records.
- [lineage_cut](../../../src/local_runtime/session/lineage.rs) resolves the message and side. [The retry test](../../../src/local_runtime/session/tests/lineage_cuts.rs) excludes the selected input and later suffix. [The browser test](../../../web-console/test/e2e/user-message-versions.spec.ts) checks the prompts sent to the provider and revisits the original version.

### Checkpoints and recovery

[Summary](../../../.agents/skills/verify-request-input/model/Summary.tla) checks `Frozen`, `Complete`, `Authorized`, and `TailPreserved` with two fragments and one possible concurrent tail. [Lean's coverage](../../../.agents/skills/verify-request-input/model/Summary.lean) concerns a split body. [RequestInput](../../../.agents/skills/verify-request-input/model) checks `FrozenOccurrences` and `SoundPrefix` across up to three starts. Lean's `append_sound` and `replay_complete` assume deterministic normalization of frozen keys. [SQLite input selection](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/request/input.rs) must establish the exact prefix. [Cold reopen tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/request/input_relation_tests.rs) compare the restored snapshot and check that the appended tail appears once.

[FinalSettlement](../../../.agents/skills/verify-rustx-durable/model) checks `CommittedBoundaryPersists` and `TerminalUniqueness`. Lean checks `committed_boundary_survives`. [RecoveryComposition](../../../.agents/skills/verify-recovery-composition/model) checks `CleanupAfterSync`. Its `duplicate_replay` theorem covers repeating one reopen, confirmation, or cleanup event on a keyed plan. [Runtime recovery](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/recovery.rs) also handles tool results. [Recovery tests](../../../tests/durable/recovery.rs) exercise both sides of terminal publication and preserve a known foreground result without replay.

[AgentLoop](../../../.agents/skills/verify-agent-loop/model) checks
`DispatchHasStart`, `OrderedToolResults` and `OneTerminal`. Its
`recovery_limits` theorem bounds retries.
[ExecutionOwnership](../../../.agents/skills/verify-execution-ownership/model)
checks `Custody` and `SiblingIsolation`. Lean's `isolation` theorem
requires the correct owner and epoch. These rules explain why attach
must still join the runtime owner and reconcile in-flight work. They
do not establish filesystem durability or exactly-once delivery by a
remote provider.

### Trace reads and invalidation

`RequestInput.ColdIndependent` rules out claiming warm reuse after reopen. The models leave byte offsets, cache identity, and SQLite invalidation to the implementation.

- [RequestRead](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation_request/frozen_read.rs) selects fields and ranges. [Trace tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation_request/input_tests.rs) compare windows against the complete request at the original ordinals.
- [TraceReader](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/schema.rs) owns file reuse. The same tests check overlapping ranges share one complete reconstruction, a write forces another reconstruction, and catalog damage fails the read. They also cover file replacement at the same cut and compare warm and fresh access after a permission change.
- The same suite crosses an installed checkpoint and its suffix on a cold read. It also checks a skipped aborted answer and reads a tool field by ordinal before and after full inspection. The value, collections and truncation flag must agree.
- The [initialization tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/canonical/tests/initialization_state.rs) exercise complete and partial ancestor seeds, duplicate positions and a missing final ordinal outside the requested page. An index count alone would miss the last case.

### What the browser tests establish

[SessionLifecycle](../../../.agents/skills/verify-session-lifecycle/model)
models catalog visibility, frozen export and deletion. The Lean proof
conserves the frozen workset across cleanup. [WebProjection](../../../.agents/skills/verify-request-input/model/WebProjection.lean)
proves queue, paging and receipt properties under its adoption model.
Neither model simulates the WebSocket or the browser's Open transaction.
[Real lifecycle actors](../../../web-console/test/history-observation.test.ts)
exercise delayed replies, selection changes, reconnect and approval
status arriving in either order. [Draft tests](../../../web-console/test/cold-session-navigation.test.tsx)
switch branches with an unsent draft, a refusal or a lost reply. They
check which branch retains the text and files and count uploads and sends.
The [model tests](../../../web-console/test/conversation-residency.test.tsx)
hold a model change during attachment. Confirmation allows one send.
Rejection leaves the text in place.

A replacement model selection can fail while the Session is opening.
The [client](../../../web-console/src/client/model-selection.ts) keeps
the latest rejected model and profile until a current, available
configuration confirms them. Acknowledgement alone cannot release a
pending send. Refresh registers the in-flight read before notifying
listeners. An overlapping refresh can supersede the response and
request another checkpoint without launching a second reader.
The [cold selection tests](../../../web-console/test/cold-model.test.ts)
exercise both publication boundaries. The [menu tests](../../../web-console/test/agent.test.tsx)
also cover a deferred configuration and a rejected retry. Restoration
never replays the original selection or the user's message.

The [navigation tests](../../../web-console/test/reading-navigation.test.ts)
deliver an older page after a jump or a return to the latest message.
The [status test](../../../web-console/test/agent-status.test.tsx) checks
the annotation at its message before and after a jump.
The [editor test](../../../web-console/test/commands.test.tsx)
counts branch and send calls and inspects the content sent to the child.
The [store tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/recovery_frontier/tests.rs)
cover independent compaction, pending input, missing tool results and a
damaged journal anchor. These are implementation checks.
