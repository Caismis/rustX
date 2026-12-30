# Foreground Workflow run projection (WF-06)

Live WorkflowRun/WorkflowRuntime owns execution. Its process-local
WorkflowReadModel commits bounded native read records directly at execution
boundaries. No Event Journal entry is input to this read model. The journal
continues to own evidence/history and durable workspace recovery facts.
RuntimeClientProjection owns external projection, cursor allocation, replay,
and subscriptions. TUI owns formatting, expansion, focus and navigation only.

## Identity and state

Each Run records the workflow ID, the digest of the admitted program and
the resource revision. Its Run ID combines the conversation, typed origin
and native invocation ordinal. Direct calls carry the attempt and tool
occurrence. A script child carries the attempt, parent occurrence and child
sequence. Scheduled work carries its durable start ID.

Web and TUI match each script child to its parent message and block. Two
calls keep separate panels even if the script returns an unrelated value
or throws after completion. Review, cancellation and deliveries use the
selected Run ID. Replacing a definition affects future runs.

Instances contain concrete block paths and invocation vectors; Loop iterations
append a fresh one-based component. Concurrent siblings have distinct native
node identities. There is no authoritative current-node slot. All eight node kinds and
block instances share the same executor boundaries. A node row is appended only
after its native cancellation/budget admission succeeds. Unselected successors
and nodes cancelled before admission have no row. The instance vector retains
native start order across blocks, concurrent siblings and concrete Loop iterations;
later wait/terminal updates do not move rows. The WebUI presents node rows in
that order rather than regrouping them by definition block. Nested rows retain
their block path and invocation identity. The visible node count counts retained
admitted nodes, while step, Agent and Model Call budget consumption remain
separate measures.

Node waits distinguish Tool, Agent, Model, capacity, Questionnaire,
Approval, Review and settlement. Native ToolInvocationId and child references
preserve owner correlation. Interaction references are correlated from the
existing native coordinator projection under the client lock. The root HITL
queue is the only response surface. Child inspection remains read-only. Admitted
Agent nodes with a retained child identity remain navigable after success,
failure, or cancellation, including when first opened after settlement or reopened
from the list. Publication abandonment projects inspection as unavailable for
live work and uses retained history; it does not claim successful settlement or
clear the native durability/physical-containment obligations.

The WebUI header lists these finite Workflow children alongside ordinary Agent
entries, without inserting them into the durable Agent roster. Membership comes
from retained native Agent-node activation identities, never from the cache of
opened inspection views. The header and Workflow panel share one hydration of
the root Workflow cut, including nodes beyond its finite display header. Opening,
closing or reopening an inspector does not add or remove catalog members.
Repeated loop nodes count distinct child activations; duplicate references count
once. Waiting, failure and cancellation use the native node state. Each catalog
row names its Workflow and explicitly identifies its read-only record. A partial
or retired native cut produces a lower-bound count with an explanatory notice;
an empty retained set is not presented as proof that no children ran. Selecting
a row resolves its exact native child header on demand. It does not prefetch all
child conversations, create durable Agent owners or admit follow-up controls.

Each admitted Model visit may retain its bounded `auxiliary_call_id`, linking
the exact node instance to the existing Call/Request audit. This association
contains no prompt, credentials, generated output or child Agent control.
Entering admission wait and reserving a Model Call each emit a bounded native
`WorkflowNodeWaiting` audit fact through the existing journal publication
boundary. A held provider response therefore leaves `Waiting(Model)` and its
CallId visible in confirmed client cuts; a fourth branch exposes its admission
wait while the three earlier providers remain held. Repeated admission wakes
do not emit duplicate wait facts. Failed observability appends withhold their
source revisions until later confirmed Workflow progress, preserving the
publication frontier. A reserved CallId does not claim Auxiliary dispatch or
settlement.

Execution completed is not a business acceptance. Structured check `passed`
facts, Review decisions and Loop satisfied/exhausted exits are shown separately.
Full Workflow-local values and arguments are not copied into the read model.
The canonical outer ToolResult is exactly the declared business result. Runs
carry no Candidate or handoff fields: Workflow Agents and Tools act in the
shared Session workspace, and a check or Review row reports an observation, not
certification of current files.

## Synchronization

WorkflowRevision, EventJournalSequence and RuntimeClientCursor are independent
domains. No conversion or ordering comparison crosses those domains.

Each native read mutation installs a new WorkflowRevision and a complete bounded
cut under a leaf mutex. It releases that mutex before sending a coalescing watch
wakeup. No callbacks into other execution owners or client locks occur there.
The watch carries no execution data; execution never waits for a subscriber.

Every Runtime Client host lock acquisition drains ordinary native observations,
then reads the retained native cuts after its last WorkflowRevision. It folds
each cut, allocates its own cursor and publishes WorkflowsUpdated while still
holding the client lock. Snapshot copying and cursor return use this same lock.
After reading cuts it drains ordinary observations again: the coordinator
publishes settlement before returning to a Workflow human waiter. Correlation
only annotates an already-native matching wait, using the exact run, block,
node and visit; it cannot turn a settled row back into a pending interaction.
Thus a native mutation concurrent with a prepared cut is either in that cut or
in a later retained cut. The watch is subscribed before the worker waits; a
notification concurrent with folding remains observable to its next changed
call. Requests also read native cuts directly without depending on worker timing.

If the first available native revision skips revisions, the client installs the
authoritative cut and invalidates older replay cursors. Consumers receive
resync_required and obtain a fresh snapshot. Expiration of the external replay
ring has the same explicit repair behavior. Neither case consults journal
absence. WorkflowsUpdated is a complete replacement: event folding and snapshot
replacement converge without a client-side Workflow interpreter.

## Bounds and lifetime

| Dimension | Limit |
| --- | --- |
| Retained run records (active and retired combined) | 8 |
| Concrete rows per run | 512 |
| Settled rows per run | 128 |
| Serialized run record | 256 KiB |
| Native coherent cuts | 128 and 8 MiB, whichever is reached first |
| Runtime Client replay | configured event count (default 4096); Workflow payloads additionally capped at 16 MiB |
| Program block nesting | existing maximum 8 |

Finished rows retire first, then other rows if necessary to
honor byte/count bounds. omitted_instances records omissions explicitly. Old
terminal run records retire before active records; omitted_runs records run
omissions. Records contain no WorkflowRun, future, waiter, cancellation token,
filesystem lease, child history, environment, or value map. Native cuts expire
independently of the currently retained run records. An overlarge identity
record is omitted rather than publishing an ambiguous truncated identity.

## Cancellation and reconnect

### Historical identity outlives detailed retention

A still-visible canonical Workflow ToolCall must never become an ordinary Tool
card just because its native detailed run was retired. The native outer Tool
executor therefore attaches `ToolExecutionResult.workflow`: configured Workflow
ID and immutable admitted program digest. This is typed runtime metadata, not
tool-owned content, and is excluded from the model-facing result projection.
Runtime Client carries it with the existing canonical result/foreground
settlement; it does not reconstruct it from journal events or catalog names.

The full native run view wins when available. Otherwise the card identifies a
Workflow invocation and explicitly displays “Historical Workflow details
unavailable (retired or process reopened)”. This says nothing about execution
success, business acceptance or control rights.

There is no tombstone registry. The additional identity is at most 192 serialized
bytes (64-byte configured ID and 64-character digest), exactly one per existing
outer result. Additional projected storage is bounded by 192 times the number
of Tool results on the current canonical/foreground surface; removal of a result
removes its metadata too. No independent history, eviction queue or executable
owner survives. Native detail retention remains eight runs with terminal-first
eviction. All ordinary results have no Workflow identity metadata.

Detailed retirement is a process-local retention decision. Process reopen loses
all live run details but may retain legitimately committed outer-result identity.
Neither restores execution or waiters. Client replay expiration instead requires
a fresh snapshot of the current surface, including these existing result facts.
Event Journal evidence remains separate and is never replayed to recover details.

The real stdio regression executes nine native terminal Workflow calls, asserts
eight retained runs and one omitted run, keeps the oldest canonical call visible,
and renders it through production reduction/correlation/Tool-card code. It checks
explicit unavailability versus an otherwise identical ordinary card, reconnect
and process reopen, unchanged canonical history and exact provider request count.
Provider gates separate the nine invocations with snapshot cuts, independently
of OS scheduling and replay throughput. There are exactly ten scripted provider
requests; inspecting or reopening adds none.

### Execution cancellation

The Run clock starts after outer approval for a foreground invocation
and at the native claim for scheduled work. The earlier of the workflow
and ancestor deadlines limits the Run. Parallel branches share that clock.
A Review can take its local timeout route only while the Run is live.
Expiry and foreground cancellation signal the existing execution owners.
A read-only observer publishes draining when cancellation is seen,
then awaits the same execution future. Node and iteration frontiers still use
the original cancellation/budget admission checks. Local native owners drain;
terminal cancellation is published only after actual Workflow settlement.
Repeated cancellation intent does not publish another draining transition.
Cancellation does not roll back completed workspace effects.

Live detach/reconnect/resync reads the same process-owned records and pending
coordinator references. It admits no work or human requests. Fresh process
composition creates an empty Workflow read model. Durable inspection can show
existing committed evidence/resource recovery outcomes, but never rebuilds
Workflow ownership, continuations, waiters, or cancellation controls. New
attempt/invocation identities reject stale old-run observations and references.

Runtime Client protocol 22 adds required snapshot workflows and the
workflows_updated replacement event. Rust, TypeScript, negotiation tests and
the connection event allow-list change together; protocol 21 is rejected.

## Regression boundaries

The native read-model tests gate a prepared snapshot before cancellation or
node completion and fold it only after the concurrent native commit. The
subsequent cut must remain observable after the returned client cursor.
`workflow_skipped_revision_requires_resync_and_snapshot_repairs` exercises the
complementary expired-cut path; `native_observation_lag_does_not_change_loop_requests_or_outcome`
runs 100 real native check iterations without consuming observations and
checks exact starts, exhaustion, truncation and canonical isolation.

The concurrent child tests now assert simultaneous concrete child rows
and observe draining before releasing staged child cancellation settlement.
The nested Loop and Review tests inspect native concrete iterations and the
recorded Review decision. Separate identity
tests reject old runs, blocks, iterations and visits; a coordinator projection
test rejects a queued old Review against a settled native row.

Rust and TypeScript share `tests/fixtures/runtime-client/workflow-v22.json`.
The TUI projection tests prove replacement/snapshot convergence, pure rendering,
concurrent waits, nested layout, orphan visibility after truncation, historical
acceptance and honest cancellation/exhaustion text. One real stdio integration
test covers native execution through correlation/rendering, live reconnect,
and reopening the same durable Session in a fresh process without new requests
or restored Workflow ownership. Existing child-inspector and root HITL suites
remain the response-routing and inspection-isolation contracts.


## Authoring views and execution facts

The [visual authoring scene](workflow-visual-editor.md) projects synthetic Start
anchors, private branch lanes and Markdown notes beside native nodes. These view
IDs, collapse state and authored positions never become execution events or run
nodes. The run projection continues to consume the existing native lifecycle and
value owners; saving or organizing a file does not start a run or alter a frozen
admitted program. A Return shown inside a container completes only its owning
Block, and Loop exhaustion retains its existing ordinary exit meaning.

Historical and live read-only run inspection retrieves the run's frozen
`WorkflowRunDefinitionSnapshot` via authorized `conversation/workflowRunSnapshotHeader|Chunk`
or cold `session/workflowRunSnapshotHeader|Chunk` RPCs (keyed by exact `WorkflowRunId`
and validated against the caller's authorized branch and Journal prefix), preserving the admitted
`editor` layout (`has_source_presentation`) even after layout-only or structural edits
on disk and returning `null` without live synthesis when unavailable or deleted.


## Inspecting an admitted run

Chat execution rows, Workflow headers and Trajectory roots/nodes open the same
readonly canvas. Run identity, qualified definition path, Block invocation path
and concrete visit remain separate. Executable Start IDs need not be `start`.
Containers use the existing expanded scene projection, so nested visits select
and locate their owning definition without collapsing repeated executions into
one mutable current-node marker.

Chat resolves the run's native trace root with indexed
`session/traceLocateWorkflow` or `agent/traceLocateWorkflow`; Trajectory supplies
its already authorized root and immutable cut, resolving typed `(run_id, workflow_id)`
for `WorkflowStarted`-only roots (even when `workflow.nodes` is empty and display
`native_id` is omitted) from native `TraceInspectionContent::Workflow` in
`trace.records.<seq>.detail` without falling back to `nodes[0]`. The initial
graph reads at most two 32-header pages; additional headers require explicit
paging, except that when the currently selected `WorkflowNodeInstance` is beyond
that prefix (including across cut advancements or in historical/child-activation
scopes), `conversation/workflowTraceNode` or cold `session/workflowTraceNode`
resolves only that exact visit header via indexed lookup. Input/Output
uses the original-body reader shared with Trajectory only when a tab is opened;
omitted, unrecorded, inaccessible and expired data stay distinct. Native child
references remain navigation metadata and confer no additional authority.

A matching current native run and exact instance may enrich an unsettled trace
header. An old cut, incomplete record, lost owner or settled run cannot claim
Running/Waiting merely because it once recorded a wait. Settled outcomes and
exact selected visits survive ordinary publications. A new cut replaces its
headers and reader coherently while the immutable graph stays mounted, never
reusing an old-cut selected header and fencing held lookup successes and errors
across conversation, activation, cut, visit, reader and dialog lifetime.

The canvas preserves persisted source coordinates. When these are absent it
uses deterministic cached layout derived from this snapshot, identified as
arranged for display. It has no mutable editor document, save/reconciliation
port, execution action or persisted authoring viewport. Opening, paging, closing
and live updates leave drafts, invalid field text, undo/redo and conflicts with
the editor that owns them. Conversation/attachment/activation retirement fences
late results, releases view resources and never restores an obsolete opener.
