# Runtime Invariants

## Native resource and notification ownership (#560)

- Companion executables resolve beside the running executable; no Cargo
  build-directory inference supplies production execution authority.
- Python guards are runtime-owned embedded bytes, or an explicitly provisioned
  executable sibling validated against those bytes. Failure to acquire a valid
  guard fails Python lookup closed.
- App Server command admission releases its State mutex before watch publication;
  observers release watch borrows before acquiring State. Notification hints do
  not replace exact command identity or physical process settlement.

## Agent Plugin packages

- Resolution chooses one whole package per binding. A disabled, invalid or
  unavailable winner still shadows its lower scopes. Runtime Skill and MCP
  identities carry the winning package provenance.
- A warm version check reads manifest and revision evidence. Retaining an
  existing exact Client package skips asset traversal and transfer. Force
  refresh changes package identity even when the version string matches.
- Prepared components use the descriptor of the retained bytes. Package
  leases follow frozen capabilities through execution and settlement, including
  delegated work. Replacing the source cannot redirect an admitted call.
- MCP selection, permission and dispatch use the registration and raw tool
  name. The model-visible alias is allocated from the assembled catalog.
- Saved intent, stale inventory and a successful write receipt are distinct
  from proof of adoption by the current Session and Client.

## Bound Session resources

- The Workspace definition wins a same-name MCP or valid Skill override.
  The Server keeps Host secrets out of Workspace service credentials.
- A Workspace HTTP connection uses a permitted dial address on every hop.
  Client environment values are scoped to the explicitly granted service,
  destination origin and variable.
- Native file tools resolve paths in the Client filesystem and deny writes
  to the official User Skill collection. Stdio starts and settles on that
  same Client. A lost mutation receipt retains its unknown outcome.

## Environment service ownership (#533)

1. Every authenticated, initialized ordinary client has equal command/file/management API eligibility; common native source, OS, state, secret and capacity restrictions remain effective.
2. Independent process IDs and watch IDs route only within their creating connection. Disconnect cancels independent processes and retires watches; accepted Agent work remains server-owned.
3. Native process-tree settlement and ordered output acceptance precede final command response and capacity release. Cancellation receipts do not prove physical settlement, and lost responses never restart a command.
4. Filesystem operations retain granted root/source identity and descriptor authority through physical work. Atomic single-file publication has an explicit revision/commit boundary; partial tree operations and unknown post-commit outcomes require rereads.
5. Watch notifications are bounded hints, with exact incarnation retirement and explicit reread requirements. Configuration remains owned by native revisions, source authority and safe automatic application; admitted Attempts retain their frozen context.
6. Provider/App Server secrets are not implicitly inherited by commands or read back through management projections. See [the complete contract](app-server/environment-services.md).

## Session-bound User Skill ownership

The Host standing User root owns Skill definitions. Each admitted Client
receives a complete package at a readable location before the bound catalog
publishes it. The copy can be skipped when the binding proves it shares the
package's filesystem objects or when the Client's existing instruction digest
matches. A changed instruction publishes a whole replacement package. Discarding
a Client releases its staging area and leases and preserves the standing User root.

Workspace fingerprints are hints. A changed sample requests exact resource
observation. The first sample establishes a baseline, and a failed sample
preserves it.

## Bounded conversation observation (Issue #467, RFC v3)

Conversation observation is bounded by encoded transport bytes, incremental by
the Runtime Client cursor, recoverable from authoritative state, and independent
of Agent execution lifetime. These requirements apply to Root and Child reads,
both physical transports, internal Unix inspection, WebUI and TUI.

| Invariant | Required boundary |
| --- | --- |
| INV-01 | Disconnect, observation cancellation, registration replacement and recovery change observation ownership only. Agent Loop, Tool and terminal settlement owners retain execution authority. |
| INV-02 | Every complete JSON-RPC record fits 1,048,576 encoded UTF-8 bytes. A capped writer checks the actual envelope and escaped payload without first allocating an unbounded record. |
| INV-03 | String or safe Integer Request IDs fit 256 serialized bytes and are validated before method, capacity, connection or domain admission, including typed requests and cancellation targets. |
| INV-04 | Committed connection resources have finite identity receipts and exact same-connection reconciliation. Response loss never makes a Root attachment unresolvable. |
| INV-05 | Folding consecutive complete transitions from Checkpoint(C) converges to Checkpoint(D), retaining native identities, revisions, cuts, frontiers, interaction authority and commit/settlement facts. |
| INV-06 | Runtime Client Projection alone constructs bounded display transitions and assigns one native cursor per complete transition. Transport batching never redefines an event or splits an already published cursor. |
| INV-07 | Final registration/publication validation, bounded candidate selection, one non-suspending physical acceptance attempt and finite acceptance-state commit share one synchronization boundary. |
| INV-08 | Applied Cursor advances after complete parsing and successful contiguous fold. TransportAccepted and consumed/projected cursors cannot substitute for it. |
| INV-09 | Model Inline, Checkpoint and ContentRead expose only the existing durably staged, release-authorized Publication frontier. Reads never flush, stage, release or execute. |
| INV-10 | A ContentRef binds exact source identity, representation, version, revision and readable frontier. Replacement never redirects it to another source. |
| INV-11 | Display bounds defer materialization; canonical history and durable Publication Audit bytes retain their native order, identities and content. |
| INV-12 | CanonicalMessageBlock, DurableTranscriptAudit and LivePublicationPrefix remain distinct. Provisional output, assembled proposals, canonical commitment, Audit and execution settlement remain separate facts. |
| INV-13 | Unavailable, reconnecting, recovering and DurableOnly observation states do not invent Completed, Failed or Cancelled execution outcomes. |
| INV-14 | Replay, queues, encoded candidates, observation waits, inspection connections, listeners, source worksets and residual physical work have finite bounds and owned release paths. Logical cancellation cannot release a physically occupied permit. |
| INV-15 | Bounded response substitution retains its original Delivery Access publication owner and precedence. Content authorization remains with the native durable/publication source. |
| INV-16 | Large items retain finite descriptors and advancing byte/page continuations. A bounded authoritative checkpoint can recover an oversized transition without resyncing indefinitely on the same object. |
| INV-17 | Observation repair never repeats a model request, Tool execution, Child activation or uncertain non-idempotent mutation. |

Admission associations are connection-local and live through response disposition;
exact tokens fence delayed cleanup. They are not durable idempotency records (B1,
N1). Root registration follows PendingReceipt → Following → RecoveryRequired →
Retired. Replacement before physical acceptance discards stale notifications;
acceptance before replacement stands. Pending accepts no bytes. Stdio completes
the same record and delimiter after its first positive write; tungstenite Frame
handoff is WebSocket acceptance and later Flush is not another acceptance (B2,
N2).

Checkpoint descriptors are frozen under Projection synchronization, materialized
off-lock at the same native cut, then validated within two attempts and one shared
five-second deadline. Loaded bytes are caches. Native field/page ordinals, positive
settlement heads and publication frontiers remain authority despite cache eviction
(C1, N3). A prepared metadata array can be shared by complete transitions and
checkpoints. The arrays describe ordered immutable content. Each issued cut
retains its own authority, source validation and replay admission, even when
two publications share the same arrays. Clipping and enrichment that change
the content detach before mutation. Published events are immutable and shared by
the replay window and its consumers. The window retains a contiguous suffix of
published cursors, allowing direct slot lookup. Each subscriber still advances
its own cursor and must recover when its next position has been evicted.

Native Journal readiness and direct-publication provenance index existing
source facts; they create no second journal, client ACK registry or execution owner.
Within a connection epoch, readiness retains only pending Journal and transcript
positions. Releasing a native batch deletes its pending positions and unions its
exact direct Journal runs in the same TEMP transaction. Direct ranges are
disjoint and coalesced. A native deletion removes its position from the range;
rollback restores the original range and holes. Independent opens start at the
committed baseline with no direct claims. The publisher wakes readers only after
the complete release commits.

A successful manual compaction command returns its own native
`ManualCompactionOutcome`: generation, checkpoint identity, activation identity,
before-token measurement and after-token estimate. Published `latest_compaction`
is presentation state, not the command receipt. A delayed response retains its
original outcome even after another valid compaction commits; unavailable
observation or response delivery never authorizes repeating semantic work.

Replay eviction is recoverable only while the authoritative observation source
is serviceable. Source failure produces typed unavailability, fences ordinary
registration delivery and preserves the client Applied Cursor. A retained valid
historical cut does not prove source repair. Explicit checkpoint recovery may
request one coalesced read on the existing Projection worker, within the shared
checkpoint deadline; only a successful installation at the current native fence
restores serviceability. Failed reads stop without a resync or background retry
loop. Root and Child recovery never replays semantic work.

Composition shutdown proves physical termination after semantic settlement:
close presentation reads, join the Projection worker and its outstanding Store
read, then release composition and external leases. A cancelled shutdown waiter
leaves the original JoinHandle in its owning slot for the next waiter. Dropping a
visible composition variable or completing semantic runtime shutdown alone does
not prove filesystem-lock release. Immediate recomposition requires the prior
physical owners to have terminated; storage exclusion is never weakened.

Inspection listener stop permanently retires its exact endpoint registrations
before closing socket readiness. Initialization and retirement share the endpoint
identity lock; native detach and subscription admission share the Projection lock.
An already admitted pure Observe wait is woken, while Source reads retain their
connection tasks until physical completion. Cancellation of a shutdown waiter
retains the original listener handle. Connection or listener join failure stays
explicit after surviving work drains; it never becomes successful release proof.

ContentRead returns at most 65,536 decoded bytes and performs bounded physical
range work. Server validation of a returned reference covers ownership, source,
version, representation, revision, frontier and checked offsets. RawJsonUtf8 retains
original bytes; CanonicalJsonV1 requires deterministic native structural encoding;
Utf8Text chunks may split code points and BinaryBytes never aliases another source.
Canonical binary indexing freezes SHA-256 evidence for each 65,536-byte artifact
segment. A binary range verifies at most two complete segments and returns slices
of those same verified buffers. Same-length external modification fails explicitly;
file length and native one-shot writer exclusion alone are not integrity evidence.
Native Artifact finish publishes its integrity seal under exclusive reservation
ownership, independently of optional display indexing. Lineage copies verify the
source seal against the same buffers written to the destination. Destination
rehashing cannot legitimize corrupted source bytes; missing or invalid evidence
fails before catalog publication and prepared allocations are cleaned up.
Replay can fold an expired Live reference without retrieving it (B3, C2, N4).

Child observation has one admitted wait per exact (Target, AgentId), cancellation
ownership and capacity installed before first poll, and one absolute fifteen-second
deadline through routing, connect, initialize, checkpoint, replay and fallback.
Its own Projection owns Live events; DurableOnly grants retained reads without a
followable stream. The Parent owns no complete Child mirror. Finished listener
tasks are reaped, and every residual physical operation retains capacity until
termination (C3–C4, N5). See [the public contract](app-server-protocol.md#bounded-observation-and-acceptance)
and [the read boundaries](conversation-reading.md).

Preview tabs are browser presentation metadata, never native file authority.
An occurrence and its active lease must both be current before bytes or derived
content can publish. Closing, hiding or replacing their scope retires the lease;
reopening the same exact source cannot adopt the old occurrence's completion.
At most two mounted geometry bodies, including parked bodies, own geometry
resources. Parking retains the same admitted model and canvas; actual body
retirement releases its Worker and renderer resources. Other inactive tabs own
no workers or URLs. Versioned payloads may remain in the shared eight-entry /
64 MiB inactive cache; reactivation reauthorizes and checks freshness before
exposure. Close, scope/permission retirement, version change and eviction purge
incompatible bytes. Refresh remains enabled during reading and records the latest
intent immediately; its successor cannot start until the old physical read ends.
Automatic refresh uses exact target observations and authorized version probes,
never periodic polling or next-page-only detection. Host/native observation
admission remains bounded at 32 targets with physical teardown before reuse.
Office derivation remains one active Host operation shared by both preview entry points.
Cancellation removes waiting demand immediately but releases an admitted permit
only on proven physical settlement. In particular, the private native file-read
socket joins its canceled read before acknowledging clean close; unknown transport
settlement keeps admission unavailable. A private geometry preview operation
binds source identity, version and size, with at most two live source owners.
An idle connection or descriptor holds no physical-read permit. Every actual
open, page read and final validation shares the existing two-read bound. A
reused descriptor does not freeze external writes: descriptor metadata checks
and a final secure pathname check must succeed before complete source/model
publication. Streamed STL chunks have bounded backpressure, and EOF is sent to
the decoder only after final source validation. Cancellation retires all started
physical reads before acknowledging the operation's close. The public authority/protocol contract is
unchanged. See [preview workspace invariants](preview-workspace.md).

Native STEP admission checks the transfer result of each geometry root and
reachable assembly product. Shape declarations are combined per product for
this check. A result must contain topology. A surface declaration requires
faces in the result. Nonempty wire and point results can pass transfer without
producing triangles. A product with neither a shape declaration nor assembly
children may be metadata only. Every transferred face admitted to the preview
must triangulate. Product Host retires the temporary output and revalidates
source identity, version and workspace authority before acknowledging
successful settlement. See [geometry previews](geometry-previews.md#linux-workbench-native-step-preview-602).

A `present` delivery exists only in the typed `deliveries` of a successfully
committed canonical Tool-result message (#431/#454). Arguments, Tool output text,
generic JSON, prose and foreground settlements never become deliveries in any
client. Delivery metadata is not file authority: bytes and native locations cross ordinary App
Server APIs only after connection authentication and native operation checks.
The private Product Host lane separately owns its registered-root proof. No request field, client
name, coordinate, path or root list creates or widens it. A connection reaches only
its own attachments. Close, attachment detach, native retirement or mapping
change fence it at the next fence, and an admitted read releases its native permit
only on physical settlement. A client interprets a native location locally only on
a demonstrably shared filesystem; a remote server path is never a client path. See
[file delivery](file-delivery.md#delivery-access-for-app-server-clients).

Each delivery request has one owner, from registration under its exact request id to
its publication linearization point: the transport's acceptance of the response, once
every earlier record has been written. The writer decides the record and offers it in
one synchronous step, and settles only if the transport accepted. stdio's point is the
first non-blocking pipe write that takes bytes. WebSocket's is tungstenite's
synchronous `start_send`, under the stream lock the reader shares; no adapter slot
holds a frame before it (`SplitSink` is not used). tungstenite writes the frame to the
socket at once or, when the socket buffer is full, holds it as its one buffered
message. The step holds the request's state lock and the shared side of the host's
revocation order. `delivery/cancel` (only for that connection's own id) takes the
state lock. Every revocation of delivery authority (credential replacement or
removal, connection revocation and drain, close, attachment detach, Product Host
disconnect or replacement) runs in the order's exclusive side. Replacing or removing
the private Product Host credential is one transition: under that exclusive side
and the credential slot's mutex, the previous grant is dropped, cancelling every token
it minted, and the next is installed. Authentication, which takes only the slot's
mutex, sees one side of it, and concurrent rotations take one total order. So a cancellation or
revocation that completes before the acceptance prevents that response from
publishing bytes or a native path, including while the transport is backpressured.
One that overlaps the step waits for the acceptance and is ordered after it. Neither
lock spans a suspension or an I/O wait. The request still answers exactly once, with a
typed failure for the same id, after its native work physically settled. A response
published before cancellation or revocation stands and is never reported as
unpublished. The Product Host lane publishes through the same owner and order.
The connection has 50 finite request associations: 32 attachment lifecycle waits,
eight observation, six ordinary RPC, two Session metadata and two reserved controls. The TUI sends
`delivery/cancel` through the shared control lane in abort order; other lanes
cannot consume its positions. A refused cancellation ends the connection rather
than disappearing. In the TUI each `/files` interaction owns its
Save/Open: retiring it (Escape, overlay close or replacement, Session focus change,
snapshot replacement, disconnect, shutdown) cancels the native request and every
uncommitted local effect. A Save, the same on Linux and macOS, creates one staged
file beside the destination with `O_CREAT|O_EXCL` and mode `0600`, so no umask
sets a group or other mode bit on the staged or saved file. Mode bits are not effective
access: the user-chosen destination directory, including an ACL its new files inherit
(macOS), is trusted policy that Save neither strips nor rewrites. The handle that create returns
is its only ownership evidence, never a name, owner or file type. It writes and
syncs every byte through that handle and commits by one `link` of the staged name
to the exact typed destination, which never replaces an existing entry.
Cancellation counts only up to that link's dispatch. The staged file is created
through the destination's own spelling of its parent, so `..` after a symlink
resolves as for the destination. Save reports publication only when the
destination, observed after the link, names the device/inode of the file it
created. It reports refusal only when no link was dispatched: an entry already at
the destination, or a destination that cannot be inspected, is refused before any
link, so those refusals are definite. Every other dispatched link is uncertain, never
"unpublished", whatever its error and whether the destination is now absent or
foreign, because a network filesystem may answer a retransmission of a link it
performed (`EEXIST`, `ENOENT`, `EACCES`) and the parent's entries may change between
steps. Nothing removes the destination. Cleanup is one `unlink` of the staged
name, judged only by single observations taken after it, never by the publication's
earlier one. A count of 0, or a destination whose own `lstat` names the file with
count 1, is `removed`. A count of 2 or more, or the staged name or destination still
naming it with others, `remains`. Anything else is `unknown`. Both are reported as
residue, and an absent name is no proof of removal. The trust boundary is the
destination's parent. A process that may change its entries (including a macOS `delete`
right on the file) can substitute or remove the staged name
between steps, since neither platform links or conditionally removes by
descriptor. Save cannot prevent that, but never claims more than its handle
shows. "Saved" is a fact
about the commit, not a promise that the entry keeps its name. An Open commits when
the OS opener is spawned. It is best effort: its identity check does not bind the
file the opener later resolves. Each action records its committed effect itself,
and an outcome owed after retirement is reported once on the transient surface.
Externally derived names, paths, descriptions and errors never reach the terminal
unsanitized, and a delivered name becomes an editable destination only when it
renders as itself.

Pending Inbound owns accepted queue mutation (edit, remove, and queued-to-steer
promotion). `(ConversationId, InboundSequence, MessageId)` identifies one
occurrence, and its native revision is a compare-and-set precondition. Mutation
and canonical claim are ordered by the durable transaction. Pending items
remain in Pending Inbound without allocating a canonical transcript cursor
until adoption; queued-to-steer promotion reclassifies the pending row in place
without losing identity or revision authority, and derived display-header
failures cannot abort that native commit. Claim constructs its own answer
obligation and returns the exact committed rows in adoption order; execution
and observers never consume a selected payload after commit. Removal deletes
only the pending row (and any temporary display carrier) and never cancels
execution or edits canonical history. Lost responses are uncertain: clients
reread and never replay.
See [exact pending controls](app-server-protocol.md#exact-pending-inbound-controls-web-06).

`RuntimeClientProjection` exclusively owns externally visible Goal snapshot state
and its cursor: bootstrap includes Goal at the inactive runtime cut; every live
Goal change folds through the observation bridge and publishes a bounded
`goal_changed` event. Each such event follows a committed durable transition:
`GoalView` carries durable state only, so no snapshot or event can represent an
Active-but-inert Goal, and there is no activation-only form. Goal revision and
client cursor remain distinct. Goal journal facts are audit-only, atomically
committed with durable writes/admissions; state is never reconstructed from them.
Model creation uses the current Human request's consumable AgentExecution
authorization. Newer fresh Human inbound replaces it; ordinary steps and Runtime
input retain it; only a successful create consumes it. Completion never restores it.
Foreground Goal writes share the existing lifecycle commit guard with drain.


Goal mutations require an observed `GoalRef`; stale actions are rejected without
retry. Autonomous accounting and ordinary Pending Inbound acceptance commit in
one SQLite transaction. Durable `GoalPhase` is the one Goal lifecycle authority:
`Active` is authorization to continue when runtime admission becomes eligible,
and no process-local field can make it inert. Recovery restores the durable
phase; explicitly opening the runtime is what lets an Active Goal continue.
Runtime drain and a Goal-round durability failure never rewrite `Active` to
`Paused`. Explicit interruption of an autonomous Goal attempt durably commits
`Active -> Paused` before cancelling that exact attempt, and refunds no accepted
round. [Goal invariants](goal-extension.md) also define Human priority,
root-only scope, and the drain frontier.

Canonical `ProductRoot` is the sole authority for rustX-owned product storage
paths. Session, Conversation and child allocations are derived from that identity
before any private path is authored. Equivalent root aliases converge; symlinks
below the product root remain invalid private identities. Subagent IPC v28 carries
canonical product identity plus child Conversation identity and an incarnation
name, never a second absolute private runtime root. Inspection uses the same
identity-derived allocation. Embedded workspace managers may remain independent;
native workspace managers derive storage from their composed Conversation access.

## Session ownership and local lifecycle exclusion (Issue #254)

Session deletion cascades along durable ownership, never provenance. `/tree`
nodes belong to the same Session; `/fork` and `/clone` materialize independent
Sessions. Catalog membership and native typed child ownership commits establish
the finite target. Agents and Workflows share the Session's frozen workspace
binding and own no workspace resource, so deletion never removes, inspects or
blocks on project files. Each child still owns its Conversation/private runtime
state. Unproven activation physical settlement and unproven admission rollback
remain deletion barriers. Shared environments, capability resources, caches,
config, credentials and project files remain outside the target.

Canonical `ProductRoot` identity, `ProductController` admission and target
Conversation lifecycle access are separate. Preflight freezes ownership
transitions, derives native ownership, then locks only target Conversation
allocations exclusively in sorted identity order. A live unrelated Session and
its Runtime Client remain usable; actual target runtime/child/inspection/private
writer access blocks exclusivity. Ordinary activity does not hold the ownership
freeze. Guards release through drop or OS process death; aliases share identity.
ConversationStore exposes durable semantics only, with no local OS-lock capability.
Concrete SQLite internally guards ownership-sensitive event transactions.
The semantic revision hashes only target membership and owned allocations,
never raw catalog bytes or execution history.
Management reads never create missing stores or directories. See
[the ownership and storage contract](session-deletion-ownership.md) for the exact
lock order, acquisition/release points, participant lifetimes and regression map.


These invariants are architectural constraints. Implementations may change; these rules should change only through an explicit architecture decision.

## Configuration analysis and activation

Only User and Workspace `rustx.toml` are ordinary configuration authority.
Offline analysis reads current bound sources and validates native structure and
references without connecting MCP, preparing Python, resolving secrets, creating
Sessions or executing providers. Prospective facts cannot mutate a loaded runtime.
Root and named Agent profiles select capabilities; global policy owns execution.
See [the exact CFG3 overlay matrix](configuration.md#exact-overlay-matrix).


## Native invocation ownership

Source-qualified Tool selection belongs to the generic capability plane, and
trusted Leaf/Composite deadlines belong to immutable registration/admission metadata.
Physical executors own neither selection nor composite orchestration policy.
Cancellation propagation preserves the initiating native authority's typed cause;
the cause publication precedes its child signal, and later requests cannot relabel
it. An attempt's default reason is not evidence of user cancellation.

Ordinary native execution facts are observational: Journal failure cannot veto
execution or alter settled truth. Ask alone requires the durable interaction
transaction to pin the exact prepared subject before human publication/start.
The same concrete invocation cannot replace its approval subject. No such audit
creates an internal canonical ToolCall. OutcomeUnknown dominates deterministic
definition-key failure aggregation and cannot be rewritten by observer failure.

## Language

All repository content is written in English.

## Compatibility

Pre-1.0 development does not preserve compatibility with previous runtimes, legacy schemas, or flawed abstractions. Correctness and architectural clarity take precedence over compatibility.

## Core ownership

Native auxiliary capacity is acquired without waiting, process before
Conversation, and all partial reservations unwind on refusal. A short
process-wide critical section covers the complete composite reservation and
rollback, so competing Conversations cannot observe temporary exhaustion from
a reservation that will be refused locally. It contains no I/O or capacity
wait. Failed reservations emit no capacity change; native permit release
notifies only after every retained slot is available, avoiding self-waking
admission loops. Each process
has 32 total and 24 general Call slots; each Conversation has four total and
three general slots. Only native Compaction admission can use total capacity
without a general slot. Attribution strings grant no protected authority.
Every admitted Call also reserves its serialized required-write responsibility.
Native owners retain these resources through physical work and confirmation;
reply receivers and observers never own their release.

Each Call has at most three physical request starts. Technical retries retain
the same frozen semantic input, invocation, selected occurrences and captured
media; they never renew the original operation deadline. Retry-After is never
shortened: a required delay over 60 seconds or beyond the original deadline
declines retry. Failure observation precedes local stream teardown, and both
teardown and confirmed settlement consume the same absolute backoff. A fresh
RequestId, fold, guard, Timing and Usage accumulator belong to every request.
Unresolved local persistence forbids another dispatch. Observed Usage aggregates
once per RequestId while retaining missing metrics and remote uncertainty; a
successful last request cannot turn that subtotal into a complete remote bill.

An auxiliary required-write scope shares the existing ConnectionOwner and its
native manifest/append-certificate ownership. Cancellation wakes its connection
waiter and interrupts SQL only while that exact lease generation remains
active. A delayed signal cannot interrupt a successor Agent lease. Existing
settlement and confirmation use uncancelled Store authority. The Call's writer
owner retains the exact submitted intent, completion evidence and real thread
join; a lost reply cannot release its permits or establish noncommit.

One Compaction budget spans all input shrink, technical retry and carryover
re-entry, including repeated entry in one logical Agent step. A finite plan
permits at most 256 normal starts, plus twelve shared recovery actions and at
most three input shrinks. The original monotonic deadline is five minutes plus
30 seconds for each planned start after the first, capped at two hours. Its learned Summary input limit is retained across re-entry and
reduced atomically with its shrink count; carryover degradation cannot restore
the configured limit or charge again for the same reduction. A matching Store receipt confirms a start; only Store-proven
noncommit refunds it. Dropping a reservation preserves logical uncertainty
without retaining an execution permit. Capacity, deadline, supervision and
required-durability failures retain typed distinctions from rejected Summary
content.

The Summary operation owns that budget; every input replan obtains the same
accounting object. Its monotonic clock domain must match the native executor.
Checkpoint authorization checks the parent cancellation/close fence and
absolute deadline together, after native children have exited. A late
cancellation cannot rewrite an already-sealed model outcome, but can still
refuse the dependent checkpoint.

Automatic Title uses the exact first local ordinary Human and its retained
usable-text outcome; a preview, maximum timestamp, inherited message or later
Human cannot substitute for that identity. Source/capacity watches precede
authoritative reads. Only one current Call can bind a source. A confirmed
zero-request terminal releases only its own association; the first confirmed
request permanently consumes automatic eligibility and only that live Call may
use its remaining technical attempts. Restart never replays inference or output.
Title preserves the resolved invocation's generation budget and provider
parameters, with whole-generation safety bounds separate from the final label
limit of 120 characters / 480 UTF-8 bytes. Lifecycle Busy reserves no capacity
and waits for an actual boundary unlock; coalesced external capacity releases
cannot cause repeated source reads while that boundary remains occupied.
Title retains native business ownership through the separate Catalog commit.
Manual names and deletion win; an already-visible generated title survives a
committed-error response and publishes summary invalidation. Catalog publication
changes neither model revision nor latest-Human activity. Clone/Fork copy saved
labels independently of the historical cut and never copy execution or quota.

Native auxiliary acquisition and waits follow this graph:

- Admission: short durability state, nonblocking lifecycle admission, then
  nonblocking process/Conversation/write reservations, cancellation grant,
  parent Scope and registry publication. No SQL or provider wait occurs here.
- Ownership start: await the owned durability permission outside coordinator
  and registry locks; enqueue the retained exact intent under the cancellation
  grant; the dedicated writer acquires ConnectionOwner and runs SQLite.
  Request start allowance precedes that submission. Cancellation first wins
  without submitting; a confirmed start remains charged even without dispatch.
- Dispatch/success seal: the native owner thread enters lifecycle, short
  durability state, cancellation grant, parent Scope and Call state. No await
  or SQL splits the winning decision from its one-shot consumption.
- Settlement/confirmation: retained write responsibility enters ConnectionOwner
  directly, including after DurabilityFailed. Neither cancellation nor healthy
  admission can remove an existing obligation.
- Retirement: join the write/confirmation thread, join the owner thread,
  confirm obligations or retain the exact intent under proven-exited native
  failure, release permits/admission, retire the child, then deliver its result.
  The process provisions 32 retirement workers before any owner starts;
  together with at most 32 owners and 32 writers, auxiliary threads are bounded
  at 96. Receiver ownership ends before joining. One unexited owner retains
  its actual join and allocation without blocking another Conversation's
  retirement. Neither handoff nor a completion flag proves physical exit.
  After the actual joins and exact settlement, release every Call-owned Store
  reference before releasing admission or exposing retirement/completion. A
  parked retirement worker cannot keep a completed allocation locked.

Failure registration under the coordinator takes only DurabilityGate's short
state mutex. Coordinator idle probes treat a held lifecycle commit boundary as
busy instead of waiting for its writer. A pending winner refuses later work
while an earlier writer finishes. Permission exit commits/publishes that first winner exactly once,
without holding the gate mutex or a SQL lease during the native callback.
Inbound durable acceptance and model-selection persistence retain their own
nonblocking gate permission throughout the coordinator's decision, write and
publication. A failure requested by auxiliary cleanup waits for every earlier
ownership/coordinator permission to exit before publication, without blocking
the process reaper on coordinator SQL. The durable commit, not a preliminary
health read or the later response delivery, determines the order.
KnownNotCommitted describes transaction certainty, not Store health. A genuine
required storage failure reaches the native durability authority even when
RequestStarted rolls back, its budget allowance is refunded and Call-only
Failed settlement succeeds. The first required failure survives that cleanup.
Typed cancellation and benign start validation refusals do not poison health.
SQLite interruption identity survives every required-start SQL adapter,
including Historical resource-cut and projection-activation boundary checks,
shared Request Snapshot orphan/start-event probes and the Journal frontier
lookup; cancellation never masks an independent Storage error, even when
cancellation is observed before that failure is delivered to the owner.
An interrupted pre-COMMIT transaction with native SQLite auto-rollback is
known noncommit only when no subsequent SQL escaped that original transaction;
an uncertain COMMIT or rollback remains an obligation. Optional observation
writes may degrade only after successful savepoint rollback/release with the
original outer transaction still intact. Typed cancellation, an aborted outer
transaction or failed savepoint cleanup propagates immediately through every
nested optional writer and prevents further authoritative SQL. Savepoints
must never create a replacement outer transaction. Journal head, event/audit
rows, Canonical Ledger, Surface and transcript coordinates commit atomically;
rolled-back frontiers cannot be published as committed. SQLite interruption
retains its typed cause even through observation serialization writers.

General work cannot select protected capacity by supplying a purpose string.

A failed native drain may prove physical exit while retaining logical
durability uncertainty. The manager must still join projection owners and
release the old composition in that case, return the failure, and remove its
writer-absent registry entry so a later load can attempt exclusive recovery.
An unproven physical exit must retain isolation. Neither failure is promoted
to successful quiescence, and recovery never redispatches an old RequestId.

Attempt cancellation winning foreground Summary operation admission settles
that Agent Attempt as cancelled with its native reason. It emits neither
CompactionFailed nor AttemptFailed, including during provider-overflow recovery.
Independent asynchronous admission and cancellation belong to the matching
Session-scoped operation; they cannot cancel or reopen its triggering Attempt.
Capacity and lifecycle-boundary refusals both arbitrate under the cancellation
grant: completed cancellation cannot become Busy when Call slots are occupied
or another native commit holds the lifecycle boundary. Active, uncancelled
admission still returns Busy without waiting for capacity or the commit lock.

One auxiliary generation folds the same canonical ordering as Agent output.
It refuses tools and more than 4096 content blocks, discards validated native
continuation/reasoning state, and never modifies primary continuation or usage.
UsageUpdate replaces the prior cumulative snapshot. Missing final usage
retains the latest partial value; absence never becomes zero. Illegal tail
events cannot change trusted evidence. A local timeout, transport error or
cancellation does not assert provider termination or remote execution certainty.

A structured Auxiliary Call freezes exactly one caller-owned bounded schema,
output byte budget and effective capability before start. The sole capability
`json_schema_output` means API-enforced JSON Schema for the declared model,
protocol and endpoint. It never opts an ordinary text consumer into structured
output. Native capability selects native constraints; its absence selects a
trusted schema-specific prompt. Both share full-value parsing and local
`jsonschema` validation after physical settlement. Invalid JSON, extra text,
refusal, missing required properties, unexpected properties, incomplete output
and exceeded budgets cannot become a typed accepted result or business commit.
Native rejection never causes a prompt-mode retry. Technical retries retain
the exact prepared request, fingerprint, invocation and resource revision.
The admitted native Call worker prepares one provider body before CallStart.
Its ordinary retries share that body and the captured media. Every dispatch
still requires its own confirmed RequestStart and one-shot grant. Workflow
performs its bounded count-only validation before capacity admission.

Manual maintenance keeps an actual native task join. Reply waiter loss does
not release its native lifetime or lose the checked-out conversation. The
native-tail manager path releases its OperationLease immediately after native
admission/transfer and waits for the exact receipt outside that lease. The same
path owns Job and Agent terminal observations: Host request capacity remains
counted, while read-state-only waiters retain no Runtime, Store or allocation.
Short managed mutations keep their lease until completion, so unload joins them
before native shutdown without joining observers that need shutdown to finish.

The agent kernel owns agent execution semantics. Provider SDKs, MCP SDKs, storage clients, HTTP frameworks, and control-plane schemas must not define kernel types.

## Native durable authority (M8 / Issue #11)

One `ConversationStore` owns the semantic SQLite transitions for one
conversation. Physical colocation in `conversation.sqlite` does not merge
the domains:

```text
Pending Inbound Inbox       accepted, not-yet-adopted deliveries
Message Ledger               append-only canonical message bodies
Conversation Surface         immutable revisions of active MessageIds/order
Request Snapshot             frozen non-history inputs for one RequestId
Event Journal                append-only execution facts and lifecycle state
checkpoint/index metadata    current Surface head and structural checkpoint
ConversationInboundMailbox   process-local coordination/wakeup only
Runtime Client               projection/control adapter only
Transcript order             derived reference spine; no message/audit bodies
```

No ConversationRecord, full transcript, request-message copy, generic
repository, plugin namespace, or client cache is a competing authority.
Ledger bodies are stored once; Surface revisions reference identities; a
historical ModelRequest is a derived read from its Request Snapshot, Surface
revision, and keyed Ledger bodies.

Every semantic write follows prepare → one SQLite transaction → COMMIT →
infallible hot-state installation or authoritative reload. File-backed SQLite
uses WAL, `synchronous=NORMAL`, foreign keys, and the explicit bounded writer
busy handler. Successful commits survive process death with a healthy OS and
filesystem. Machine/OS failure can lose recent commits without a fixed loss window.
Ordinary accepted P/U/C facts share one final commit; observed I/O failures never become success. Development
schema `SQLITE_SCHEMA_VERSION` is the only accepted schema; incompatible
development schemas fail explicitly at open and are not migrated. Version 36 records typed Session upload references and frozen
request-time path projection. Version 35
requires the fixed Event Journal Trace presentation indexes; both absent and
redefined current-schema indexes are rejected. Version 34
adds native revisioned Goal state and atomic Goal/inbound accounting. Version 32
freezes Issue #258’s effective child `profile_digest`; version 33 originally established
Issue #254’s rollback-journal management and local storage contract. Version 31
freezes the Issue #242 typed Questionnaire interaction audit — canonical
requester identity, typed answer specifications, and option-index answers — so
a version-30 journal's obsolete choice-only Questionnaire payload is rejected
at open rather than reinterpreted. Version 10
froze the structured Questionnaire interaction audit vocabulary introduced by
Issue #126. Version 11 froze the structured Agent Status generation
descriptor introduced by Issue #131. Version 12 added the complete
canonical-message-coupled Agent Status emission facts, bounded latest-emission
heads, and the Todo-specific durable progress sequence. Schema 46
replaces these with producer-scoped contribution receipts, generic logical-step
progress, and typed accepted RequestSnapshot contributions; no old reader remains.
Schema 48 additionally persists native turn-reading provenance and the reading
mutation epoch. Schema 47 requires finite Workflow terminal physical proof;
older stores are rejected without migration. Version 14 freezes
the typed `ToolCancellationPhase` carried by canonical cancelled tool
results. Version 15 adds the one-shot unresolved-output carryover pointer and
the frozen request-only carryover/anchor fields in Request Snapshots. Version
16 freezes typed compaction-summary metadata, version 17 freezes named-
subagent ownership identity, and version 18 freezes subagent workspace
snapshots and preserved-worktree handoffs. Version 19 freezes the native
Workflow execution fact vocabulary. Version 20 replaces the conflated
subagent workspace path with explicit logical-child scope and physical-
worktree ownership facts. The development schemas through version 20 are
rejected rather than decoded with missing or invented workspace authority.
Version 21 freezes the first retained-workspace disposal protocol: durable
intent, the typed `WorktreeRemoved` partial phase, and final `Disposed`
settlement. Version 22 freezes the typed terminal resource disposition,
including durable `PreservedUnresolved` ownership when terminal inspection
cannot prove a complete handoff. Version 21 and every older development
schema are rejected rather than decoded with missing or invented workspace
authority. The review-only
intermediate schema history was never a supported format.

SQLite schema 118 is the only accepted store. It binds admission-captured Workflow
run definition snapshots (`workflow_definition_snapshots`, `workflow_snapshot_chunks`,
and `workflow_run_snapshots`) atomically to `WorkflowStarted` events, and adds the
generated workflow-agent node index, without staging tables or mutable YAML fallbacks.
Schema 85 bound request fingerprints to the native JSON Schema capability
and the per-Call prepared response schema and strategy. These semantics also
change fingerprints for text requests. Schema 84 also admits bounded native
`WorkflowNodeWaiting` Journal facts and reserved Auxiliary Call identities, plus
`WorkflowNodeInputRecorded` / `WorkflowNodeOutputRecorded` and their data-node kinds.
Exact run/type/sequence and full-instance/type/sequence indexes bound Workflow
trace lookups to the selected run and visit, including absent I/O and terminals.
Any store other than schema 118 fails with
`SchemaVersionMismatch` at open, before historical reconstruction; no legacy
fingerprint comparison, migration or compatibility reader is available.
The Event envelope remains version 1; its framing did not change.

The durable request-start invariant is strict: the provider adapter cannot be
called until the Request Snapshot and exact `ModelRequestStarted` Event
Journal fact have committed. The runtime then reconstructs the request from
durable facts and compares it structurally with the live provider-neutral
request. Historical reconstruction never consults current configuration,
contributors, Skills, extension/DSH logic, status, workspace, or capability
state. M8 stores the evidence; M9a (Issue #12) adds the startup recovery that
classifies and reconciles it (see [Recovery](#recovery)), and M9b adds the
model-turn cancellation-vs-start arbitration (see
[Context assembly, admission, and Agent Status](#context-assembly-admission-and-agent-status)
and `docs/agent-loop.md`). Startup recovery never resends an ambiguous or
known request; live retry orchestration is owned by the bounded Agent Loop
state machine described below. M9c supervision/quiescence is delivered in the
runtime coordinator section below.

`lifecycle_state` makes terminality structural: an attempt, turn, or detached
background execution can receive at most one terminal fact, and no later fact
for that lifecycle is accepted. An attempt terminal is attempt-level evidence;
it is not a late event inside a turn that already emitted `TurnCompleted`.

## Message semantics

The canonical conversation model contains exactly three top-level message roles:

- User
- Assistant
- Tool

System instructions are request-time authority in
`ModelRequest.effective_system_prompt`, never canonical conversation messages.

A `UserMessageBlock` means inbound information to the current agent. Its provenance is explicit metadata and may identify a human, another agent, the control plane, or an external source.

An `AssistantMessageBlock` contains only output generated by the current agent.

A `ToolMessageBlock` must correspond to a tool call produced by the current agent.

The Message Ledger owns immutable canonical facts. Durable typed Projection
Checkpoints and their activation timeline own historical model-visible inclusion
and order. Ordinary Surface bookkeeping records canonical appends only. Context
compilation reads bounded retained Original dependencies and eligible Tail strictly
after the complete checkpoint base; it never hydrates the entire retired Ledger.

## Events are not messages

Runtime events describe execution. Message blocks describe model-context history. Streaming publication, retries, progress updates, container state, and similar facts do not become message blocks merely because they are observable.

High-frequency Assistant streaming content is not an Event Journal fact
either. Assistant text, reasoning, refusal, and tool-call argument increments
belong to the durable publication plane (see "Durable user-facing
publication"), so the Journal's size is O(execution facts) rather than
O(provider deltas).

Committed-message events reference the committed message by its stable message identity; they never embed canonical message content, which lives only in the durable Message Ledger.

A committed-message event must never precede the durable MessageBlock it
references. In the SQLite backend, the canonical body and its committed
message event share one transaction; the same applies to compaction summary /
Surface revision and request snapshot / request-start fact.

## Native turn reading (#430)

One user-facing turn is one native Attempt, including failed/interrupted,
cancelled/timed-out/limited work. Automatic continuation admits another Attempt;
model retries, Loop steps and Tool calls do not. Origins survive lineage in
native bootstrap order, followed by local Attempt-start order. Retained
unsuccessful turns cannot become unowned merely for lacking a completed response.
Lineage copy authority is `(R, C)`: selected SurfaceRevision R fixes structural
history and canonical identity closure; invocation-time native read cut C fixes
execution-derived facts in one SQLite snapshot. R is not an execution timestamp.
The same R at a newer C may inherit a newer outcome, but a captured `(R, C)` is
immutable. Terminal-only membership requires a terminal at or before C's Journal
bound AND a retained structural predecessor; that predecessor cannot admit
later settlement.
Inherited outcomes exclude Running. Retained live-at-cut output is immutable
IncompleteAtCut, never destination execution ownership or an invented terminal.

A historical outline/window at C remains usable after later append-only facts.
All entries, response/process decorations and Tool results stay inside C's
Journal/transcript upper bounds. Pending body mutation advances a native epoch;
foreign/future/unreconstructible cuts and absent-at-C targets fail explicitly.
Attachment/runtime replacement cannot authorize an old browser commit. Current
Attempt identity, historical locate capability and loaded anchor are distinct.
ChatViewport alone writes automatic Chat scroll positions; a later user intent
retires older jumps. Presentation width never writes native Session state.
Outline refresh preserves explicit latest versus historical offset intent;
returned page offsets cannot silently change that intent at a 64-turn boundary.
See [conversation reading](conversation-reading.md) for the normative contract.

## Derived transcript history (FND-05 / Issue #110)

The transcript is a read model over existing durable owners. It is not a
second message/audit store, a replacement for Surface, or an unbounded client
cache:

```text
Message Ledger       canonical User / Assistant / Tool bodies
Publication audits   non-canonical released model output
Event Journal        interaction requested/settled audit facts
transcript_order     durable references and total ordering only
Surface              current finite model-context working set
Runtime Client/TUI   bounded projection and presentation
```

Every transcript reference is appended in the same SQLite transaction as its
owning fact. Page reads resolve the referenced body on demand. Durable
acceptance commits a User delivery into Pending Inbound without allocating a
positive transcript cursor; adopting it into the Message Ledger preserves its
identity and appends its transcript reference in adoption order (with steering
and promoted inputs ordered ahead of queued follow-ups). Therefore a client
never shows unaccepted semantic user input, pending queue rows stay distinct
from canonical transcript history until adopted for model input, and a client
detach cannot lose accepted or adopted history.

Historical projections select model context independently of the canonical
transcript. Normal transcript pages contain real User, Assistant and Tool facts;
Derived summaries are inspected through checkpoint history and frozen requests.
User messages whose `InboundKind` is any `Context` variant are excluded
from normal chat transcript, including Agent Status, runtime observation, and
extension-environment facts. They remain available only through their owning
diagnostic/audit paths where explicitly requested.

Transcript bootstrap is bounded to the newest 64 entries. The Runtime Client
`transcript_page_get` operation accepts an exclusive `before_cursor` and a
limit from 1 through 256. Entries are chronological within each page and the
returned `next_cursor` is the exclusive boundary for the next older page.
Transcript cursors are independent of Runtime Client event cursors, so page
walking cannot invalidate snapshot-plus-subscribe resynchronization. A page
walk must be stable, duplicate-free, and gap-free under the durable ordering
spine; clients merge live and older pages by durable transcript cursor. Entry
identity only detects the same durable fact, and page reads do not move the
live event cursor.

App Server v52 navigation adds native Turn-relative finite windows at a captured
`ConversationReadCut`. It owns positioning and mutation rejection. Web presentation
retains at most 256 historical entries / 8 MiB plus the independent finite live
snapshot; it never walks from a distant Turn to the live tail. New navigation,
attachment replacement and semantic invalidation retire old read commit authority.
See [the complete reading contract](conversation-reading.md).

The generic Event Journal append cannot commit interaction transcript facts:
`append_event` rejects `InteractionRequested` and `InteractionSettled` before
the durable transition begins. Only the narrow
`append_interaction_audit` transition commits those facts, allocates their
ordering reference in the same transaction, and returns the allocated cursor
to live publication. At the App Server client boundary, cursor absence is
legal only for hidden Context-kind User messages. Visible User, Assistant,
Tool, and inbound facts without a durable cursor fail closed; hidden Context
facts carrying a cursor are rejected and cannot enter ordinary transcript.

Publication audits are typed non-canonical Assistant items. Incomplete and
Unaccepted settlements remain distinct. A model-proposed tool call in either
audit is explicitly proposed, unaccepted, and unexecuted; it can never be
classified as a Tool Plane invocation or imply `ToolExecutionStarted`, a
`ToolResult`, or side effects. Interaction requested/settled items are
historical audit evidence only: recovery never reconstructs a pending waiter
or reuses an old approval as execution authority.

Resource discovery, edits, and reloads do not append transcript items. A
historical RequestSnapshot reproduces its exact System/resource bytes without
consulting the current generation. A cold reopen may load current resources
for the first new request while retaining the same durable transcript pages.
Agent Status and current resource/Skill catalogs are not ordinary chat
history.

## Attempt settlement

Normally exactly one terminal runtime event is durably committed for an
attempt: `AttemptCompleted`, `AttemptCancelled`, `AttemptTimedOut`,
`AttemptLimitExceeded`, or `AttemptFailed`. Each committed terminal event
carries only the data valid for that state and maps one-to-one to an
`AttemptOutcome`. A completed attempt can never encode a failed, cancelled,
or timed-out outcome. If the required terminal append fails, the execution
settlement candidate is returned with a typed Event Journal failure, but no
terminal event enters the observer stream or durable Journal.
When an attempt fails because a model request exhausted its retry policy, the
normalized model error is preserved.

## Agent loop (M3)

The agent loop executes one attempt against the canonical `ModelEvent`
stream and normally commits exactly one terminal `RuntimeEvent`:

- The attempt lifecycle is an explicit state machine
  (`Idle → RunningModel → WaitingForTool → RunningModel → Completed`),
  and failure or cancellation settles from any active state. The machine
  is the settlement authority: it settles (`complete()` for success,
  `fail()` for failure and cancellation) immediately before the single
  attempt terminal `RuntimeEvent` is attempted, so a successful terminal
  append and the terminal execution state represent the same settlement
  boundary. A failed terminal append is reported as durable failure without
  fabricating an event.
  Impossible transitions are rejected; a terminal state is absorbing.

- The loop owns tool execution: every model-issued tool call resolves
  against the attempt's immutable tool registry and executes in
  deterministic block order with no hidden concurrency. The model
  continues only after every requested tool call produced a result. A
  failing tool produces a normalized failed result that is passed back to
  the model; an unknown tool has no result and fails the attempt
  explicitly without emitting any tool-execution event.

- The loop assembles one canonical `AssistantMessageBlock` per model turn from
  the canonical stream and commits it only when the generation completed.
  A refusal terminal rolls back provisional content: the committed message
  holds only refusal blocks. Malformed streams (content before `Started`,
  events after the terminal event, a second terminal, orphaned or
  duplicated tool-call deltas, unfinished tool calls at the terminal) are
  explicit contract-violation failures, never silently accepted. A completed
  turn has a bidirectional tool-call invariant: `ToolCalls` means the
  assembled canonical tool-call collection is non-empty, and any non-empty
  collection requires `ToolCalls`. The `Completed` event consumed by the
  canonical assembler is the sole successful terminal authority: its finish
  reason and terminal usage are retained in the assembled turn, and the
  assembler has no caller-supplied terminal override. It rejects either
  mismatch before the Agent Loop can preflight, execute, or commit the turn.

- **A model tool proposal is non-authoritative until ToolCall acceptance.**
  There is exactly one acceptance point, owned by the provider adapters
  (`src/model/adapter/proposal.rs`): a proposal becomes a canonical `ToolCall`
  only when its correlation identity is present and usable, its tool identity
  resolves to one declared `ToolId`, and its complete argument representation
  parses as one JSON value. That is also the only point at which a canonical
  `ModelEvent::ToolCall*` may be emitted. Before it, the proposal cannot
  execute, cannot be settled, and cannot enter canonical history; after it,
  the ordinary exactly-once Tool settlement contract applies unchanged.
  Identity resolution and argument acceptance are two stages of that one
  boundary: resolving a proposal's identity makes it attributable and is what
  licenses `ModelEvent::ToolCallStarted` and argument streaming, while the
  full canonical `ToolCall { id, tool_id, name, arguments }` exists only at
  the argument-acceptance linearization point that `ToolCallCompleted`
  carries. A started tool call is observability of a proposal in flight, not
  yet an executable call. Acceptance never invents intent: no synthesized
  invocation id, no invented or fuzzy-matched tool name, no repaired or
  brace-completed JSON, no reconstruction of a call from reasoning text or
  leaked protocol markup. A refused proposal fails
  closed as `ModelErrorKind::MalformedToolProposal` with bounded typed
  provenance (provider-declared, adapter-structural, stream-assembly, or
  reserved-protocol leakage). Provider-specific evidence — including reserved
  in-band tool markup recognized only for a model that explicitly declares
  that dialect through `compat.chatToolProtocol` — stays inside the adapter
  and is translated into that one provider-independent class; no provider
  protocol token appears above the adapter. Reserved-markup recognition
  proves an actual protocol *emission shape* — a correctly ordered,
  identifier-bearing reserved region that the generation's own output is,
  rather than material inside a document that generation is writing — and
  never the mere co-occurrence of reserved tokens, so an assistant answer
  that quotes or discusses the exact reserved syntax stays an ordinary
  completion. That classification is a property of the output, not of its
  layout: it must not change solely because ordinary explanatory prose and
  the exact same quoted syntax are separated by a newline rather than a
  space, and a raw newline is never the structural basis for treating a
  region as emitted tool intent. An explicit quotation marker such as a
  Markdown code fence is; ordinary line breaks are presentation.
  Recognizing a leak never reconstructs it: leaked markup is refused, never
  parsed back into a `ToolCall`.

- **Structural proposal validity and Tool schema validity are different
  boundaries.** A structurally valid canonical `ToolCall` whose parsed JSON
  violates the declared Tool schema still crosses acceptance and settles
  through the ordinary Tool path — preflight rejection, failed `ToolResult`,
  next model turn may repair it. It is never model-generation recovery.
  Conversely, a proposal that cannot cross acceptance never becomes a
  `ToolCall`, so it can never be preflighted, executed, approved, or settled,
  and it never requires a `ToolResult`.

- **A rejected physical generation is noncanonical, and the recovery of all
  rejected generations is bounded at one, together.** A malformed tool
  proposal (Issue #201), a deterministically degenerate channel, and an
  exhausted generation budget (Issue #203) are the same kind of fact — *this
  generation is unusable* — and each discards the whole physical generation:
  no Assistant message representing it is committed, no orphan canonical
  `ToolCall` or `ToolResult` exists, no provider continuation state survives
  it, and it appears in no later request reconstruction. The Agent Loop may
  regenerate the same logical model step exactly **once**, and that one
  corrective generation is shared by all three classes rather than granted per
  class. Two semantic generations is therefore the hard maximum this mechanism
  can cause in any ordering: `malformed -> degeneration -> another corrective`
  and its reverse are not representable, because the second anomaly finds the
  budget spent and terminates the attempt with an explicit model failure
  rather than an ordinary completion. This budget is keyed on the error class
  and is disjoint from the transient, overflow, and Tool budgets, so the
  bounds compose additively and never multiply. Cancellation observable before
  the regeneration begins wins over the remaining budget.

- **Corrective context belongs to the corrective
  generation, not to one actual request.** A rejected generation authorizes
  one *corrective generation*; an actual provider request is one attempt to
  realize that frozen semantic state. The bounded provider-independent
  corrective hint is therefore created when the corrective generation is
  authorized, carried by **every** actual request that realizes it — a
  transient transport/rate-limit/timeout retry and a context-overflow
  recovery inside that generation included — cleared the moment that
  generation produces a canonical model outcome, and discarded with the rest
  of the step's recovery state at the next logical-model-step boundary. It
  never reaches the tool-result continuation that follows, and never reaches
  a later logical step.

- **Corrective context is noncanonical request-only state, which is not the
  same as unpersisted state.** The corrective hint is *absent* from Message
  Ledger canonical Assistant/User history, from later logical model steps,
  and from any later model conversation reconstruction; it is never a durable
  few-shot conversation message. It is nevertheless *present* in the durable
  `RequestSnapshot` of every actual request that actually sent it, because a
  Request Snapshot freezes the exact request-time `effective_system_prompt`.
  That is deliberate: historical request reconstruction must reproduce the
  exact request that was sent, so audit evidence and canonical history are
  different surfaces with different contents. The malformed diagnostic
  likewise survives as `ModelRequestFailed` in the Event Journal, which is
  execution fact, not conversation history.

- **Single-generation liveness, budget, and integrity are three contracts, not
  one.** Transport liveness (`ModelRequestDeadline`) asks whether the provider
  is still producing; a generation budget asks whether one generation produced
  too much; generation integrity asks whether the output is still a generation
  rather than a repetition loop. A stream that reasons forever is perfectly
  live, and a degenerate stream is live and inside its budget for a long time,
  so none of the three can stand in for another. A deadline failure remains a
  transient transport failure on the existing retry budget; a degeneration or
  budget failure is a semantic generation defect that is never transport-
  retried and consumes the one shared corrective generation. The separation is
  structural: `src/model/deadline.rs` owns the liveness policy, the phase
  machine, and `ModelTimeoutPhase`; `src/model/generation.rs` owns the budget
  and integrity mechanism and neither defines nor depends on liveness
  vocabulary; a timeout is not a `GenerationFailure` and a generation defect
  carries no timeout phase.

- **A deadline that cannot expire has no expiry representation.** The
  request-local phase machine has one more state than the timeout vocabulary
  has phases: a terminated request is in a real phase but owns no deadline.
  The only source of a `ModelTimeoutPhase` is
  `ModelRequestDeadline::pending`, which yields a `(phase, instant)` pair only
  while a deadline exists, and `ModelError::timeout` accepts nothing else. A
  terminal request therefore yields no phase at all — there is nothing to
  default, and an impossible expiry is never normalized into a plausible one.

- **The degeneration detector is a strong-evidence guard, never a quality
  judge.** It is deterministic, uses bounded memory (a fixed rolling window and
  prefix-function table per channel, about 6.1 KiB), does bounded work per
  generated byte, invokes no model, consults no
  randomness, no wall clock, no provider or model name, and no sampling
  configuration. It classifies only exact suffix periodicity meeting an
  explicit threshold — at least four consecutive repetitions of a unit whose
  *primitive* period is at least four bytes, spanning at least 1024 bytes — so
  a run of `,`, `}`, `]`, or `</tag>` is never evidence, and ordinary
  repetitive code, JSON, and XML are not classified. It scans at
  cumulative-byte checkpoints rather than at provider delta boundaries, so a
  re-chunked but byte-identical generation classifies identically. Reasoning
  and visible content are tracked separately so the fact states which channel
  degenerated; refusal deltas are content, explicitly; tool-call argument
  streams are structured wire data and are never inspected as text.

- **The detector's work bound is exact, not typical.** One scan computes the
  Knuth–Morris–Pratt prefix function of the reversed window — fewer than
  `2 * 2048` byte comparisons — and then answers every candidate period from
  that table in constant time, at most one lookup per candidate. Scans happen
  once per 64 generated bytes, so the cost per generated byte is a fixed
  constant for **every** input, adversarial or ordinary. There is no sampling,
  no hashing, no probabilistic filter, and no on-demand byte verification that
  an input could inflate, so untrusted model output cannot turn the detector
  into a CPU surface. A deterministic work-count regression asserts the bound;
  no test measures elapsed time.

- **A generation budget is a byte safeguard, never a token count.** The
  provider-neutral output limit is the resolved `max_output_tokens`, and the
  provider enforces it. The runtime safeguard bounds normalized generated
  **bytes** — deliberately generously, because it exists to stop a runaway
  backend rather than to shape an answer. It is never described as, or
  substituted for, model-token accounting.

- **The safety policy is resolved by a policy owner and merely enforced by the
  guard.** `GenerationSafetyPolicy` carries `max_generated_bytes` and an
  optional `max_reasoning_bytes` as two **independent** dimensions; no ratio
  between them exists in the accounting code. Resolution belongs to
  `ResolvedModelInvocation::generation_safety_policy`, the layer that already
  resolves the effective output budget and freezes it for the attempt. The
  current values come from one documented **runtime fallback policy**, whose
  reasoning share is a default of that layer and not a model-independent
  invariant. An absent reasoning bound has explicit semantics: no separate
  reasoning limit and no reasoning attribution, while reasoning bytes still
  count against the total — it is neither unlimited nor zero. Provider-native
  reasoning controls stay adapter/request-param concerns, and runtime safety
  never depends on a provider honoring them.

- **Provider length exhaustion is never a successful completion.** A
  `ModelFinishReason::Length` terminal is the provider stating that it stopped
  at its limit rather than because the answer was finished, so the generation
  is incomplete. It is reclassified as a typed budget fact *before* the
  canonical commit boundary and never commits a truncated Assistant turn. The
  same rule applies to a compaction summary, which replaces retired history.

- **Generation-safety facts are typed and structurally bounded, and they are
  not liveness facts.** Degeneration and budget exhaustion normalize into
  `ModelErrorKind::{GenerationDegenerated, GenerationBudgetExceeded}` with a
  typed `ModelError.generation` payload and no timeout phase; an expired
  deadline normalizes into `ModelErrorKind::Timeout` with a typed
  `ModelError.timeout_phase` and no generation payload. Two constructors —
  `ModelError::timeout` and `ModelError::generation_failure` — are the only
  sources of either shape and cannot produce the other's. Every payload field
  is an enumeration or an integer, so provider output can never author
  unbounded durable diagnostic data through them, and no consumer above the
  model layer infers status from a message substring or a finish-reason
  string. Both reuse `ModelRequestFailed`; no new top-level runtime event
  exists for them.

- **Malformed-proposal diagnostics are bounded where the class is
  constructed.** `ModelErrorKind::MalformedToolProposal` carries
  provider/model-derived evidence, which no provider bounds. The bound is
  enforced at construction and normalization in the model layer
  (`MAX_MALFORMED_TOOL_PROPOSAL_MESSAGE_BYTES`), before the class crosses
  from adapter evidence into provider-independent runtime semantics, so every
  downstream surface — the corrective prompt, the durable Event Journal, the
  attempt's terminal diagnostics — inherits one bound from one owner rather
  than each consumer truncating for itself. Truncation is UTF-8 safe and its
  marker counts against the same bound.

- **An impossible canonical stream stays fail-closed.** The malformed-proposal
  class describes a *model generation* the adapter refused to accept. It never
  reclassifies a canonical-stream contract violation: the `ModelEventAssembler`
  operates above acceptance, so its rejections — including the bidirectional
  `ToolCalls` invariant above — remain `RuntimeError::ContractViolation` and
  are not retryable. The two are different types and cannot be confused.

- A logical primary model step may contain several actual provider requests.
  Context admission happens once and freezes the request semantics; every
  actual request then receives its own `RequestIdentity`, shared
  `retry_number`, `RequestId`, provisional Assistant identity, snapshot,
  durable start fact, publication stream, provider outcome, and settlement.
  The Agent Loop owns transient retry scheduling, cancellation arbitration,
  publication settlement, and exhaustion. Adapters only normalize
  provider-specific evidence to `ModelRetryDisposition` and `retry_after_ms`.
  A transient retry replays the frozen state and never reassembles live
  context, consumes new `FreshInbound`, regenerates Agent Status, or reruns
  contributors. Context overflow remains a distinct estimator-correction and
  compaction boundary that establishes a new post-compaction frozen state.

- The one shared actual-request ordinal is collision-free across transient,
  overflow, and semantic corrective recovery. There are at most three transient
  retries, one overflow retry, and one semantic corrective
  generation per logical step (at most six primary requests total).
  Transient backoff is 2, 4, and 8 seconds, or the adapter's capped
  `retry_after_ms` hint, using the runtime monotonic clock. No jitter or
  summarizer retry is part of this contract.

- A failed request's partial publication settles as durable noncanonical audit
  evidence before another request starts. Failed proposed Tool Calls never
  acquire Tool Plane authority. Only the successfully completed actual request
  can commit the canonical Assistant. Its failed predecessor contributes only
  its latest trustworthy pre-failure cumulative usage snapshot, if any, to
  per-request accounting; no missing usage is estimated or synthesized.

- Continuation is canonical conversation state: the next model request
  carries the deterministic context projection of the committed history
  plus the opaque provider continuation state the previous turn reported,
  propagated losslessly; a successful compaction establishes a
  new context boundary and invalidates the pending continuation, and the
  continuation-owning turn is retired completely (never split). The loop
  never fabricates, inspects, or reconstructs provider continuation state;
  a model that requires state the stream did not report fails explicitly.
  An ordinary inbound drain and an admitted Agent Status fact never clear the
  pending continuation.

- Automatic overflow recovery and manual idle compaction share one execution
  pipeline: planning, provider-backed summarization, exact post-summary fit,
  atomic durable commit, and hot-state installation cannot diverge. Manual
  compaction has no attempt/turn identity and cannot invoke tools. It is
  admitted only while idle, exclusively checks out `ConversationState`,
  freezes model/context/capability inputs at admission, and restores ownership
  before queued inbound can be adopted. Pre-commit failure preserves the old
  Surface; durable failure enters the absorbing durability gate; drain cancels
  and awaits the runtime-owned task.

- Cancellation is observed at deterministic check points (before each
  model event, between tool calls) and races every tool execution (biased
  toward cancellation). Once cancellation is observable while a tool is
  pending, the loop starts no new execution work and every in-flight
  cancellable foreground execution settles by observing the attempt
  signal in its execution context (M5); the committed tool-result batch is
  then settled structurally exactly once — every logical call receives one
  result slot (including cancelled slots for unstarted work) in model call
  order — and the attempt settles cancelled. The loop never drops a
  pending tool future while external work keeps running. Every model
  invocation observes a child signal of the attempt signal. Cancellation
  is always a terminal cancellation outcome, never completion, and no
  continuation starts after cancellation is observed.

- **Canonical tool cancellation has two independent typed axes.** A canonical
  `ToolCall` has execution authority only after Assistant `ToolCall`
  acceptance; every accepted call owns exactly one result slot. The Agent
  Loop's per-call `CallSlot.executor_started` frontier is the authority for
  `ToolCancellationPhase`: `BeforeStart` means the slot was canonical but
  the executor future/physical operation was never started, while
  `DuringExecution` means the frontier was crossed and cancellation won
  before normal completion with proven terminal settlement. `DuringExecution`
  does not promise rollback or absence of side effects. A cancellation
  request is not a confirmed cancellation result: when the frontier was
  crossed but settlement cannot be proven (for example an unconfirmed remote
  cancellation), the status is `OutcomeUnknown`, not `Cancelled` (see Tool
  outcome certainty, Issue #202). `CancellationReason` and phase are independent,
  so every supported reason can occur in either phase. Pre-tool cancellation
  fills an unstarted slot with `BeforeStart`; a started foreground
  `run_foreground` cancellation is normalized to `DuringExecution`. Physical
  completion and cancellation still settle through the existing one result
  assignment: a completed result is never rolled back, and a late physical
  completion cannot replace a cancellation winner. Executors may report
  physical outcomes, including a provisional cancellation status, but they do
  not own canonical phase classification. Provider adapters, Runtime Client
  projection, and TUI only consume/project the typed fact. The foreground
  Agent Loop owns the foreground executor-start frontier, while the background
  registry owns the detached-runner frontier for background results; the latter
  does not change foreground Agent Loop ownership. A canonical
  ToolMessage commit publishes `ToolResultCommitted` and a separate
  `committed_result` in the Runtime Client foreground slot. It does not fabricate
  `ToolExecutionStarted`, physical completion, or Journal terminal settlement.
  A `BeforeStart` policy result can therefore be committed while the execution
  state remains unstarted. Journal terminal facts alone advance that execution
  state, preserving their status, duration and exit evidence. A late canonical
  result updates the canonical display body without retracting terminal Journal
  evidence. Canonical ToolMessages still commit exactly once in model call order.

- `ModelRequestCompleted.usage` reports the completed request's canonical
  final usage: terminal `Completed.usage`, otherwise the latest `UsageUpdate`,
  otherwise `None`. `ModelRequestFailed.usage` reports the latest trustworthy
  cumulative `UsageUpdate` observed before that exact request failed, or
  `None`. Snapshots from one request are never summed, and missing provider
  evidence is never fabricated.

- Given identical model events, identical tools, identical input, and
  identical cancellation conditions, the loop produces an identical
  ordered `RuntimeEvent` stream and an identical terminal outcome.

### Runtime-owned model request deadlines (Issue #135)

- Every runtime-owned provider request path has a finite owner-appropriate
  `ModelTimeoutPolicy`: primary Agent Loop requests and
  `ModelBackedSummarizer` requests share one response-start and stream-idle
  policy shape. The Conversation Runtime owns the current policy and the
  shared runtime `MonotonicClock`; attempt/manual-operation admission freezes
  copies for sibling Agent Loop and Context/Summarizer consumers. The policy
  is not model input, durable request state, canonical history, or provider
  continuation state. No production-capable `AgentExecution` or
  `ContextRuntime` constructor creates a fallback policy or independent clock.
  `ConversationRuntime::new` rejects a zero deadline with a typed error before
  store initialization or ownership transfer.
- The request-local deadline state is
  `AwaitingGeneration → Streaming → Terminal`. The response-start deadline
  starts only after the primary `RequestSnapshot + ModelRequestStarted` commit,
  reconstruction verification, and adapter dispatch begin. It changes to
  stream-idle exactly once on the first generation-progress item. The one
  provider-independent adapter stream carries either canonical
  `ModelStreamItem::Event(ModelEvent)` or ephemeral
  `ModelStreamItem::Progress(ModelStreamProgress)`. `Started` is lifecycle
  evidence only. `TextDelta`, `ReasoningDelta`, `RefusalDelta`,
  `ToolCallStarted`, `ToolCallArgumentsDelta`, and `ToolCallCompleted`, plus
  explicit `Progress(Generation)`, are generation progress. `UsageUpdate` and
  `ContinuationState` retain liveness semantics, and an adapter may report
  explicit `Progress(Liveness)` only for a protocol event that genuinely proves
  the opened stream is alive. Early liveness leaves response-start unchanged;
  generation enters streaming; generation or liveness afterward resets
  stream-idle. `Completed` and `Failed` terminate deadline ownership.
  Progress is ephemeral execution state and never enters assembly, publication,
  canonical history, request snapshots, continuation state, or the Event
  Journal. Publication activity is never provider progress.
- Every primary provider pull, whether publication has buffered payload or
  not, participates in one explicitly biased arbitration:
  `provider stream item > attempt cancellation > publication flush > request
  timeout`. At an exact ready cut, provider evidence wins first, observable
  cancellation retains cancellation provenance and wins before timeout, and a
  committed-for-release publication flush happens before timeout. Publication
  flush never resets stream-idle.
- A primary runtime timeout is request-local: it drops the adapter stream,
  normalizes as `ModelErrorKind::Timeout`, emits and durably settles exactly
  one `ModelRequestFailed` for that started `RequestId`, preserves the latest
  trustworthy cumulative usage, and settles partial publication through the
  existing noncanonical path. It never calls, mutates, or reuses
  `AgentCancellation`; cancellation at the timeout cut is not relabeled as a
  timeout. The normalized error enters the existing Issue #134 generic retry
  disposition and bounded request budget.
- A summarizer timeout uses the same event semantics and runtime monotonic
  clock, but maps through the existing context/compaction `SummaryFailed`
  boundary and never schedules generic model retry. No primary request
  identity, request-start fact, Event Journal contract, or Runtime Client
  protocol is invented for summary deadlines.

## Native interaction and HITL coordination (M9.2 / Issue #100)

The native interaction plane is one conversation-owned rendezvous. It is not
a provider adapter, a client callback, a permission framework, or an Agent
Loop replacement.

```text
ToolRegistry::preflight
  -> canonical Assistant ToolCall
  -> ExecutionPermissionMode via PreToolPolicy (Issue #544)
       Allow -> existing start frontier
       Deny  -> one ToolExecutionStatus::Denied result slot
       Elevate/Ask -> InteractionCoordinator -> typed Runtime Client response
       Automatic Review -> Auxiliary (fail closed)
  -> exact original PreparedInvocation, or no executor
```

The ownership contract is:

| Concern | Owner |
| --- | --- |
| Interaction identity and pending state | `InteractionCoordinator` |
| Pre-tool decision | the attempt's `PreToolPolicy` |
| Tool scheduling/start | Agent Loop |
| Tool identity/validated arguments | original `ToolCall` and `PreparedInvocation` |
| Tool result slot settlement | Tool Plane / Agent Loop |
| Response transport | Runtime Client |
| Rendering/input | TUI projection |
| Attempt cancellation | `AgentCancellation` |
| Tool cancellation observation | owner-observing `ExecutionCancellation` with one-way child derivation |
| Runtime Questionnaire capability | crate-private runtime-bound `QuestionnaireRequester` (native `ask_user` and MCP MRTR only) |
| Drain/quiescence | `ConversationRuntime` / `ConversationLifecycle` |
| Crash recovery | M9 recovery authority |

### Pre-tool boundary and immutable invocation

- `AttemptLifecycle` always contains exactly one typed `PreToolPolicy`. A
  runtime-created attempt receives one concrete native binding to its
  conversation-owned `InteractionCoordinator`; production callers cannot
  replace that owner with an arbitrary rendezvous. No public
  generic interaction trait is exposed. A standalone inert
  execution has no interaction provider and fails `Ask` closed. The
  runtime-created policy is derived from the effective `ApprovalMode`
  (`plan` / `automatic` / `full_access`). The built-in matrix, resource
  overrides, elevation, and Automatic review decide admission — see
  `docs/permission-modes.md`. There are no per-tool Never/Always axes,
  optional approval hooks, policy chains, priorities, wrappers, or callbacks
  hidden in `ToolExecutor`.
- `PreToolPolicy` runs only after `ToolRegistry::preflight` has resolved the
  tool identity, invocation metadata, execution mode, and validated business
  arguments, and after the Assistant `ToolCall` has committed canonically.
  Its `PreToolView` is read-only and contains no mutation handle, executor,
  cancellation owner, or dispatch capability.
- `ToolRegistry::preflight` is the final `ask_user` argument contract. Its
  tool-owned normalizer validates one ordinary bounded questionnaire object
  before canonical schema validation. A successful `PreparedInvocation`
  therefore cannot contain malformed nesting, unknown fields, duplicate
  questions or labels, reserved client labels, an invalid option/preview mode,
  or text outside the shared Unicode-scalar bounds. Stringified arrays and
  booleans remain invalid; no coercion or JSON-in-string parsing exists.
- `Allow`, `Deny { reason }`, and `Ask { reason }` are the complete decision
  vocabulary. An approval request exposes only immutable decision facts. A
  response has no replacement argument field. Therefore `ToolCallId`,
  `ToolId`, model-facing name, mode, origin, and validated arguments are
  unchanged before and after approval; an Allow continues the existing
  `PreparedInvocation`, never reconstructs one from client data.
- A policy future may settle after cancellation, but its result is consumed
  only after one post-evaluation cancellation checkpoint. Observable
  cancellation therefore consumes neither `Allow`, `Deny`, `Ask`, nor a
  policy error; the call settles through the normal cancellation path. After
  an `Ask` waiter returns, the Agent Loop performs the same precedence check
  before interpreting the response and before the tool-start frontier.
- The Agent Loop checks its existing cancellation/start frontier after an
  Allow. Allow is a rendezvous result, not unconditional tool-start
  authority. Cancellation observed there prevents the executor future and
  produces the existing cancellation result slot.

### Terminal rendezvous and lifecycle

For every interaction exactly one synchronized transition wins:

```text
Pending --valid response--> Responded
Pending --owner cancellation or runtime drain--> Cancelled
```

The response path and cancellation path use the same coordinator pending-state
mutex. A duplicate, stale, post-cancel, pre-crash, or post-quiescent response
is `interaction_not_pending`; it cannot wake the waiter, resume execution, or
mutate runtime state. A response/cancellation winner only decides the
rendezvous; it does not bypass Agent Loop cancellation or tool-start rules.

`AgentCancellation` is the only cancellation-cause authority for an
attempt-owned interaction. The coordinator retains only an
`ExecutionCancellation` observation view to consume its already-selected
first-winner cause at the terminal boundary; it never receives the owning
handle and does not rank or replace causes. `ExecutionCancellation` can derive
a child signal for subordinate work, but child cancellation cannot cancel the
owner or change its cause. A response that arrives after cancellation
has become observable records the same `Cancelled { reason }` outcome and is
rejected as `interaction_not_pending`, even if the waiter has not yet polled
its cancellation future. Runtime drain requests `RuntimeShutdown` as a
contender, reads the active attempt's winner, and passes that reason to
runtime-driven pending settlement. Thus `UserRequested` survives a later
drain, while an otherwise uncancelled attempt consistently reports
`RuntimeShutdown`.

Removing the pending map entry is only the terminal decision. The waiter
payload retains a counted `LifecycleAdmission` until the semantic owner
consumes or drops it. The Runtime Client `InteractionSettled` observation is
then published after waiter callback authority is released, inside a second
counted settlement admission that covers the leaf observer callback. This
keeps shutdown in `Draining` until both the waiter and the observation
callback have settled; an empty pending map can never stand in for
quiescence, and no interaction callback can begin after `Quiescent`.

At `Running -> Draining`, the coordinator closes interaction admission through
the shared lifecycle commit boundary. `ConversationRuntime` has one active
attempt slot, and all live native pending interactions are admitted by that
attempt's AgentExecution. Interactions admitted first are cancelled through
that owner's existing `AgentCancellation` hierarchy and settled with its
winner. Drain-first publication is refused. Runtime shutdown remains the
only semantic shutdown authority.

The final proof is on the real `ConversationRuntime` path, not only in
coordinator unit tests: a Runtime Client pending event is followed through
runtime shutdown, pending-map removal, waiter handoff, AgentExecution
settlement, attempt-task exit, and `Quiescent`. A parked waiter keeps shutdown
incomplete even when the pending map is empty, and no stale response can call
back after quiescence.

### Identity, provider availability, and recovery

`InteractionId` is `{AttemptId}-interaction-{ordinal}`. The attempt identity
domain is recovered from durable history and never reused, so a process-local
ordinal reset after a crash cannot alias a delayed old response to new work.
Pending interactions are process/operation-owned observations, not durable
human-workflow records. A crash leaves no phantom pending interaction; M9
recovery settles the owning interrupted work from durable evidence, does not
replay the old request, and does not regenerate it from current policy or
tool configuration.

### Routed interactions and the root human surface

The semantic interaction owner is not the human-facing interaction surface.
The originating conversation's InteractionCoordinator remains the sole owner
of its InteractionId, pending state, response validation, cancellation race,
audit events, terminal settlement, and continuation. The root Runtime Client
owns only the aggregate live projection and reliable forwarding seam. It
never creates a parent interaction, settles a child, wakes the parent model,
or adds child interaction content to primary canonical history.

Because InteractionId is conversation-local, every root-facing request and
response uses:

```text
InteractionRef {
    conversation_id,
    interaction_id,
}
```

The projection also carries InteractionSource::Primary or
InteractionSource::Subagent { subagent_id, child_conversation_id, agent_name }
for presentation. Source metadata is not authority. A response is routed by
the full InteractionRef, independently of selected conversation or current
TUI focus, so multiple primary and child Approval/Questionnaire interactions
can remain pending and settle in any order without cross-talk.

Child interaction request, settlement, response, and publication-admission
traffic uses the reliable bidirectional child control lane. The disposable
activity lane is diagnostics-only and can coalesce or lose observations
without affecting interaction correctness.

Native Interaction publication and response validity retain their coordinator
and live child-registry fences. Writable attachments are independent entries in
`ClientState.attachments`, never an exclusive controller slot. The App Server's
headless interaction sink admits publication without requiring a connected human
client, then broadcasts one bounded request identity to live Thread subscribers.
Detach never settles the native waiter. Live pending requests may replay on a
fresh subscription; resolution, cancellation, child retirement and server restart
cannot revive an old response claim. Human input availability does not grant
`ask_user` or Host Tools to children: frozen native capabilities still decide.

The permit is also the boundary between two failure contracts. Before a permit
exists, an exact root refusal is `Unavailable`: no `InteractionRequested` fact
is committed and Approval/`ask_user` may fail closed through their ordinary
product result. After the permit is returned, the coordinator commits its own
`InteractionRequested` fact. A failed reliable Requested route is then control
loss, never `Unavailable`: the child does not receive a synthetic human result
or continue normally, and the open requested fact remains historical evidence
for the interrupted execution. `Unavailable` means exactly one thing: no
capable human provider was admitted before the publication frontier. Malformed
subject facts and per-attempt ordinal exhaustion are internal `Invalid`
rejections, never provider absence, and no settlement outcome encodes
unavailability. The same rule applies to a Settled route: the
coordinator selects and audits the terminal outcome, but a failed reliable
delivery is propagated as control loss instead of being swallowed while the
waiter wakes a healthy Agent Loop. `InteractionSettled(Approved)` is necessary
for the live start ordering, but it is not sufficient to continue after that
mandatory supervision boundary fails.

Live reconnect and process recovery are different operations. Reconnect may
rebuild presentation for still-live coordinators; recovery never recreates a
pending waiter, synthesizes a response, or treats historical
`InteractionSettled(Approved)` as execution authority. When a child
dies, its projected controls are removed and delayed responses fail closed; no
router record prolongs the child's lifetime or becomes a replacement authority.

### Durable interaction audit (FND-04 / Issue #109)

Pending interaction is workflow state; requested/settled facts are audit:

```text
pending waiter / prompt lifecycle  = process-owned workflow state (never durable)
requested / settled semantic facts = durable audit evidence (Event Journal)
```

The Event Journal carries exactly two low-frequency interaction facts,
`InteractionRequested { interaction_id, subject }` and
`InteractionSettled { interaction_id, settlement }`, covering Approval and
Questionnaire/`ask_user` alike. The coordinator reaches them only through the
narrow `ConversationInteractionAudit` capability, which rejects every other
payload; it holds no Ledger, Surface, publication, or general Journal
authority. `InteractionRequested` opens `interaction:{id}` and
`InteractionSettled` closes it exactly once. The durable authority rejects a
duplicate request, a duplicate or contradictory settlement, a settlement
without its request, and a settlement whose terminal its subject cannot
produce; cancellation is the one terminal both subjects share.

The durable authority enforces four further semantic invariants. Each is a
store invariant, not a coordinator convention: the payload types are ordinary
deserializable event payloads, so a fact that bypassed the live coordinator
must still be refused.

- **One envelope.** `InteractionRequested` and `InteractionSettled` belong to
  the exact same conversation + attempt + turn envelope. The conversation is
  guaranteed by the store's own envelope check; the attempt and the turn are
  compared against the committed requested fact, and an audit fact that
  carries no attempt or no turn is refused because it cannot be pinned to its
  pair at all. The store does not rely on the coordinator happening to rebuild
  the same turn identity.
- **An Approval audit subject must match the canonical `ToolCall` it
  references, in the generation its own envelope names.** Content equality is
  not ownership: a `ToolCallId` is request/publication-scoped, so two turns of
  one attempt — or two attempts of one conversation — can hold canonical calls
  that compare equal in every field the subject carries. The store therefore
  composes the two ownerships the durable model already retains:

  ```text
  retained canonical publication generation   (attempt_id, turn_id) -> message_id
                      +
  active canonical Surface ownership          message_id is still canonical
                      =
  the exact canonical Assistant ToolCall this approval may describe
  ```

  The requested fact must carry an attempt and a turn; `(call_id, attempt_id,
  turn_id)` must resolve — through `publication_proposals` joined to
  `publication_streams` on a `canonical` settlement — to exactly one owning
  Assistant `message_id`; that message must still be on the active Surface and
  must contain that call; and the call's `tool_id`, name, and
  `interaction_arguments_digest(arguments)` must equal the subject's. Same
  attempt with a different turn is rejected, a different attempt is rejected,
  and finding one matching call id on the Surface is never by itself
  sufficient. There is no conversation-global bare `call_id` lookup and no
  Event Journal scan.
- **Interaction audit payload bounds are durable-store invariants.** The
  questionnaire count, question/header text, option count/label/
  description/preview, uniqueness rules, answer mode/index/length, approval
  request reason, denial reason, tool-name length, and canonical lowercase-hex
  form of `arguments_digest` are all checked by the store. The bounds have one
  semantic source, `events::interaction`, which the live coordinator validates
  before publishing and the store validates before committing, so a future
  non-SQLite backend enforces the same contract by calling the same functions.
- **A Questionnaire settlement must satisfy the exact requested contract.**
  Question indices are unique and in range; every answer matches the shape its
  question declared — text within its length bounds and declared format, a
  number within its range, an integer that is genuinely integral and within
  its range, a boolean, one in-range option index, or a unique in-range option
  index set within `min_selected..=max_selected`; a custom free-text answer is
  legal only where the question set `allow_custom`; and empty submission is
  the distinct decline settlement. A settlement no live coordinator could have
  produced is refused.
- **The typed question vocabulary is the interaction contract (Issue #242).**
  A question is `{ question, header, answer }`, where `answer` is one of
  `Text` (bounded length, optional `date`/`date-time`/`uri` format), `Number`
  (bounded range), `Integer` (bounded range), `Boolean`, `SingleChoice`
  (options + `allow_custom`), or `MultiChoice` (options +
  `min_selected`/`max_selected` + `allow_custom`). The **request declares the
  legal answer shape**, and response validation derives from those immutable
  request facts in `events::interaction`. Client-side validation is UX;
  runtime-side validation is authoritative, and an answer the runtime refuses
  leaves the interaction pending rather than failing the enclosing tool
  invocation. Native `ask_user` maps onto `SingleChoice`/`MultiChoice` with
  `allow_custom: true`; a bounded MCP `enum` maps onto the same shapes with
  `allow_custom: false`, so a custom answer to an MCP choice is not a legal
  response shape at all.
- **Each scalar shape names exactly one domain, end to end (Issue #242).** The
  request bound, the Runtime Client wire form, the authoritative comparison,
  and the value emitted to a provider are all the *same* domain, so a value
  rustX validates is always the value rustX emits. `Number` is the finite
  IEEE-754 binary64 — the domain rmcp's `NumberSchema` bounds (`f64`) and a
  JavaScript `number` already share — carried across the Runtime Client
  protocol as **canonical binary64 text**: the value's own IEEE-754 bit
  pattern as exactly 16 lowercase hexadecimal digits (`2^63` is
  `"43e0000000000000"`). A JSON number cannot carry binary64 identity here,
  because `JSON.stringify` prints the shortest decimal that *round-trips* a
  `number` rather than the value it denotes — the exact binary64 `2^63` is the
  integer `9223372036854775808` and stringifies as `9223372036854776000`, a
  different integer — so semantic identity must not depend on any language's
  decimal rendering. The wire alphabet **is** the domain, so a decimal
  binary64 cannot hold, `9007199254740993`, has no wire representation at all:
  it cannot pass a `maximum` of `9007199254740992` and then be emitted
  unchanged, because it can never arrive. `decode(encode(x)) == x` holds for
  every value the domain can hold, so an answer or a bound can always be read
  back from the Event Journal or by a reconnecting client;
  `FiniteNumber::from_wire` is the one authoritative parse, and
  `protocol/app-server/number.ts` is the clients' one shared conversion seam
  (Web and TUI). `-0.0` is
  **canonicalized to `+0.0`** at construction, so one semantic value has one
  bit pattern and one spelling, and `"8000000000000000"` is refused as
  non-canonical the way `ExactInteger` refuses `"-0"`. The client's own
  refusal of an inexact decimal spelling — decided on the spelling, before any
  bound is consulted — is a statement of the domain for the human, never the
  enforcement of it. The bit-level form is internal to the protocol and the
  durable audit: a human always reads and types decimals, and an MCP server
  always receives an ordinary JSON number.
  `Integer` is the exact `i64` — the domain rmcp's `IntegerSchema` bounds
  already are — carried across the Runtime Client protocol as canonical
  decimal **text**, because a JavaScript number would round every value above
  `2^53` and leave a published question no client could answer. It is parsed
  back to `i64` exactly once, by the runtime, which accepts an optional `-`
  followed by ASCII digits and refuses `1.5`, `1e3`, `+1`, `-`, `NaN`,
  `Infinity`, `12abc`, and anything outside `i64`.
- **An omitted Text answer and an explicit `Text("")` are different facts.** A
  submission may leave a question unanswered, and that is not the same as
  answering it with the empty string. The empty string is legal whenever the
  question declares no `min_length` or a `min_length` of `0`, and it reaches a
  required MCP string property as `{"action": "accept", "content": {"field":
  ""}}` rather than as the `decline` an omitted required property produces. A
  positive `min_length` refuses it exactly as it refuses any short answer. A
  client must therefore carry answer **presence** independently of draft
  length; inferring it from `length > 0` collapses the two facts and makes an
  intentional empty answer unsubmittable.
- **A choice answer names an option index, never a display label.** A label is
  presentation and may be duplicated, reserved, or forged; the canonical
  identity on the wire and in the Event Journal is the zero-based index into
  the question's own options. Two options a human could not tell apart are
  still refused deterministically, because that ambiguity is real even when
  the wire is not.
- **Every Questionnaire carries canonical requester identity.** The requested
  fact, the live request, the Runtime Client projection, and the durable
  subject all carry `InteractionRequester { tool_id, tool_name, origin }` —
  registry-resolved facts, never a display string and never an MCP SDK value.
  A Runtime Client therefore names the MCP server that asked without inferring
  anything, and a native `ask_user` prompt (`ToolOrigin::Builtin`) is never
  labelled as MCP. It is orthogonal to `InteractionSource`: where an
  interaction came from and who requested it are two independent facts.

Two ordering rules hold:

- **Durable before questionnaire.** The requested fact commits before rustX
  releases the complete questionnaire to a user-facing client, in the same
  critical section that admits
  the pending entry. A failed commit publishes no prompt and fails closed as
  an internal publication failure, so no audit record exists
  for a question no user saw.
- **Approval settles before execution authority.**
  `InteractionSettled(Approved)` is durable before `ToolExecutionStarted`,
  which is durable before the external side effect. The settled fact also
  commits before the responding client learns its response was accepted, so
  the user-facing approval response cannot race ahead of durable evidence that
  the approval existed. A failed settled audit or reliable settled-route
  delivery is a runtime/control failure: it never becomes `Unavailable`, never
  rewrites the coordinator's selected outcome, and cannot release the Agent
  Loop into ordinary continuation under a broken supervision path.

Denial semantics are unchanged: a denial remains the canonical denied
`ToolResult` and gains a matching `Denied { reason }` audit fact. A submitted
questionnaire retains the canonical normalized answer set as evidence while
the ordinary tool result carries the bounded answer projection to the model.
A decline is a successful result with `cancelled: true` and an empty answer
list; attempt cancellation is still `ToolExecutionStatus::Cancelled`, and
provider unavailability remains a failed result.

**A historical `Approved` interaction is audit evidence only. It never grants
execution authority after recovery/restart.** Recovery has no interaction
dimension: it takes the attempt identity watermark these facts carry and
nothing else, reconstructs no waiter, republishes no prompt, and never treats
an old approval as permission to execute. A call whose `ToolExecutionStarted`
is absent is a call that never started, and it receives the ordinary
cancelled pre-start (`BeforeStart`) canonical result slot. After restart the historical
identity is durably spent in both directions, so current semantics must reach
a new live approval under a new identity.

Payloads are bounded. A Questionnaire subject is stored by value (the
questionnaire contract bounds every question, option description/preview, and
answer string); an Approval subject names
call/tool identity and the policy reason by value and pins the exact
model-issued argument value by SHA-256 digest, which the canonical `ToolCall`
already stores by value. The digest is taken over the canonical `ToolCall`
arguments precisely so the pin is verifiable from durable state alone —
otherwise the audit would name a value no durable record contains.
Keypresses, focus changes, editing state, and TUI presentation details are
never interaction facts.

Native configuration application publishes independently valid, complete units.
The source/application fence and runtime gate order publication against new input
and Attempt capture. Prepared context, capability and model candidates commit
automatically at the Session's safe boundary under the admission lock, fenced by
the scope's desired application epoch. Existing Attempts and every derived request,
Tool batch, child and Workflow retain their captured immutable configuration.
Session bindings survive runtime unload/load within the process. See
[configuration application](configuration.md#save-and-automatic-application).

The one control-capable Runtime Client attachment is the 0.1 interaction
provider; read-only inspection attachments never provide interaction
authority. If no control provider is present when an `Ask` is published, the
coordinator returns `Unavailable` and approval fails closed as `Denied`; if
`ask_user` cannot find the same provider, it returns an explicit failed
ToolResult. No interaction path hangs or fabricates an answer.
Detach/EOF/TUI exit never fabricates Allow, Deny, or cancellation for an
already-published request. A later control attachment may answer still-live
state, which it reconstructs from the authoritative snapshot and cursor
projection.

### Questionnaire and `ask_user`

`ask_user` is one ordinary foreground-only Tool (Issue #544 matrix: Allow in
every mode). Its answer is not a Tool Approval token. Its model-facing input
is a single closed root object with required `questions`:
1–4 questions; each has required `question` (1–4096 Unicode scalar values),
`header` (1–16), 2–4 options, and optional `multi_select` (default false).
Each option has a non-empty `label` (at most 60 scalar values) and
`description` (at most 1024), plus an optional non-empty Markdown `preview`
(at most 8192); custom answers are at most 4096. Previews are valid only for
single-select questions. Related blocking questions are grouped into one
invocation.

The model-facing schema contains no generation-facing regex for `question`,
`header`, `label`, `description` or `preview`. Removing those patterns does not
relax the native normalizer or shared Questionnaire validator: whitespace-only
text, duplicate question text, duplicate labels, reserved custom-answer labels
and invalid preview modes remain rejected before executor entry. Conflict
diagnostics identify both zero-based paths and a correction without echoing
authored values. Native argument diagnostics have an explicit UTF-8-safe byte
bound; the ordinary model-facing result projection also enforces its existing
output budget.

Every rejected committed call still owns exactly one failed canonical result
slot in original call order. It creates no pending questionnaire or requested
fact. The next model request carries that result and renders the failure from
`status.error`, without copying it into tool-owned content or inserting user
messages. Only a subsequent model proposal can supply corrected arguments;
validation rejection schedules no automatic re-execution.

Those are the **tool's** authoring bounds. The runtime-owned contract is the
typed question vocabulary: `ask_user` maps `multi_select: false` onto
`SingleChoice { options, allow_custom: true }` and `multi_select: true` onto
`MultiChoice { options, 1..=options.len(), allow_custom: true }`, so the
custom-answer row is a declared property of the request rather than an
unconditional client behaviour. Because those questions declare
`allow_custom: true`, the client still always adds the `Type something.` row,
and `Other`/`Next` remain reserved for exactly those questions. The model does
not send `allow_free_text`.

The client sends one typed whole-questionnaire response containing only
question indices and typed decisions, and a choice decision names an **option
index**, never a display label. Answers may be partial and are normalized into
question order and canonical option order. One invocation publishes exactly
one `InteractionCoordinator` questionnaire interaction and one durable
requested fact — carrying the built-in `InteractionRequester` of `ask_user`,
which no client can mistake for MCP — followed by exactly one submitted,
declined, or attempt-cancelled settlement. A decline succeeds as
`{"cancelled":true,"answers":[]}`; attempt cancellation and provider
unavailability remain distinct runtime/tool outcomes.

### MCP multi-round-trip tool calls (Issue #242)

MCP `2026-07-28` (SEP-2322) lets a server answer `tools/call` with an
`InputRequiredResult` instead of a `CallToolResult`. In rustX that answer is
an **intermediate state of the already-admitted ToolInvocation**, never a
terminal `ToolResult` and never a new invocation:

```text
1 model ToolCall
  = 1 rustX ToolInvocation
  = 1 execution identity (ToolCallId / ToolInvocationId / ToolExecutionId)
  = N bounded MCP rounds
  = 0..N runtime-owned Interactions
  = exactly 1 final ToolExecutionResult
```

The finite state machine is:

```text
Calling(round N)
  -> Final(CallToolResult)       terminal
  -> Failed                      terminal (protocol/deterministic diagnostic)
  -> Cancelled / TimedOut /
     OutcomeUnknown              terminal (existing MCP settlement rules)
  -> InputRequired(request_state, input_requests)
         |
         v
     one bounded runtime Questionnaire (InteractionCoordinator)
         |
         v
     Calling(round N+1), if N+1 is within the bound
```

Ownership is unchanged by MRTR: the Agent Loop owns invocation admission,
cancellation, and terminal settlement; `InteractionCoordinator` owns pending
human interaction and its settlement; the MCP adapter owns protocol
translation and the opaque continuation state; provider adapters are
uninvolved and never see `InputRequiredResult`.

- **One interaction mechanism, not two.** The MRTR path consumes the same
  crate-private `QuestionnaireRequester` the native `ask_user` tool uses. No
  `Arc<InteractionCoordinator>` is exposed on `ToolExecutionContext`, no
  generic public interaction capability exists, and a third-party
  `ToolExecutor` still observes only `ExecutionCancellation`.
- **Elicitation is advertised per request, and only where it can be
  settled.** The connection handshake (legacy `initialize` and inline
  `server/discover`) keeps `ClientCapabilities::default()`, so rustX never
  claims support for the legacy server-initiated `elicitation/create`
  callback it does not implement. A `tools/call` on a `2026-07-28` connection
  additionally declares `elicitation { form }` in its own `_meta`
  (SEP-2575) **exactly when that invocation holds the runtime Questionnaire
  capability**. A detached background execution therefore advertises nothing,
  and an `input_required` answer to such an execution is refused with a
  bounded diagnostic rather than served by a fabricated waiter or an
  interaction attributed to an already-terminal attempt. Legacy connections
  receive no request `_meta` capabilities at all and behave exactly as before.
- **Sampling and Roots are never adopted.** A `sampling/createMessage`
  input request would let a server initiate model execution; a `roots/list`
  input request would expose host authority through a deprecated surface.
  Both fail the invocation deterministically, with no model call and no
  workspace disclosure.
- **The Elicitation form maps onto the typed question vocabulary, constraint
  by constraint.** rustX never emits an `accept` whose `content` has not been
  validated against every constraint of the requested schema it claims to
  support, and never claims to support a schema shape whose constraints it
  would then discard. So each supported rmcp schema field is either preserved
  and validated or refuses that schema instance: `string` becomes `Text` with
  its `minLength`/`maxLength` and a `date`/`date-time`/`uri` `format`
  (`format: "email"` is refused, because rustX has no faithful validator for
  it); `number` and `integer` become `Number`/`Integer` with their
  `minimum`/`maximum` translated as the **identity** — rmcp's own bound types,
  `f64` and `i64`, are exactly the canonical rustX domains, so no bound is
  widened, narrowed, or unrepresentable, and no MCP integer schema can declare
  an answer set no Runtime Client could satisfy — and an `integer` never
  accepts a fractional value;
  `boolean` becomes `Boolean`, whose canonical value is `true`/`false` and
  never a `Yes`/`No` display string; every `enum` shape (single-select,
  multi-select, titled, untitled, and the legacy `enumNames` form) becomes
  `SingleChoice`/`MultiChoice` with `allow_custom: false`, and a multi-select
  carries its `minItems`/`maxItems` into `min_selected`/`max_selected` where
  the shared runtime validator enforces them. `default` is an authoring hint
  rather than a constraint and is deliberately not pre-filled. URL-mode
  elicitation is refused: it is not a questionnaire. Impossible constraints —
  `minItems` above the member count, `minLength` above the rustX answer bound,
  an inverted range — refuse the schema *before* any interaction is published.
  Answers map back by **server-assigned request key**, never by position. An
  unanswered required property, or a whole-questionnaire decline, becomes the
  protocol's own `decline` action. Provider unavailability keeps the existing
  coordinator contract and is never reported as a human decline.
- **An unsupported schema and an invalid human answer are different
  failures.** "The server requested a schema rustX cannot represent" is a
  deterministic unsupported-feature failure of the invocation. "A human typed
  something the declared answer shape refuses" is an interaction-response
  refusal: the interaction stays pending until it is corrected or declined,
  and the MCP invocation is untouched.
- **Whole-payload validation precedes publication.** A round mixing
  supported and unsupported input requests, an oversized payload, or a
  schema rustX cannot represent fails before any prompt is published, so a
  user is never shown half an interaction that is about to be abandoned.
- **`requestState` is opaque and execution-local.** It is retained only for
  the lifetime of the invocation, echoed byte for byte, never parsed,
  reinterpreted, or re-encoded through a rustX schema, and dropped at
  terminal settlement. It never enters canonical conversation history, the
  model-issued `ToolCall` arguments, the Event Journal, or Goal/Workflow/
  Subagent durable state.
- **Bounds are fixed and rustX-owned.** `MCP_MRTR_MAX_ROUNDS = 10` counts the
  initial call as round 1, so a server may drive at most nine `input_required`
  continuations; the eleventh round is refused before its interaction is
  published. A round carries at most four input requests, a questionnaire at
  most four questions (the shared `ask_user` bound), `requestState` at most
  8 KiB, one round's input-request payload at most 64 KiB, and one
  continuation's `inputResponses` at most 16 KiB. There is no configuration
  switch and no generic limits framework.
- **The continuation dispatch frontier is the pre-dispatch cancellation
  checkpoint.** Observable cancellation there means no new round is
  dispatched at all, so a human response that lost the cancellation race can
  never create fresh remote ambiguity. Past that frontier, MRTR composes the
  existing MCP semantics unchanged: a correlated remote response wins,
  everything else is `OutcomeUnknown`, local request ownership is terminated
  and proven released, and a generation that violated the protocol stays
  poisoned. A correlated `InputRequiredResult` observed while cancellation
  has already won settles as a proven `Cancelled`: the round's remote
  outcome is known, and rustX will not start another.
- **Canonical history sees only `ToolCall` + final `ToolResult`.**
  Intermediate `InputRequiredResult`s, request state, input requests, and
  input responses produce no canonical message, no synthetic `ToolCall`, and
  no synthetic `ToolResult`. The Event Journal records the ordinary
  Interaction requested/settled facts of any Questionnaire a round published,
  because those are runtime execution facts — but they are audit evidence,
  never MRTR continuation authority. A process restart does not resume an
  opaque `requestState`.
- **Approval is evaluated once.** One model `ToolCall` is one
  `ToolExecutor::start`, and the whole MRTR lifetime lives inside that one
  call, so the pre-tool policy cannot run per round. Progress from every
  round reaches the same invocation's one `ProgressReporter`.

### MCP Tasks (Issue #243)

MCP `2026-07-28`'s Tasks extension (`io.modelcontextprotocol/tasks`,
SEP-2663) lets a server answer `tools/call` with a `CreateTaskResult`
(`resultType: "task"`). In rustX that answer changes only the **remote
execution state of the already-admitted `ToolInvocation`**:

```text
1 model ToolCall
  = 1 rustX ToolInvocation
  = 1 execution identity (ToolCallId / ToolInvocationId / ToolExecutionId)
  = 0..N bounded MCP rounds
  = 0..1 remote MCP task
  = 0..N runtime-owned Interactions
  = exactly 1 final ToolExecutionResult
```

A remote MCP task is **not** a rustX Scheduler job, background execution,
WorkflowRun, Subagent, Goal, Todo, durable runtime domain, second
`ToolExecutionId`, or canonical-history entity. The task id is
protocol/execution-local state owned by `tools::mcp`, living on the executor's
stack for the lifetime of one invocation.

The state machine is:

```text
Calling(round N)
  -> CallToolResult            terminal
  -> InputRequiredResult       SEP-2322 continuation: Calling(round N+1)
  -> CreateTaskResult          RemoteTaskActive, and no tools/call ever again

RemoteTaskActive
  -> tasks/get -> working          bounded cancellation-aware wait, poll again
  -> tasks/get -> input_required   outstanding keys only -> one Questionnaire
                                   -> tasks/update -> poll again
  -> tasks/get -> completed        ordinary MCP result projection, terminal
  -> tasks/get -> failed           bounded deterministic Failed, terminal
  -> tasks/get -> cancelled        remote protocol fact, terminal
  -> local cancellation/deadline   no further get/update; at most one
                                   cooperative tasks/cancel; OutcomeUnknown
```

- **Capability advertisement is a contract, and Tasks and Elicitation are
  orthogonal.** Every request of a `2026-07-28` invocation declares
  `extensions { io.modelcontextprotocol/tasks }` in its own `_meta`
  (SEP-2575), because rustX implements the whole client half of the extension
  and needs no human to do it. `elicitation { form }` is declared
  *additionally*, and only when that invocation holds the runtime-owned
  `QuestionnaireRequester`. A detached background invocation therefore
  advertises Tasks and not Elicitation, drives `working -> completed`
  normally, and fails a task that asks for a human with a bounded diagnostic
  rather than creating hidden pending interaction state. The legacy
  `initialize` and inline `server/discover` handshakes are unchanged, and
  legacy requests carry no `_meta` capabilities at all. The server side is
  enforced too: a peer that did not advertise the extension may not answer
  with a `CreateTaskResult`, and one that does is refused without being
  driven.
- **A task may be materialized by any round, and only once.**
  `InputRequiredResult -> Interaction -> tools/call -> CreateTaskResult` is a
  valid flow. After a task exists no `tools/call` is ever sent again, so the
  original call is never replayed and no second task identity can appear;
  every `tasks/get` must describe the same task id, and one that does not
  fails the invocation.
- **The poll loop is owned by the operation future.** No detached Tokio task,
  no timer that outlives the invocation, and no second deadline authority.
  Termination is the existing contract's: the invocation's cancellation
  signal and the generic Issue #204 deadline. `pollIntervalMs` is honoured as
  a hint with a 25 ms minimum floor and no maximum clamp (default 500 ms),
  including the first poll and polls after updates; `ttlMs` is remote
  retention metadata and is never treated as a local deadline. Another
  `tasks/get` is transport activity, never fabricated Tool progress.
- **One dispatch owner for four methods.** `tools/call`, `tasks/get`,
  `tasks/update`, and `tasks/cancel` share `dispatch_owned_request`: the
  pre-frontier rejections, the effect frontier, request-lifecycle admission,
  progress ownership, cancellation arbitration, the local release proof, and
  protocol poisoning exist once. The outbound ownership seam tracks task
  requests too, so an in-flight `tasks/get` or `tasks/update` over Streamable
  HTTP is a rustX-owned local participant that a cancellation terminates and
  proves released before anything is reported.
- **In-task input is the same interaction mechanism, not a second one.** A
  task's `inputRequests` are planned by the same `mrtr::plan_round` whole-
  payload translation, published through the same crate-private
  `QuestionnaireRequester`, and answered with the same typed mapping. There is
  no `McpTaskInteractionCoordinator`, no task-specific Questionnaire, and no
  `Arc<InteractionCoordinator>` on `ToolExecutionContext`. Sampling, Roots,
  and URL-mode elicitation remain unsupported.
- **An answered input-request key is answered once per task.** The
  acknowledgement of `tasks/update` is eventually consistent, so a later
  snapshot may legitimately repeat a key rustX already answered. Answered keys
  are recorded at the update *dispatch frontier* — before the request exists —
  and a repeat then publishes no second interaction and sends no second
  update, while a genuinely new key in the same snapshot is still processed.
  The set is bounded at 32 distinct keys per task.
- **Addressable abandonment owes cooperative cancellation.** rustX attempts
  at most one best-effort `tasks/cancel` when it stops driving an addressable
  active task: missing Interaction authority, unsupported input, local
  policy/representation failure, malformed task responses, cancellation, or
  deadline. A closed, failed, or poisoned generation, an unnegotiated Tasks
  extension, or an invalid/untrusted task id cannot carry this cancellation.
  Settlement never replays or resumes the task.
- **Task methods require their own result types.** `tasks/get` accepts only
  `GetTaskResult`; `tasks/update` and `tasks/cancel` accept exactly rmcp
  3.2.0's `TaskAckResult` (`resultType: "complete"`, optional `_meta`, no other
  fields). An unrelated successful result is a method/result mismatch, not
  an ACK or connection poison.
- **`tasks/cancel` is remote control, never remote evidence.** Even a valid
  ACK leaves the task outcome unknown; it never proves `Cancelled` or
  no-effect. It is distinct from `notifications/cancelled`, which cancels
  one in-flight JSON-RPC request and says nothing about the task.
- **After materialization, only a terminal task state is provable.** Every
  other outcome — cancellation, transport loss, a JSON-RPC error answering a
  task request, a malformed or self-contradictory snapshot — settles as
  `OutcomeUnknown` with a bounded diagnostic, because the remote task may
  still be running. A malformed snapshot fails that invocation only: the peer
  answered, so the generation is not poisoned and unrelated calls keep
  working. The task's own terminal states are provable: `completed` is
  projected through the ordinary MCP result path with `isError` preserved
  (task completion is not tool business success), `failed` is one bounded
  `Failed` carrying the protocol's correlated error, and `cancelled` is a
  `Failed` naming the remote authority rather than a fabricated local
  `CancellationReason`.
- **Foreground and background are orthogonal to remote tasks.** A foreground
  invocation stays foreground while it waits on a task and is never
  auto-detached; a background-admitted MCP tool drives its task through the
  existing background owner, with one detached identity and one settlement and
  no second background record.
- **Generation loss is fail-closed.** No task id is persisted, no `tools/call`
  is replayed, no generation is reacquired to keep polling, and no task is
  resumed across a process restart. A remote task may continue independently
  after rustX loses the connection, and rustX reports that honestly.
- **Canonical history sees only `ToolCall` + final `ToolResult`.** Task ids,
  snapshots, poll hints, and input requests produce no canonical message, no
  Event Journal domain state, no Message Ledger state, no SQLite schema, no
  Runtime Client protocol addition, and no TUI projection. The Event Journal
  records the ordinary requested/settled facts of any Questionnaire a task
  published, because those are runtime execution facts.

### Plugins and Conversation state

Plugins are closed Rust-owned capabilities configured by `agent.plugins` or a
complete named Agent's `plugins` table. All default off. `NativeAgentExtensions`
is the internal typed representation; it is not a dynamic plugin API.

Root composition belongs to the immutable configuration generation. A successful
capability publication applies Plugin configuration, Tool registrations, policies and context
contributors together. Each Attempt uses its admitted profile. Named Agents
compose independently, without a Root Tool or Plugin ceiling. Child scope
restrictions remain typed admission rules.

Todo and Goal current state belongs to the Conversation, not configuration.
Turning a Plugin off removes its model-facing capability and live presentation;
it does not rewrite canonical historical results or erase its domain state.
The native `effective_plugins` projection reports the published composition;
historical-only inspection does not invent current configuration.


### Runtime Client and TUI projection

The Runtime Client carries native interaction facts through typed
`interaction_respond`, `interaction_pending`, and `interaction_settled`
messages plus `snapshot.pending_interactions`. Snapshot-at-cursor followed by
subscribe-after-cursor remains the repair invariant. The TUI renders the
runtime-owned pending approval and Questionnaire and sends typed responses; it
owns no pending truth, tool execution, arguments, cancellation, or local
outcome state. Approval responses contain only `Allow`/`Deny`; Questionnaire
responses contain only question indices and answer decisions, with no Tool
identity or argument replacement channel. When multiple questionnaires are
pending, the overlay focuses the lexicographically-smallest questionnaire
`InteractionId`; ordinary editor input remains an inbound message, and
explicit commands can address approval or attempt identities. The TUI renders
both from authoritative projection state, sends typed responses through
App Server, and never suppresses or auto-answers them locally. Subagent
children project through `AgentUpdated` events and `snapshot.agents`;
since Issue #178 each entry also carries the child's latest-value live
activity `observation`, its redacted `execution_profile`, and `started_at`.
The TUI renders these as diagnostics from projection state and owns no
activity truth: the lifecycle `state` remains the only authority on whether
a child is alive, settling, or settled.

### Child conversation inspection (Issue #179)

The child's own conversation is the durable authority for its transcript and
execution history; the parent only references that conversation by
`child_conversation_id`.

Known conversation inspection resolves that identity to the best available
normal Runtime Client read path: the child's live Runtime Client projection
while its runtime endpoint exists, an explicit degraded/unavailable result if
the runtime is live but optional endpoint setup failed, or the same
conversation's durable authorities after the runtime is gone.

- **Identity is singular.** `child_conversation_id` is the only identity used
  to resolve a child's live or durable conversation. There are no transcript,
  inspection, task-history, or TUI-only child-history ids.
- **Canonical messages stay in the child.** Child messages are committed
  exactly once to the child Message Ledger. A Runtime Client inspector reads
  the child's bounded Runtime Client projection. It never commits observed
  messages into the parent Ledger or a subagent snapshot. WebUI and TUI own
  bounded loaded ranges and disposable byte caches; these are observation
  state, with no history authority. The existing canonical terminal delivery
  into the parent remains its one unchanged path.
- **Execution history stays in the child.** The child Event Journal and
  durable Request Snapshots remain the authorities for execution facts and
  model-request history. A running inspector attaches to the child's actual
  Runtime Client projection, including disposable model/tool/interaction
  state that may precede durable settlement. Offline inspection folds the
  durable facts into the normal Runtime Client read model without copying
  them into the parent Event Journal, creating a live cursor event, or
  exposing a subagent-specific history payload.
- **Terminal state remains durable.** Child settlement removes only the
  physical execution incarnation. The stable child store under the launch
  runtime root remains available
  for later inspection after success, failure, cancellation, interruption,
  or loss of the live process, to the extent the child state was durably
  committed.
- **Inspection is read-side only.** The live child endpoint admits a
  read-only Runtime Client attachment beside the one control owner; it cannot
  submit inbound, cancel, answer interactions, mutate models/Session state,
  execute tools, settle lifecycle, or shut down the child. The
  `RuntimeClientHost::new_durable` fallback owns no execution runtime,
  mailbox, provider, registry, or lifecycle control. Live attach linearizes
  at the successful local endpoint connection; durable attach linearizes at
  its bootstrap reads. Detach only releases the inspection client. It cannot
  change child progress, cancellation, settlement, provider/tool counts,
  journal ordering, terminal publication, or parent delivery.
- **Endpoint availability is not execution admission.** Failure to create the
  optional live inspection transport is a bounded diagnostic and does not
  cancel or otherwise alter a valid child execution. A disposable locked
  liveness marker distinguishes a live-but-uninspectable child from a dead
  child; it is local routing metadata only, never Ledger, Event Journal,
  model-context, parent transcript, or durable service-registry state. Once
  the child is reaped and the marker is gone, the same identity uses durable
  fallback.
- **Navigation is presentation state.** Parent/child frames, selection, and
  the current-conversation label belong to client presentation state. In the
  TUI, `Ctrl+Up`/`Ctrl+Down`
  selects a row, `Enter` attaches the exact child identity, and `Esc` returns
  to the existing parent attachment. Navigation writes no Ledger or Event
  Journal fact and makes no model request.
- **Observation remains independent.** The #178/#181 parent surface is
  identity + lifecycle + bounded live observation. That observation plane is
  disposable and is not reconstructed into history. The durable fallback does
  not replace or reconstruct it; running-child inspection reads the live
  conversation projection directly. The durable child conversation is the
  full transcript and execution-history authority. User inspection is not
  parent-model context transfer: opening a child does not enlarge the parent
  transcript or the next parent provider request.

### ApprovalMode control plane

`ApprovalMode` is runtime control state, defaulting to `Policy` and optionally
configured as `approvalMode` in current project/runtime settings. It is not
Session history, so resume uses current configuration and never restores stale
`FullAccess`.

The runtime maintains `effective_approval_mode` and
`desired_approval_mode`. While busy, a request changes only desired state; the
current attempt keeps its original admission mode. Repeated requests coalesce
to the latest desired value and idempotent requests do not advance the
revision. After terminal settlement, reconciliation commits before the next
attempt admission. Requesting `FullAccess` does not auto-approve a pending
Approval, activate disabled/excluded Tools, change execution ownership or
concurrency, or change authority.

These facts are independent:

```text
availability != activation != approval != approval mode != execution != concurrency
```

### Denied Tool Plane settlement and parallel calls

Denial is not executor failure. A denied call emits no
`ToolExecutionStarted`, creates no executor future, and settles exactly one
normal Tool Plane result slot as `ToolExecutionStatus::Denied { reason }`.
The resulting canonical `ToolMessage` preserves the original call identity.
For parallel batches, all individual policy/interaction decisions resolve in
canonical call order before any executor start frontier advances. A denied or
cancelled sibling never receives an executor future, and result slots remain
in canonical model-call order independent of response timing.

## Turn atomicity

A turn consists of one model response plus all tool calls and corresponding tool results from that response.

Inbound asynchronous messages may be accepted at any time but may enter model context only at a safe turn boundary.

## Conversation inbound boundary (Issue #22 / #63)

The conversation inbound boundary has one durable authority and one
process-local coordination seam:

```text
Pending Inbound Inbox   = accepted / not-yet-adopted inbound durability
ConversationInboundMailbox = process-local wakeup / coordination only
Message Ledger          = adopted canonical conversational facts
```

- one durable per-conversation inbound sequence domain (`InboundSequence`),
  owned by the Pending Inbound Inbox and shared by every producer provenance
  (Human, Runtime, Agent, Fleet, ExternalSystem); it is not the Event
  Journal sequence and is never allocated from it, and no producer or
  process-local mailbox may allocate a competing range;
- acceptance is the one linearization point: sequence allocation, pending
  persistence, and producer correlation/idempotency state commit in one
  durable transaction, and producer success is returned only after that
  commit. A failed acceptance exposes no successful sequence, no pending
  record, and no correlation. A successful acceptance and the coordinator's
  `shutdown` have one total ordering: the coordinator holds its one state
  lock across the lifecycle/shutdown decision and the durable acceptance,
  so shutdown linearizes either entirely before the acceptance (the
  acceptance fails with `Shutdown` and commits no pending item and consumes
  no sequence) or entirely after it;
- there is one inbound path, not one per producer. A trusted in-process
  producer may carry an extra **admission gate** — a subagent child's
  parent-authored guidance (Issue #193) additionally linearizes against that
  child's committed cancellation intent and its terminal seal inside the very
  same coordinator critical section — but it never gets a second acceptance
  point, a second sequence domain, or a second consumption path;
- the mailbox accepts only ordinary inbound messages
  (`InboundKind::Message`) that carry their persisted UTC timestamp;
  runtime compaction summaries are rejected at acceptance;
- a safe-boundary selection performs exactly one finite watermark-bounded
  non-destructive snapshot; adoption then atomically appends the selected
  messages to the durable canonical Message Ledger and removes their pending
  records in one transaction, so post-watermark arrivals are deferred to
  the next batch and a crash can never observe a pending record without its
  canonical commit nor a canonical message that remains independently
  re-adoptable;
- canonical adoption is the prepare → durable → install seam: every fallible
  in-memory condition (duplicate identity, already-active Surface identity)
  is validated before the durable adoption commit, the durable append and
  the pending removal share one transaction, and the in-memory install is
  then infallible under exclusive ownership. There is no window where a
  durable adoption has committed but the canonical in-memory conversation
  state may still reject it;
- the durable Message Ledger is the complete ordered canonical prefix: every
  canonical `MessageBlock` commit — adopted inbound `User` messages,
  `Assistant` messages, `ToolResult`s, context facts, and compaction
  summaries — appends to it in canonical order. It is never a filtered
  subsequence of inbound-only rows with intervening `Assistant`/`Tool` facts
  omitted, and a complete `ToolResult` sibling batch commits atomically in
  one durable transaction (a partial tool-result group can never become
  canonical);
- one message still produces one one-item batch, and every adopted item
  becomes its own distinct canonical `UserMessageBlock` in inbound sequence
  order — never concatenated, never delivered through an intermediate
  single-message request, and each adopted item keeps its stable
  accepted identity (message id, sequence, provenance, timestamp) rather
  than regenerating one at adoption or recovery;
- no drain may split an incomplete foreground tool-result batch: the safe
  boundary occurs only after every tool result of the turn is committed;
- cancellation before batch selection leaves the mailbox untouched; a
  drained-and-appended batch is never requeued, even when cancellation
  becomes observable after the append; the batch stays canonical exactly
  once and the generic pre-next-turn checkpoint prevents any further model
  turn;
- observable cancellation is checked before every model turn begins for
  every execution — the first turn and every continuation — regardless of
  mailbox attachment, mailbox contents, or provider protocol; when it wins,
  no `TurnStarted`, no `ModelRequestStarted`, and no adapter invocation
  occur, and the attempt settles cancelled. Mailbox attachment adds only the
  mailbox-safe-boundary cancellation-before-selection rule; it does not
  control generic cancellation timing;
- an empty safe-boundary snapshot permits the attempt to settle; a later
  enqueue never reopens or reclassifies that attempt;
- terminal failure paths never drain the mailbox: pending items remain for
  later conversation processing, and idle attempt creation for them is not
  implemented by the mailbox contract;
- the durable store binds itself to exactly one `ConversationId` on first
  creation and enforces that binding on every reopen: opening a database
  created for conversation A under conversation B fails typed with
  `ConversationStoreError::ConversationIdMismatch` and mutates nothing. The first
  `initialize` atomically establishes the conversation's immutable
  bootstrap initial-history identity (exact message count and content
  digest); every reopen must re-supply an initial history **exactly equal**
  to the original one — neither a shorter prefix nor an empty replacement of
  a non-empty bootstrap is accepted (`InitialHistoryMismatch`), and an
  explicitly empty bootstrap is recorded distinctly from "never
  initialized". The boundary is never inferred from the current Ledger, and
  a canonical Ledger without its bootstrap identity fails closed. A
  correlation retry with a conflicting semantic payload is rejected
  (`CorrelationConflict`) instead of silently returning the original
  acceptance;
- a durable Ledger append does **not** by itself imply a resumable runtime
  safe boundary: a Surface that ends inside an incomplete tool turn is not
  resumable as-is. A typed checkpoint cannot activate without its immutable
  content, Projection Head transition, operation receipt and actual local
  completion because those facts share one SQLite transaction. Since M9a (Issue #12) the incomplete tool turn is **repaired**
  from durable evidence at startup rather than refused, and the
  `recovery_safety` predicate is the checked post-condition of that
  reconciliation: `ConversationRuntimeError::RecoveryRequired` is returned only
  when the reconciled state is *still* unsafe, and it still preserves every
  durable fact and admits nothing. Live admission remains gated by the same
  incomplete-tool-turn check, so a failed tool-result batch can never be
  crossed by a later inbound batch;
- a durable storage failure in idle admission is never silently swallowed:
  one finite admission cycle owns an independent one-retry allowance for
  `select_pending_batch` and `adopt_pending_batch`. The first transient
  failure of either stage records a diagnostic, publishes a `DurableFailure`
  observation, and re-kicks the admission wake gate exactly once. Successful
  progress to the next stage does **not** erase an allowance already consumed
  in that cycle; a second failure of either stage before semantic completion
  moves the runtime into the explicit `DurabilityFailed` state (published as
  `DurabilityFailed` and projected to the Runtime Client as
  `RuntimeDurabilityFailed`) and no further re-kick is armed. The budget
  resets only when selection proves there is no pending work or when the
  selected batch is durably adopted, so alternating select/adopt faults
  cannot hot-loop. Two independent first failures still use their respective
  allowances and do not combine into a false `DurabilityFailed`.
  Non-transient failures — a semantic contract failure (a pending item that
  cannot be prepared for canonical adoption, an incomplete tool turn observed
  by the live admission guard) or an already-terminal durable failure (an
  active attempt's durable canonical-write failure, carried to the coordinator
  in the settled attempt result; an exhausted background terminal-publication
  budget, reported through the failure sink) — enter `DurabilityFailed`
  immediately instead of consuming a futile storage retry. In
  `DurabilityFailed`, accepted pending work remains intact, no attempt is
  admitted, and new durable mutations (`submit_inbound`, `model_set`) are
  rejected typed; shutdown and read-only inspection remain available;
- background ownership commits durably **before** the detached runner may
  begin: `commit_dispatch` writes `BackgroundExecutionCommitted` (execution
  identity, owning `ToolCall`, tool identity, frozen tool name) and only then
  releases the runner's start gate. A durable failure rolls the prepared
  dispatch back completely and returns `BackgroundDispatchError::Durable`, so
  no external side effect exists that the durable authority never recorded.
  The fact opens the `background:{execution_id}` lifecycle that exactly one
  terminal publication closes;
- background terminal settlement publishes its durable terminal inbound
  **before** the record becomes observable as terminal: the terminal
  candidate is computed first, the notification is durably accepted, and only
  then is the terminal lifecycle committed. After the executor returns, the
  registry retains the terminal candidate until settlement reaches a
  terminal outcome: a durable acceptance failure transitions the record to
  the explicit non-terminal `PublishingTerminal` state (never `Running` with
  a lost result and no runner), and the runner itself drives the production
  settlement continuation — exactly one registry-owned retry under the same
  exactly-once correlation, then, when the bounded budget is exhausted, an
  explicit failure report through the `BackgroundDurabilityFailureSink` seam
  that places the owning `ConversationRuntime` into `DurabilityFailed` while
  the candidate stays retained and observable. No runtime-owned execution
  can leave its production settlement path without either terminal
  publication or an explicit degraded outcome from its owning runtime. A
  standalone never-claimed registry may retain an observable
  `PublishingTerminal` candidate after its bounded budget is exhausted
  because no `ConversationRuntime` durability-health owner exists. An
  observable terminal settlement always implies the terminal inbound already
  obtained durable ownership.

## Subagent ownership (Issue #60)

A native Subagent is a durable child Agent identity. Each activation uses a
separate OS process running the real rustX semantic stack headlessly, supervised
by the owning conversation's `SubagentRegistry`. The plane composes the durable,
process, and message contracts above; it does not invent new ones.

The finite activation state machine is explicit: `Prepared` is private and has no
durable ownership; ownership commit opens `Running`; admission closure opens `Stopping`; explicit cancellation
opens `Cancelling`; physical settlement opens non-terminal
`PublishingTerminal`; durable terminal acceptance closes the lifecycle as
`Succeeded`, `Failed`, `Cancelled`, or `Interrupted`. A live child process or
IPC loss without a valid semantic terminal is `Interrupted`: the outcome is
unknown, not a model failure. Recovery uses the same canonical terminal
vocabulary when it reconciles a committed child whose process disappeared
before restart.

- **Identity is logical, never physical.** `AgentId` names the durable child;
  `SubagentId` is a finite activation identity with a
  conversation-scoped ordinal (`{conversation}-subagent-{n}`) allocated by
  the registry and reseeded above the durable watermark at recovery. A PID
  is never identity: process reattachment across restarts is impossible by
  construction, and the ordinal watermark never reissues an id.
- **The commit linearizes ownership.** `prepare` stages the child privately
  (spawned, composed, parked behind the start gate); exactly one `commit`
  linearization point — under the mailbox's running-commit section — freezes
  one timestamp, writes the durable `SubagentOwnershipCommitted` fact, and
  opens the `subagent:{id}` lifecycle. The record's `started_at` uses that
  same timestamp. The fact carries the frozen
  `(agent, definition_digest, profile_digest)` identity, so both the source
  definition a child started with and its effective execution profile are
  durable execution facts.
- **Start-vs-cancel has exactly one arbitration boundary.** The registry
  mutex linearizes child start-gate release against explicit cancellation:
  the command-handle install, the lifecycle read, and the synchronous
  start-gate release all happen inside one critical section. Cancellation
  committed before that section resolves the gate cancelled — the driver
  sends `Cancel` before `Delegate` and no child semantic work ever begins.
  Gate release committed first defines an already-started child, and any
  later cancellation is in-flight cancellation of it. There is no ordering
  in which cancellation intent commits before start release and the driver
  still sends `Delegate` first. A durable failure or a lost cancellation
  race rolls the staged child back completely (killed, conclusively reaped,
  runtime root removed) before returning, so no unrecorded side effect can
  exist.
- **Cancellation intent is canonical.** The registry commits the first
  semantic reason once. After the typed `Cancel(reason)` frame is delivered,
  the child settles as cancelled no matter what physical outcome follows; a
  result frame that arrives after the intent is absorbed is never
  canonicalized as success. Driver escalation after delivery (Cancel frame →
  SIGTERM → SIGKILL on the child's process group) preserves that cancellation
  and reason; an unproven process-control or containment operation remains an
  explicit infrastructure failure.
- **Child cancellation is runtime-owned, not observation-driven.**
- **Child cancellation is runtime-owned, not observation-driven.** The
  registry's committed `CancellationReason` travels through the driver's
  typed command and `ParentFrame::Cancel(reason)` into the child's ordinary
  `ConversationRuntime` one-shot cancellation intent through
  `cancel_current_or_next_attempt`: a current attempt's `AgentCancellation`
  is requested immediately, and a still-unadmitted attempt starts
  already-cancelled when the next admission consumes the intent under the
  one coordinator lock. `AttemptAdmitted` observation is evidence, never a
  control dependency — the frame is never queued behind observation
  delivery. The existing durable model-request-start frontier (M9b) alone
  decides whether a model request may start: cancellation before the
  frontier yields zero `ModelRequestStarted` and zero provider requests;
  cancellation after the frontier cancels the one in-flight request and no
  second model turn follows the settlement. The process driver transports
  the reason and never chooses it.
- **All model-visible communication is the message bus.** The child's
  answer reaches the parent through the parent's ordinary durable inbound
  path as a `UserSource::Agent` message with the deterministic message id
  `subagent-{id}-terminal` and the exactly-once producer correlation
  `subagent-terminal:{id}`. A success is authored by the child agent; a
  failure, cancellation, or interruption is a Runtime-authored notice —
  the durable authority enforces this provenance when the terminal fact
  commits. A successful report is always preceded — in the same durable
  transaction — by exactly one Runtime-authored terminal notice
  (`subagent-{id}-terminal-notice`, correlation
  `subagent-terminal-notice:{id}`) naming the stable AgentId and exact
  activation ID, plus the named profile. Repeated activations of one Agent
  publish distinct report correlations while retaining the same child
  conversation and canonical history. No model-facing generic execution handle
  is involved.
- **The Subagent Final Report Principle (Issue #192).** The successful
  semantic result is the child's complete final assistant report — never
  its intermediate messages, tool calls, tool results, reasoning, history,
  or live observation, and never a generated summary or transcript
  reconstruction. The child knows this because the runtime owns the rule:
  every native child Agent's `AgentProfile` System authority is the
  definition's user-authored instruction document composed with the
  runtime-owned final-report handoff instruction at the child composition
  boundary, so user-authored Agent TOML instructions need not repeat it and no
  provider adapter learns it. Workflow-owned children are exempt: their
  terminal protocol is the structured schema-validated `workflow_output`
  commit, which a free-form final-report instruction would contradict.
  Because the report body is byte-for-byte child-authored, the runtime
  never annotates it: every successful terminal instead commits one
  adjacent Runtime-authored terminal notice
  (`subagent-{id}-terminal-notice`, correlation
  `subagent-terminal-notice:{id}`) in the same durable transaction,
  ordered before the report, so the terminal report remains the last item
  of the publication. The notice carries exactly the model-actionable
  runtime facts of the publication — the durable Agent ID, finite activation
  correlation and the named agent — and, when terminal settlement retained
  changed isolated work, that retained semantic fact is folded into the
  same one notice rather than spawning a second message; a
  failed/cancelled/interrupted terminal folds the retained semantic fact
  into its existing Runtime-authored notice and carries no adjacent
  notice. The retained fact is semantic only: retained changes are not
  applied to the parent workspace, and no physical path or ref is
  model-facing.
- **The terminal publication is exactly once, through one durable
  authority.** The driver proves the direct
  child is reaped before it returns a physical outcome. The registry then
  freezes the terminal candidate (state, UTF-8-safe byte-bounded content,
  frozen timestamp), so every bounded retry rebuilds the byte-identical
  draft and an ambiguous commit resolves as the idempotent correlation
  retry, never a duplicate or a conflict. Every normal
  `SubagentTerminalPublished` fact commits through
  `accept_subagent_terminal` — the terminal notice (on success), the
  terminal report, and the terminal event in one SQLite transaction — and
  the generic `accept_inbound_with_event` transition rejects the payload,
  so no second path can publish a subagent terminal and bypass the
  contract; startup recovery interruption publishes through the same
  transition with the same identity contract. The parent terminal inbound plus
  `SubagentTerminalPublished` event must be durably accepted before the
  registry reports `Succeeded`, `Failed`, or `Cancelled`. Until that
  settlement, the record is `PublishingTerminal` and still consumes its
  capacity slot. The lifecycle key closes exactly once: a second terminal
  for the same child is a `TerminalViolation`.
- **Durability failure belongs to the owning runtime.** A first terminal
  publication error enters `PublishingTerminal` and receives the bounded
  production retry. Only exhausted retries invoke the
  `SubagentDurabilityFailureSink`; `ConversationRuntime` then enters
  `DurabilityFailed`, rejects new durable mutations, and the immutable
  candidate remains observable as unresolved. The sink is copied while the
  registry state is protected but invoked after that mutex is released, so
  the lock graph never contains `SubagentRegistry -> ConversationRuntime`.
- **DurabilityFailed is the fail-closed frontier for new ownership, not for
  settlement.** Once `ConversationRuntime` commits `DurabilityFailed`, no
  later conversation-owned durable semantic ownership commit may linearize:
  new subagent ownership and new background ownership are refused at the
  runtime-owned `DurabilityGate`, which the failure commit and every new
  ownership commit serialize on, so the two have one deterministic total
  order. The gate is not a projection of another health state: it **is** the
  single authoritative storage of the absorbing durability-failure fact
  (`DurabilityFailure { operation, diagnostic }`), committed through its one
  mutation API (`DurabilityGate::commit_failure`) and read by every reader
  — submit_inbound, model_set, attempt admission, the subagent and
  background registries, the shutdown diagnostic, and the observation.
  `ConversationRuntime` owns the durability *policy*; the coordinator keeps
  only transient admission-cycle retry bookkeeping, never a second
  failed-state authority. An ownership commit holds the gate across its
  durable write and record publication — a failure that wins first makes
  the commit refuse (the staged child/runner rolls back conclusively), an
  ownership that wins first is already durably owned before the failure can
  be published, and already-owned work (cancel, escalation, reap, terminal
  publication, drain, failure reporting) never acquires the gate and
  retains its full settlement authority. `DurabilityFailed` is a different
  dimension from `Draining`: a degraded durable authority and a
  shutting-down runtime stay separate, with separate permission sets.
- **Terminal provenance is durable authority, not caller repetition.** A
  `SubagentTerminalPublished` fact may claim only the exact
  `child_agent_id` in the earlier `SubagentOwnershipCommitted` fact for that
  `SubagentId`. A successful terminal must pair with
  `UserSource::Agent(child)`; failure, cancellation, and interruption must
  pair with `UserSource::Runtime`. The transition is semantically closed
  (Issue #192): before accepting anything, the durable authority binds the
  canonical event identity, the canonical report message identity and
  producer correlation, the state/provenance pairing, and the notice rules
  — exactly a success carries the runtime-authored terminal notice, with
  its canonical identity, correlation, and exact text, including the
  retained-workspace semantic fact precisely when the terminal resource is
  `Retained`, and never a success over an unresolved resource — and a pair
  retry must find both sides durable or neither. The SQLite compound
  transaction
  rejects mismatches before accepting either side. The ownership fact is resolved
  through its deterministic event identity (`subagent-committed-event:{id}`)
  and the unique `event_id` index — bounded time, never a journal scan —
  and the embedded `SubagentId` is defensively revalidated before
  `child_agent_id` is trusted as provenance authority.
- **The durable ownership identity is canonical.** A
  `SubagentOwnershipCommitted` fact has exactly one deterministic `EventId`
  derived from the very `SubagentId` embedded in its payload. The durable
  authority rejects a mismatched `EventId`/`SubagentId` pair at write time
  — no Event Journal row and no lifecycle opening — and revalidates the
  binding at terminal-validation time.
- **The subagent registry is validated at runtime construction with a real
  total order.** A `ConversationRuntime` accepts a `SubagentRegistry` only
  when its typed ownership domain matches the runtime — the same
  `ConversationId`, the same parent `AgentId`, and the exact same canonical
  mailbox (structural identity, never a file-path comparison). Construction
  first binds the canonical mailbox to the runtime's `Inactive` lifecycle,
  then performs the authoritative registry-pristine check under the
  registry mutex. A standalone child commit that wins before the binding
  makes the constructor reject (and rolls back every claim it acquired); a
  runtime claim that wins first makes later standalone child commits fail.
  The runtime never silently adopts a child started outside its ownership
  transfer.
- **Parent death is contained.** The parent holds the control channel; its
  death closes the child's stdin, and the child drains and exits without a
  result. Nothing polls PIDs. At recovery, a durably owned, never-settled
  child is classified interrupted — the honest unknown — and terminalized
  exactly once through the same identity contract and the same
  `accept_subagent_terminal` transition as the live path
  (`recovery_terminal_publication` reuses the live message id and
  correlation, so a live publication and a recovery publication are
  mutually exclusive by construction; an interruption is a Runtime-authored
  terminal message, so no successful-terminal notice accompanies it).
  Nothing is relaunched, replayed, or
  reattached.
- **Capabilities are deny-by-construction.** The child's `ToolRegistry` is
  exactly the Builtin set its named definition resolved to — never "every
  currently active native tool" — with no `subagent` and no `ask_user`
  registration, so recursion and headless-only surfaces are impossible by
  construction rather than by policy. The startup input is the typed
  `SubagentChildSpec` carrying the frozen `ResolvedSubagentSpec`; no
  temporary configuration file is ever written.
- **Parent-death containment is real-process tested.** Linux and macOS test
  the actual parent/child binary boundary with a provider response gate,
  hard `SIGKILL`, control-channel EOF, child exit, and repeated restart.
  The regression proves one `Interrupted` Runtime notice, no reattach, no
  replay, no fabricated success, and no child relaunch. Result and diagnostic
  bounds are bytes, not characters, and truncate only at a valid UTF-8
  boundary; Chinese, emoji, ASCII, and short-content cases are covered.

## Subagent live-activity observation plane (Issue #178)

A subagent has one lifecycle authority, one durable execution history, and
disposable live observation projections.

Observing a child must never enlarge parent model context unless the child
reaches the existing canonical result-delivery boundary.

The observation plane adds live activity visibility without creating a
second authority:

- **Lifecycle and activity are orthogonal dimensions.** The closed
  `AgentState` (Admitting/Active/Stopping/Inactive/Unavailable) and finite activation `SubagentState`
  remain distinct authoritative facts. Activity never decides whether a child
  can accept input, resume, or settle. `SubagentActivity`
  (`awaiting_activity`, `model`, `retrying_model`, `tool`, `compacting`,
  `waiting`) is a live-only projection of what the child is observably
  doing right now. It is never a lifecycle state, no lifecycle transition
  ever reads it, and any activity can coexist with any live lifecycle
  state — a `Cancelling` child may still project an in-flight tool
  execution or a scheduled retry.
- **The child owns the projection; the parent owns the read model.** The
  child Agent Loop produces the objective execution facts; a child-side
  projector folds its own drained `ConversationObservation` stream —
  inline in the serve loop, no forwarder task — into a
  `SubagentObservation`: a child-owned strictly monotonic `revision`, the
  current `activity`, a child-stamped `last_activity_at`, and cumulative
  `counters`. Publication crosses the child dispatcher's two delivery
  classes on two independent transports: a reliable bounded mpsc lane
  carries everything except `Activity` onto the fd 0 control stream, while
  one disposable latest-value watch slot is drained by a dedicated
  observation writer onto the fd 1 observation stream (subagent IPC
  version 28, frame kind 107). Reliable control traffic and disposable
  observation traffic therefore have independent backpressure domains: a
  stalled observation writer stalls only itself and can never delay a
  terminal `Result`, a containment `AnchorReleased`, or any other reliable
  control frame. On the parent side the process driver remains the sole
  owner of the control protocol; a dedicated observation receiver only
  decodes `Activity` frames into `SubagentRegistry::apply_activity` — it
  never settles, cancels, anchors, or journals anything, and observation
  transport EOF is diagnostics loss, never process or lifecycle evidence.
  `apply_activity` drops frames for a
  terminal or terminal-publishing record and frames whose revision does
  not advance the stored one. The registry read model (`SubagentSnapshot.observation`,
  `execution_profile`, `started_at`) reaches observers through the
  existing `SubagentObserver` seam, where the parent's
  `PendingObservations` applies the same split: one reliable FIFO for
  lifecycle and semantic facts, beside two disposable latest-value lanes —
  `SubagentActivity` keyed by subagent identity (a lifecycle push evicts
  a queued activity snapshot of the same subagent) and `ToolProgress`
  keyed by tool call (a settlement push evicts the queued progress of
  that call). At the Runtime Client boundary the projection surfaces
  through `AgentUpdated` events and `snapshot.agents`.
- **Agent details have one read owner.** Public status, collection pages,
  identity pages and selected values use the native registry at their captured
  collection cut. Projection owns its working snapshot, published snapshot and
  replay, but retains no redundant Agent detail source. Activity acceptance
  uses the current working activation/lifecycle/revision even when a native
  source-prefix gap delays publication. Another Agent's valid activity is
  never rejected solely because the collection generation advanced.
- **Only superseded observations are coalescible.** Lifecycle,
  cancellation, and terminal publication stay reliable and exactly-once;
  activity delivery is latest-value: a watch overwrite or a replay-ring
  eviction may drop a superseded observation, and a lagging consumer
  converges on the newest projection through `resync_required` and the
  next snapshot repair. Observation delivery or drop never determines
  terminality, and a child with zero observers or a stalled observer
  executes identically to an observed one — the watch publish can never
  block the child Agent Loop.
- **Settlement resets the projection to terminal-neutral.** The registry's
  terminal settlement sets the activity to `awaiting_activity` and bumps
  the revision, retaining the counters and the last-activity timestamp as
  the final record of what the child did. Activity frames arriving after
  settlement are dropped, and the lifecycle remains the only terminal
  truth.
- **Parallel tool executions project one deterministic bounded
  representative.** A parallel tool group can execute several foreground
  calls concurrently; the projector tracks every active call in fold-local
  state that never crosses the wire, while the wire activity stays bounded
  to one representative: the call that most recently produced an objective
  activity fact (start or progress) is visible, a completion removes and
  counts exactly its own call, and a visible completion falls back to the
  latest-started surviving call. The projection returns to neutral only
  when no active call remains, and stale progress of a settled call is
  ignored — it can never resurrect a completed execution.
- **The execution profile is safe by construction.**
  `SubagentExecutionProfile` is derived exactly once from the frozen
  `ResolvedSubagentSpec` model the child actually started with and carries
  only the effective model identity and the selected Model Profile — never
  credentials, endpoints, or provider internals. Every status and
  observation surface is diagnostics-only: the successful terminal answer
  has exactly one delivery channel, the canonical durable terminal inbound
  publication, and never appears in `detail`, in the activity projection,
  or in any snapshot field.
- **Nothing in the observation plane is durable.** No activity fact enters
  the Event Journal, a checkpoint, or any recovery input. After a restart,
  a recovered child projects the initial absent observation (revision 0,
  `awaiting_activity`, no timestamp) regardless of what it was doing
  before the restart. Activity is not execution history and must never be
  treated as recoverable.

## Continuable Agent message and activation arbitration (#411)

The native model-facing Agent has one durable `AgentId`, one child ConversationId
and zero or one current finite activation (`SubagentId`). `subagent` creates it;
`list_agents`, `send_message`, `wait_agent` and `interrupt_agent` are distinct
Agent-domain controls. They are not Job operations or action-tagged execution
routing. [Jobs and continuable Agents](jobs-and-agents.md) is the current contract.
Physical allocation ownership begins before an Agent activation's Reserved journal
fact. A pre-Reserved failure transfers the consumed allocation to registry recovery
before releasing admission; native proof, never handle drop, releases the resulting
availability/idle/drain fence. Destructive Session exclusion retains proof for all
consumed allocations even when no logical admission exists.

The registry mutex is the common arbitration boundary for Active delivery,
Inactive resume reservation, child admission closure, cancellation and terminal
transitions. Active means admission remains open. `SealRequested` acquires that
same owner boundary and changes Active to Stopping before `SealGranted`; the
process driver routes previously admitted FIFO guidance before granting the seal.
The child commits input through its canonical durable inbound inbox and drains it
at the next legal Agent Loop boundary. A send that loses closure sees Stopping,
never a hidden queue that restarts the Agent after settlement.

Inactive admission reserves one next activation; preparation is transient
Admitting and cannot create two live activations. The reserved input and frozen
Agent authority enter the same child conversation. A failed preparation releases
the reservation only after proven physical rollback and durable publication.
Unproven rollback retains the exact generation as Unavailable. Later activation IDs are distinct from the Agent and all prior
activations. Configuration reload or resource reconciliation cannot re-author an admitted Agent.

Interrupt captures one current activation, commits cancellation through the
shared physical-settlement substrate and returns the durable Agent to Inactive.
Wait captures one activation under the owner lock and never retargets to a later
resume. Inactive returns immediately. Admitting captures that reservation and
waits through commit or conclusive rollback; failed physical rollback reports a
settlement error. Interrupt can cancel that same reserved admission generation.
Neither a wait nor a control acknowledgement provides another final-report
channel. Canonical inbound publishes each activation's report exactly once.

Guidance tickets remain bounded, owned and cleaned under registry synchronization.
Child durable acceptance is independent of parent acknowledgement scheduling:
natural settlement cannot erase a committed acceptance. Explicit cancellation
and physical loss retain their honest outcomes; acceptance does not promise a
successful model turn after interruption. Workflow-owned finite AgentRuns remain
outside native Agent messaging because WorkflowRuntime owns their input/output.

Agent state is published only by `SubagentRegistry`, paired with the latest
activation under one lock and one semantic journal-publication receipt. Runtime
Client, App Server, TUI and WebUI install the pair atomically and never infer
AgentState from a finite activation. Listing captures all returned pairs under
one lock; live projection and a fresh status after that cut agree.

Only natural Completed may reopen because already accepted guidance needs another
turn. Failed, Cancelled, orphaned and Workflow-owned first terminals are final.
Accepted guidance survives in canonical child storage for later activation.

Logical outcome, terminal publication/value commit and physical containment are
independent. Workflow success requires all required dimensions; diagnostics name
the failed dimension. Interrupted plus later containment proof stays Interrupted.
Missing containment proof blocks Goal idle, resume and successful shutdown until
an explicit native reconciliation owner durably proves it. A historical boolean
is not itself a cleanup owner.

Admitting and Stopping are transient only while a concrete owner can settle.
Failed reservation, abandoned publication, terminal-unproven containment or
poisoned workspace yields Unavailable with a non-retryable typed settlement error.
The resume owner holds `LifecycleAdmission` through staging, physical rollback,
exact `RolledBack { physical_settlement_proven: true }` commit and publication;
Draining cannot release that guard or relabel proven rollback as unproven.

## Named Agent admission

See [Agent profiles](agent-profiles.md) and [CFG3 configuration](configuration.md).
User and Workspace definitions are complete named profiles. Resource identity
exists before selection; a higher malformed duplicate shadows the lower source.
Unused invalid definitions produce bounded ordered diagnostics. Admission of a
selected invalid profile fails with its typed diagnostic.

Root controls delegation through `agent.agents`. The child profile independently
selects Native Tools, external sources, Skills and closed Plugins. Missing child
model selection inherits the invoking Attempt's frozen effective model. Child
resolution never rereads current files, and preparation materializes only finite
admitted demand. Exact model/Tool/source/Skill bindings freeze before child
ownership commits. Global invocation policies remain global, not profile prose.


## Issue #145: external subagent capabilities and nested process containment

### Semantic authority versus physical realization

- **A subagent executes exactly the capability/resource identities frozen for
  its spawn, or it does not start.** The parent decides semantic authority;
  the child physically realizes exactly that authority using runtimes it owns
  itself. The child may validate and materialize a frozen identity, but it
  may never rediscover authority, substitute a newer resource, or expand the
  selected capability set.
- **The child has one Tool Plane.** There is no MCP subagent registry, no
  Python subagent registry, no Skill-specific Tool Plane, and no second
  capability model. The frozen selection becomes one ordinary child
  `ToolRegistry`.
- **The temporary #144 external-origin refusal is gone, not preserved
  alongside the new behaviour.** `SubagentStartError::ExternalOriginUnsupported`
  and `ResolvedSubagentSpec::external_origin_requirements` no longer exist.

### Selected-only materialization

- **The child materializes the frozen selected set and nothing else.**
  `prepare_selected_candidate` is a separate physical path, not the parent's
  discovery pipeline with a filter: no Skill discovery, no workspace Python
  discovery (a selected Python tool arrives as a frozen `python:<folder>` MCP
  binding), no "every configured server", and no activation-policy pass —
  the frozen set *is* the active set.
- **Only the required sources cross the boundary at all.**
  `ResolvedSubagentMaterialization` carries exactly the MCP server bindings
  the selection needs — a selected Python tool contributes its synthesized
  server's binding like any MCP server, and no Python store root crosses at
  all. An agent that selects one GitHub MCP tool has no second
  binding to widen to, so "connect only the required servers" is structural
  rather than a rule to remember.
- **A required externally sourced capability is never optional in a child.**
  Failure to realize one is a preparation failure, not an availability
  degradation, and it happens before the child answers `Ready` — therefore
  before any durable ownership commit. The child starts with exactly the
  authority it was authorized with or it does not start.
- **Resource authority is frozen independently of ordinary Tools.** A selected
  resource-only source contributes its typed identity and exact binding even
  when it contributes zero ordinary Tools. Child preparation verifies negotiated
  Resources support on its own required runtime before composing the native
  helpers. Missing bindings or removed support fail admission and settle all
  prepared siblings; an `Exact` Tool selection cannot inherit resource access
  from a parent or another selected source.

### MCP cross-process identity

- **The process-local MCP epoch is never cross-process identity.** An epoch
  stabilizes one process's catalog read; it cannot certify another process's
  generation. `MCP_TOOL_IDENTITY_V1` covers `server_id`, canonical name,
  description, canonical input schema, and the effective execution policy
  (execution/concurrency/approval). The wire frame is fixed-width: every
  component is a `u64` little-endian length prefix followed by its UTF-8
  bytes, so the digest never depends on a platform-width `usize` and two
  architectures derive byte-identical identities. A frozen byte-level test
  vector pins the frame byte for byte, so a framing change is a test
  failure, not a silent digest change.
- **Canonical JSON is rustX-owned.** Object keys are sorted recursively by
  rustX code rather than trusted to arrive sorted; array order is preserved
  because it is semantic in JSON Schema; strings are escaped by one rustX
  escaper; numbers use their exact integer form or the shortest round-trip
  decimal form. The digest never hashes a Rust in-memory representation and
  never depends on `serde_json`'s map implementation or feature flags.
- **The child verifies before it executes.** It connects only the required
  server, performs its own `tools/list`, derives the canonical identity, and
  fails child preparation if the definition is missing or changed. A
  child-local executor is constructed only after that verification, from a
  child-owned runtime binding: no parent executor, lease, transport handle,
  or process-local epoch is ever copied across the process boundary.

### Python store ownership

- **The managed Python store is one runtime-private preparation store, rooted
  at `<environment store>/python-tools`.** It holds `packages/<fingerprint>/`
  prepared states — each an immutable `source/` copy, the rustX-generated
  `pyproject.toml`/`uv.lock`, the `venv/`, and the rustX-owned
  `manifest.json` — plus the shared `uv-cache/` scratch directory. There is
  no shared/child-private split: a subagent child never opens this store.
- **Publication is atomic and reads fail closed.** A build stages in a
  sibling directory and publishes with one atomic `rename`; every read
  revalidates the manifest, the recorded identity inputs (fingerprint,
  package identity, fixed entrypoint, FastMCP pin, probed Python/uv
  identities, OS/arch), the frozen source digest, and the venv interpreter,
  and a state that does not verify is an explicit preparation failure —
  never a silent reuse, never a repair, never a "latest by name" fallback.
- **Build coalescing is process-local by construction.** The in-flight map
  behind one store is one `Arc<Mutex<..>>` inside one process, which is not
  cross-process synchronization; rustX does not add a cross-process lock to
  pretend otherwise. `uv-cache/` is shared within the store because uv
  supports concurrent readers/writers against one cache and owns its own
  locking — a statement about uv, **not** a claim that rustX's publication
  state is cross-process safe. The Issue #153 deterministic waiter/owner
  contract is unchanged and remains process-local.
- **A workspace is not prepared-state authority after resolution.** A
  selected Python tool crosses to a child only as the frozen
  `McpServerBinding` of its synthesized `python:<folder>` server; the child
  reconnects that binding and re-verifies the tool's `SourceToolIdentity`
  exactly like any MCP server. A workspace edit or a removed prepared state
  after the parent froze the binding fails child preparation closed instead
  of substituting a different server.

### Skills and frozen resources

- **Definitions and authorization are frozen; resource bytes are live.** The
  parent freezes the selected Skill IDs, normalized frontmatter versions, catalog
  metadata and effective source/location bindings. Children install them without
  discovery, file lists, content verification or copying. They cannot acquire a
  newly discovered Skill. Ordinary Native Tools read the actual host files under
  their existing execution/approval rules.
- **Discovery, capture and rescan never traverse Skill assets.** Only direct
  candidate identities and bounded frontmatter prefixes participate. Body and
  asset edits cause no Skill configuration application or Journal change fact.
  New definitions publish at the existing safe commit boundary.

### Child preparation

- **Cancellation, parent loss, or preparation failure before subagent
  ownership commit prevents durable child ownership and physically settles
  every staged resource.** External composition is cancellable owned work,
  raced against two authorities that are futures rather than polled mutable
  state: the invoking attempt's cancellation and parent control-channel EOF.
  Parent EOF is observable *while* composition is in progress, so a child
  never finishes a long MCP preparation for a parent that is already gone.
- **Child invocation cancellation and coordinator build cancellation have
  distinct scopes.** The invoking attempt's `ToolExecutionContext` cancellation
  derives the one preparation `CancellationSignal` (parent side), the
  `ParentFrame::Cancel` consumed during composition cancels the child's one
  preparation signal, and parent control-channel EOF is itself a physical
  cancellation authority that fires the same signal. That authority reaches
  each candidate-private MCP connect owner, including a synthesized
  `python:<folder>` server's supervised stdio launch, so connection cancellation
  is never inferred from a dropped future: the unit is physically cancelled and
  settled, and only then does the preparation outcome arrive.
  Python runtime-identity probes and fingerprint-coalesced uv lock/sync builds
  belong to their coordinator's conversation lifecycle. Cancelling one candidate
  prevents its private MCP continuation without cancelling a shared build needed
  by another candidate. Coordinator drain cancels those shared supervised units
  and retains their ownership until physical settlement.
- **Once pre-commit cancellation has won, `Ready` is impossible.** A Cancel
  event sets the child's preparation signal before any settlement decision;
  the guarded preparation path then refuses to publish a candidate from a
  settled preparation even when the external step races to completion, and
  the driver re-checks the settlement authorities after composition and
  settles the composed runtime instead of answering `Ready`. The parent's
  handshake arm is biased towards the cancellation too: an observable
  pre-commit cancellation can never become a startable staged child.
- **A settled preparation is not a startup failure.** The child never became
  owned; the parent settles the terminal from the child's physical outcome.
- **The cancelled rollback waits for the child to settle itself first.**
  After writing `ParentFrame::Cancel` the parent gives the child a bounded
  grace to finish its own settlement, then terminates, kills, reaps, and
  contains every retained anchor; the staged rollback removes the
  child-private runtime root. `SubagentRegistry::prepare` returns
  `SubagentStartError::Cancelled`, burns no durable ownership fact, and
  consumes no capacity.
- **Semantic child identity and physical spawn incarnation are separate.**
  Finite activation ownership and recovery evidence use `SubagentId`;
  durable Agent projections use the separate stable `AgentId`. A crash before
  `SubagentOwnershipCommitted` may make that semantic identity reusable after
  restart, but every staged spawn first creates a fresh, exclusively-created
  physical incarnation directory beneath
  the owned child Conversation allocation. The physical token is independent of
  the durable ordinal and is not user-visible semantic state.
- **Activation-local mutable state is incarnation-private.**
  The exact physical incarnation path is the `SubagentChildSpec.runtime_root`
  passed to the child and is the root for artifacts, diagnostics, and Skill
  copies. Canonical history remains in the stable child Conversation store
  across activations. A stale old incarnation may remain on disk while its process settles, but a
  later reuse of the same semantic `SubagentId` receives a different sibling
  path, so the old writer cannot contaminate the new child.
- **Physical-root cleanup follows the one child lifecycle owner.**
  Pre-commit rollback removes only the exact incarnation reserved by its
  `StagedChild`; the staged-to-live commit moves that same ownership into the
  child driver exactly once; terminal settlement removes only that exact root
  after direct and proven nested settlement. An unproven nested anchor keeps
  the old root fail-closed, and semantic grouping directories are never
  recursively deleted or reused as mutable authority.

### Nested supervised-process containment

- **A nested supervised unit may not cross its local start/ownership gate
  until the top-level parent has acknowledged retention of that exact
  containment anchor.** The acknowledgement is part of the ownership
  protocol, not telemetry. Before the ACK the inner supervisor never received
  `START`, so the semantic command was never spawned; after the ACK the
  parent holds the exact `pgid` and owns catastrophic containment for it.
- **One containment abstraction covers every supervised unit.** Native Bash,
  MCP stdio (a synthesized Python tool server's venv interpreter included),
  and the parent runtime's Python uv builds all enter the same `AnchorGate`.
  There is no `McpSubagentAnchor` or `BashSubagentAnchor`.
- **The top-level process is unchanged.** With no authority installed the
  gate resolves immediately, so the existing single-level lifecycle is
  bit-for-bit the same.
- **An anchor is released only against proven physical terminality.** An
  unproven settlement deliberately keeps the parent's retention alive, and an
  anchor is never removed merely because the direct child exited. Releases
  correlate by exact typed `ProcessUnitId`, never by ordering or approximate
  `pgid` matching.
- **A proven release is never silently dropped.** The release travels the
  one bounded dispatcher channel as an ordinary reliable `send`: bounded
  backpressure pends the releaser until the writer drains, and the parent
  removes exactly the retained anchor it reads. The release proof is
  carried through the channel, never re-derived parent-side.
- **Losing an anchor owner never manufactures terminal proof.** Dropping a
  `ProcessUnitAnchor` without an explicit proven-terminal release emits no
  `AnchorReleased` and retains the anchor — fail-closed containment, never
  an inferred settlement.

### Platform containment contract

- **The Linux containment prerequisite is established before the child is
  spawned.** A subreaper installed after the fact does not retroactively
  adopt orphans, so `spawn_staged` consults `ensure_child_subreaper` first
  and fails with `SpawnError::ContainmentPrerequisite` rather than claiming
  containment authority it does not have.
- **`contain_adopted_group` retains the anchor with `WNOWAIT` before it
  signals.** `StillAlive`/`Exited`/`Signaled` prove the numeric identity is
  still allocated and owned here, which is what makes signalling a cached
  `pgid` legal; `ECHILD` proves the anchor is not adoptable and the cached
  `pgid` is then never signalled and no terminality is claimed.
- **Non-Linux platforms report explicitly unproven terminality.** Without an
  orphan-adoption primitive an orphaned anchor reparents to `init` and
  containment reports `AnchorUnavailable`. That weaker contract is reported
  honestly and never fabricated into Linux parity.

### Staged versus live anchor ownership

- **The staged child owns its retained anchors, and the ownership commit
  transfers them exactly once.** Nested units may be created during child
  preparation, before any durable commit, so `StagedChild` owns the direct
  child process *and* the retained anchor set; both **move** into the driver
  task at the one ownership commit. There are not two independent ownership
  commits and no copied anchor set with ambiguous owners.
- **Rollback is not physically complete until every retained anchor is
  settled.** `StagedChild::rollback` kills and reaps the direct child and
  then contains every retained anchor, returning
  `RollbackError::NestedContainment` rather than reporting a rolled-back
  ownership decision while owned work may still be running.
- **A direct child reap is not proof of physical settlement while retained
  nested anchors are unresolved.** The driver task does not return — so the
  registry's counted lifecycle admission is not released and runtime drain
  cannot declare quiescence — until every retained unit is contained or
  explicitly reported unprovable. An unproven nested settlement never changes
  the child's semantic terminal but is appended to its bounded diagnostic
  rather than dropped.

### Child control transport

- **There is exactly one owner of each raw IPC transport.** On the fd 0
  control stream: one reader of the read half, one serialized writer of the
  write half, bounded in-process channels for every other owner, and
  explicit EOF propagation. The fd 1 observation stream has its own
  dedicated writer (child side) and receiver (parent side): a stalled or
  lost observation transport never delays reliable control traffic, and
  observation EOF is diagnostics loss, never process or lifecycle evidence.
  No Tool executor or supervised-unit owner ever locks, reads, or writes
  either `UnixStream`; there is no listener and no network service.
- **Anchor acknowledgements route by exact typed identity.** Two units with
  outstanding offers cannot open each other's start gates.
- **The subagent IPC version is 28 and there is no compatibility decoding.** A
  peer that does not speak exactly this version exits before composing
  anything. Version 28 includes canonical delegation acceptance and acknowledged
  admission reopening. Version 22 removed the independently authored absolute child runtime
  path: the child derives its private allocation from canonical `ProductRoot`,
  child `ConversationId`, and incarnation identity. Version 21 introduced
  canonical product-root identity for child lifecycle participation (Issue #254).
  Version 20 removed the inherited launch-scoped Agent Status
  configuration from `SubagentChildSpec` and carries the child's own frozen
  native Agent Extension composition inside `resolved` instead (Issue #256):
  root and named-role extension sets are independently authored, so this
  transport has no inheritance channel between them. The typed `Cancel` payload carries the parent registry's semantic
  `CancellationReason`; only pre-ownership preparation cancellation uses an
  absent reason because no child attempt exists yet. Version 9 moved the
  child→parent `Activity` frame (kind 107) carrying the latest-value
  `SubagentObservation` of the Issue #178 observation plane onto the
  dedicated fd 1 observation stream; version 10 adds routed interaction
  request/settlement/response frames and root-provider availability on the
  reliable fd 0 control stream. Version 11 adds a bidirectional
  publication-admission request/result pair: the parent answers the child's
  exact `InteractionRef` from the root host's synchronized control-attachment
  frontier before the child commits its requested fact. Version 12 replaces
  the conflated workspace path with explicit logical-child and physical-
  worktree facts. Version 13 carries the frozen definition-level
  whole-lifecycle execution deadline in `ResolvedSubagentSpec`; only the
  parent registry enforces it after ownership commits. Version 14 carries
  the parent's frozen generic tool execution-liveness deadline policy of
  Issue #204, inherited unchanged by the child runtime's foreground Tool
  lifecycle. Version 15 adds the parent-authored guidance envelope
  (`Guidance`) and the child conversation's authoritative acceptance answer
  (`GuidanceResult`) of Issue #193; the envelope carries a bounded message
  plus a transport correlation id and nothing else, so no launch authority
  is spellable on the wire. HITL traffic is never a control acknowledgement
  and never uses the disposable observation lane. Version 31 (Issue #462)
  replaces the child workspace snapshot with the frozen Session binding, one
  absolute path; a version-30 child or parent is refused at the handshake.

## Invocation overrides and frozen child contracts

`ResolvedSubagentSpec` is the complete immutable child contract. An invocation
may replace the supported Tool, Skill or Plugin dimensions as a whole, including
with an explicit empty selection. Missing dimensions use the named profile.
There is no generic Root Tool or Plugin ceiling and no recursive object merge.
Unknown references, unsupported child scope, invalid selections and impossible
materialization fail before ownership commits. Overrides cannot change global
execution/approval policies or create a persistent configuration layer.

The profile digest covers effective execution semantics. Canonical Tool identity,
model binding, Skill version and closed Plugin behavior are frozen before process
staging. Equivalent resolved profiles have the same digest; routing prose and
unselected definitions do not create execution authority. A steering message is
ordinary inbound task content, never a way to change that admitted profile.


## Issue #462: shared Session workspace binding

- **One binding, frozen at admission.** Every Agent and Workflow child runs in
  the Session's frozen execution binding: one absolute directory carried by
  `SubagentOwnershipCommitted.workspace` and `SubagentChildSpec.workspace`.
  Every later activation of the same Agent repeats it exactly; a resumed
  ownership fact with a different binding is rejected as invalid ownership.
- **No implicit Git, no copies.** rustX discovers, allocates, prepares,
  inspects and disposes no worktree, branch or copy for an Agent or Workflow.
  Explicit user Tool commands and independent Product Host Git features are
  unaffected.
- **Missing binding fails closed.** A missing or unusable binding fails the
  activation before any allocation, without falling back to another working
  directory or creating a replacement directory.
- **Effects are never rolled back.** Failure, cancellation, interruption and a
  rejected Review leave completed file effects in place.
- **Physical settlement is independent of the workspace.** Process containment
  and nested-unit proof gate resume per exact activation: a late proof for one
  activation cannot release a newer one, an unproven terminal or admission
  rollback keeps the Agent unavailable and the Session undeletable, and an
  unrecoverable publication keeps the Agent unavailable. In-process resume is
  arbitrated by the registry reservation (one winner); cross-process exclusion
  is the parent physical lease.
- **Retired formats are refused.** SQLite, child IPC, Runtime Client and
  App Server each refuse earlier stores or peers at their own version gate.
  Authoring a `worktree`
  table on an Agent profile or a `workspace` key on a Workflow is rejected.

## Subagent recovery-semantics conformance (Issue #138)

A subagent child runs the ordinary `ConversationRuntime`/Agent-Loop stack,
so the generic model retry (#134), model request deadlines (#135), tool
cancellation phases (#136), and unresolved-output carryover (#137) apply
inside the child unchanged. The parent subagent plane never owns any of
those concerns. These invariants are proven by driving a real child runtime
over the real control IPC behind the real registry/driver settlement path,
with deterministic in-process synchronization (durable-journal facts,
watch channels, a manual monotonic clock), plus one real-process test for
the launch-boundary policy inheritance.

- **Retry remains child-local.** A transient child provider failure uses
  the same Agent-Loop retry implementation as an ordinary primary agent.
  The parent receives exactly one terminal result; it never schedules a
  retry, never receives a retry attempt as semantic inbound, and exposes no
  retry ordinal, delay, or `retrying` lifecycle state. The parent durable
  journal of a retried child contains the ownership fact and one terminal
  publication, never a `ModelRequestStarted`/`ModelRetryScheduled` pair.
  Since Issue #178 a scheduled retry is additionally projected as live
  activity (`retrying_model`, then `model { retry }`) through the subagent
  observation plane: that visibility is a disposable read model only —
  never a lifecycle state, a journal fact, or an inbound — and changes
  nothing about retry ownership.
- **The frozen timeout policy is inherited, not re-enforced.** The launched
  child receives the parent runtime's effective frozen `ModelTimeoutPolicy`
  through the typed `SubagentChildSpec` and applies it independently to
  response-start deadlines, stream-idle deadlines, and child model-backed
  summarization during compaction. No parent watchdog wraps child provider
  requests. A model request timeout is an ordinary transient model failure
  that enters the child's generic retry when budget permits; a child
  summarizer timeout follows Issue #135 semantics and is never converted
  into generic primary-model retry.
- **The whole-lifecycle execution deadline is parent-owned cancellation.**
  After `SubagentOwnershipCommitted` and the `Running` record exist, the
  `SubagentRegistry` samples the runtime monotonic clock and owns one
  record-scoped deadline task. Expiry calls the same cancellation method as
  explicit cancellation. The registry mutex transition `Running ->
  Cancelling` is the cancellation linearization point: the first source owns
  the typed `CancellationReason`, and later sources cannot overwrite it.
  Physical driver cancellation, escalation, child reap and retained-anchor
  settlement remain unchanged. A terminal candidate
  instead commits `PublishingTerminal` under that same mutex, so success or
  another terminal state that wins there makes deadline expiry a no-op. There
  is no `TimedOut` lifecycle state, no second terminal publisher, no fresh
  deadline for a recovered terminal record, and no independent Agent Loop,
  provider, or process-driver deadline authority.
- **A named child is an ordinary conversation runtime.** Named-definition
  resolution freezes the full `ResolvedSubagentSpec` before launch, and the
  child-owned preparation/materialization boundary supplies the exact
  Builtin, MCP (managed Python packages included), and Skill identities. The named subagent then runs
  retry, timeout, tool-cancellation, terminal publication, and unresolved
  output carryover in its own ordinary `ConversationRuntime`/Agent Loop.
  Retry state, publication audit, and pending Carryover are conversation-
  local; a failed child activation exposes no partial model output to its
  parent.
- **Cancellation during retry backoff uses ordinary child cancellation.**
  Parent cancellation or runtime drain commits one first-winner
  `CancellationReason` in the registry and forwards it through the typed
  driver command and typed IPC `Cancel(reason)` frame into the child's
  ordinary cancellation authority. The process driver transports but never
  chooses the reason; parent and child remain separate authorities. The
  retry backoff loses the cancellation race, no next `ModelRequestStarted`
  commits, and the child settles `AttemptCancelled` with the same reason.
  There is no retry-specific control message or shared cancellation token.
- **Runtime drain during retry backoff preserves `RuntimeShutdown`.** A
  drain that wins while a child sleeps in backoff prevents any subsequent
  provider request, reaches quiescence by awaiting the child's settlement,
  and publishes the terminal with shutdown provenance (`the runtime is
  shutting down`). The semantic reason committed by the parent registry is
  the child's ordinary `AttemptCancelled.reason`; it is never rewritten to
  `UserRequested` merely because cancellation machinery woke the backoff.
  The first committed cause is authoritative and later cancellation cannot
  rewrite it.
- **Tool cancellation phases are unchanged in children.** The child runtime
  owns the phase fact: cancelled before the executor-start frontier
  commits `Cancelled { phase: BeforeStart }` with zero executor
  invocations; cancelled after commits `Cancelled { phase:
  DuringExecution }`. No child-specific `ToolResult` shape, rendering, or
  rollback claim exists.
- **Unresolved-output carryover never crosses the boundary.** The child
  conversation's pending pointer, publication audit, and rendering state
  stay in the child's durable authority. A retry-exhausted child may
  durably retain its pending pointer as child-local residue; the parent
  conversation never gains a carryover pointer and no parent model request
  ever contains child carryover content.
- **Failed children expose no partial output — structurally.** A
  retry-exhausted child activation reports only the bounded runtime-authored
  failure diagnostic. The parent-facing notice cannot contain partial
  assistant text, reasoning excerpts, proposed tool-call arguments,
  audit payload, or carryover projections, because the terminal-candidate
  boundary never transports them; this is a provenance boundary, not
  string filtering.
- **Process interruption is not provider retry.** A transient provider
  failure inside a live child is child Agent-Loop retry; a terminal child
  model failure is a child `Failed` result; unexpected child process/IPC loss
  without a valid semantic terminal is live `Interrupted`, not model
  `Failed`. It never schedules provider retry or automatically relaunches the
  delegated task. A process killed by driver escalation after an already
  committed cancellation remains `Cancelled` with that committed reason;
  physical escalation does not erase logical cancellation. If process,
  control, or nested-containment settlement cannot be proven, the explicit
  infrastructure failure path remains `Failed` rather than a clean
  `Interrupted` claim.
- **Exactly one parent-facing terminal publication.** Internal retries,
  timeouts, cancellation paths, and child-local carryover never weaken the
  terminal contract: each child ownership record publishes exactly one
  `Succeeded | Failed | Cancelled | Interrupted` result, and a
  cancellation arriving after terminalization cannot rewrite it. Parent
  cancellation and runtime drain have exactly one winning cause — the
  first committed intent owns the record's cancel reason and the loser
  cannot rewrite it.

## Issue #83: native YAML WorkflowRuntime

- **YAML is serialization only.** A discovered
  `.agents/workflows/<id>.yaml` deserializes into `WorkflowFileDocument`; only
  its executable `WorkflowDefinition` is compiled and validated once into an immutable `WorkflowProgram`, and is
  never interpreted by the execution path. The canonical filename is the only
  identity. Discovery and a YAML `name` field cannot grant admission.
- **Agent resources have two fixed ownership roots.** User resources live at
  `~/rustx/.agents`; Workspace resources live at `<workspace>/.agents`. Skill
  packages use `skills/<name>/SKILL.md` within those roots. User configuration
  rebinding never relocates resource roots or runtime storage. Runtime storage
  defaults to `~/rustx/runtime`, independently of Workspace identity.
- **Persistent workspace identity has an explicit Unix byte contract.** On
  Linux/macOS, hash the canonical workspace path's Unix-native bytes
  (`OsStrExt::as_bytes()`) with SHA-256 and encode the full digest as lowercase
  hexadecimal. Never use unspecified `OsStr::as_encoded_bytes()`, lossy UTF-8,
  case folding, Unicode normalization or a language/runtime hash. Symlink
  aliases converge through canonicalization; different Git worktrees remain
  separate. Moving a workspace changes identity, without automatic old-state
  migration or legacy lookup. Unsupported platforms have no implied encoding.
- **Global invocation policy uses typed User < Workspace overlay.** Approval,
  Native Tool policy, MCP Tool policy, context, deadlines, environment and child
  capacity are ordinary CFG3 configuration. Per-Tool/per-source policy objects
  replace atomically. Agent selection never overrides invocation policy. Process
  bindings and User-only `app_server` policy remain process-owned.
- **Project resource authority follows provenance, not absolute spelling.**
  Project-origin Subagent definitions, AGENTS.md and path-valued
  MCP command/cwd must resolve within the canonical Workspace. Traversal,
  absolute paths, symlink targets and external `--config` cannot widen that
  authority. Initial preparation rechecks frozen path authority; candidate preparation rechecks
  its candidate from pinned slots. Failed candidates never replace the current
  generation. Automatic project roots and instruction/Workflow reads follow the
  same rule. Host/CLI resources and execution paths remain separate authorities;
  this is not an OS sandbox. Skills follow the separate discovery and lazy
  Tool-loading contract below.
- **Canonical discovery establishes existence, never Agent authority.** Both
  roots supply Skills, named Agents, Workflows, MCP definitions and Python packages.
  For named Agents, Workflows, MCP and Python packages, Workspace reserves a
  same-name identity before parsing, replacing the complete User resource. A
  malformed Workspace winner never falls back to User. Skills instead select
  the first valid definition in Workspace-then-User discovery order and
  deduplicate aliases to the same instruction file. Skill file and directory
  symlinks may resolve outside collections; broken links and cycles are skipped.
  Unused malformed resources yield bounded ordered diagnostics; selected invalid resources
  fail typed resolution/admission. MCP/Python discovery has no materialization effects.
- **Skill selection is prompt visibility; loading stays lazy.** Root and named
  Agents independently select `"all"`, exact names, or `[]`. The system prompt
  enumerates selected names, descriptions and concrete absolute instruction
  locations. Bodies and supporting files are read lazily through ordinary Tools
  under their existing authorization rules. Visibility is not filesystem
  authorization. A package declaring `disable-model-invocation` remains outside
  model-facing prompt visibility.
- **Discovery and admission are independent.** Whole project Agents replace user
  Agents without merging instructions or capabilities. `agent.agents` and
  `agent.workflows` select delegation and Workflow invocation capabilities from
  admitted resources, warning and suppressing unavailable selections.
  Workflow YAML alone declares static Workflow Agent dependencies.
  Discovery never prepares Python packages or grants execution or approval authority.
- **One candidate publishes atomically.** Exact YAML loading, program
  compilation, profile admission, capability validation, and concrete
  Workflow Tool registration occur off-side. One publication boundary makes
  the generation visible; an invalid capability candidate preserves the previous valid
  generation. A run retains the immutable program snapshot it admitted.
- **The compiler establishes fixed finite block control.** Ordinary edges within
  every block are acyclic; only structured bounded Loop repeats a fixed body.
  There is exactly one
  explicit entry, no dangling references, duplicate ids, cycles, unreachable
  nodes, unterminated paths, incomplete Branch ports, invalid schemas,
  use-before-definition values, path-dependent unavailable values, or
  incompatible Return bindings. Workflow v1 schemas are a closed recursive
  vocabulary of `type`, `properties`, `required`, boolean
  `additionalProperties`, one-schema `items`, `enum`, and `const`; unsupported
  constraints and unprovable compatibility are rejected for every input,
  output, Agent, Tool, Parallel, and Loop schema. The node vocabulary is Agent,
  Tool, Branch, Parallel, Review, Loop, and Return.
- **Workflow-local data is explicit and typed.** Only committed
  JSON-compatible values and explicit artifact/reference identities cross
  nodes. An Agent's transcript, reasoning, diagnostics, provider/model
  identity, usage, timing, and parent canonical history never propagate
  implicitly. Agent tasks and Model messages are fixed text and explicit
  references; there is no interpolation or expression language.
- **Agent reasoning and control flow are separate.** Agent invokes one
  Workflow-admitted named Subagent profile with its frozen native resources;
  Branch consumes typed boolean/equality/composition predicates and chooses
  one successor. Parallel is a keyed finite set of lexical blocks using
  the same executor as the root, waits on native Subagent capacity,
  settles all admitted children, and reports
  failures in definition-key order. It never turns execution failure into a
  value.
- **Blocks own lexical data and Return.** Explicit inputs and committed local
  producers are the only readable values. Return completes exactly its block;
  only root completion can terminalize the WorkflowRun. Run-owned count/byte
  budgets never reset on child entry. Native child settlement precedes block
  terminal, which precedes Workflow terminal. Static definition paths and
  native execution instances are distinct. See the complete
  [WF-01 contracts and accounting points](workflow-programs.md).
- **`workflow_output` is the only successful Workflow Agent terminal.** The
  canonical Tool registry rejects the model-facing name for every ordinary
  Tool origin, so a Workflow child receives exactly one reserved protocol
  definition. The Agent Loop consumes it before ordinary Tool Plane dispatch.
  Schema validation and the value commit are one exactly-once transition;
  invalid output commits nothing and receives bounded feedback.
  Ordinary final Assistant text is not success. A mixed or duplicate
  terminal turn executes no ordinary side effect and commits no output.
- **Cancellation/output has one winner.** The output latch and native
  cancellation authority share an explicit linearization point. A later
  output is stale after cancellation; a later cancellation cannot rewrite a
  committed output. Workflow terminal settlement waits for all owned child
  work to reach native quiescence, and runtime drain proves zero owned active
  work.
- **Tool exposure is per Workflow.** Every `agent.workflows` id is one
  independent concrete Tool named by the configured id, with its description
  and input schema. There is no generic dispatcher and no implicit exposure
  of discovered Workflows or Subagents. Parent canonical history receives one
  bounded terminal Workflow ToolResult, not intermediate values or child
  transcripts.
- **Native authorities remain native.** WorkflowRuntime composes the named
  SubagentRuntime, frozen model/capability/Skill resources, retry/timeout,
  ExecutionPermissionMode / ApprovalMode, InteractionCoordinator,
  process containment, the frozen Session workspace binding, and physical
  settlement. It creates no child scheduler, permission system, TUI path,
  Tool Plane dispatch path, or second Agent Loop.
- **Events are facts, not state authority.** Ordinary Workflow lifecycle and
  join events use the existing Event Journal as explicitly best-effort
  observability with deterministic ids/order; an append failure cannot change
  control flow or terminal state. `WorkflowRun` owns dynamic values,
  progression, children, cancellation, and terminal settlement. A successful
  child’s validated value and native `SubagentTerminalSettled` fact commit as
  one durable compound transition; non-success uses the dedicated
  terminal-settlement transition. Neither creates a parent inbound delivery
  phase. A crash does not replay a nonterminal WorkflowRun; durable Workflow
  resume is intentionally absent. A future Canvas can edit the same canonical
  Definition without adding layout metadata.
- **Historical node activity requires a live owner.** A Workflow node admission
  without a durable terminal is `incomplete`, including recorded waits. Only
  the exact resident runtime, current published read cut and complete node
  instance identity may overlay running/waiting. Retained settled projections
  cannot create activity or overwrite a persisted terminal or an older cut.
  The overlay queries the complete immutable Workflow source retained by that
  publication; finite display headers cannot establish absence of activity.

## CFG3 configuration, resource and Session authority

The complete invariant and overlay matrix lives in [configuration](configuration.md).
Only bound User and Workspace `rustx.toml` files authorize configuration; only
their two fixed `.agents` roots define resources. Workspace replaces complete
same-name identities even when malformed. There is no trust gate, ancestor merge,
legacy reader, or fallback from an invalid higher object.

Providers and Models are independent named domains. Atomic overlays never splice
credentials, Tool policy, Plugins, model selections or runtime policy members.
Root and named Agent capability selection is independent of global invocation
policy. Plugins default off. Skills select prompt visibility, not filesystem ACLs.

Discovery performs no MCP connection/Python preparation. Finite admitted demand
enters existing lifecycle owners. Named omitted model inherits the invoking
Attempt's frozen model. Root delegation is its explicit Agent allowlist, never a
Root Tool/Plugin ceiling.

Independent admitted MCP and managed Python preparation shares a fixed bound of
four per coordinator across candidates and package/connection phases. Completion
order never determines registrations, availability, diagnostics or publication.
Candidate cancellation races each pending semaphore acquisition. Unstarted
sources leave the queue without waiting for unrelated candidates to make
progress; they start no probe, build or MCP connection and release no occupied
sibling permit. A wholly queued candidate settles and releases its counted
admission independently of occupied sources. Started source futures keep
their slots and counted ownership until physical settlement or candidate
transfer. An in-flight catalog reconnect is never stopped by dropping its
connection future.

The existing fingerprint-keyed Python store has one coordinator-lifetime build
domain. Its runtime probes and physical builds observe the coordinator's
conversation cancellation root. Dropping candidate A leaves a shared build
available to candidate B; A waits for its admitted build work to settle and then
refuses its own private MCP continuation. B may complete with a Ready, usable
source from that one physical build. Conversation-wide drain cancels the shared
build owner, starts no queued work, and retains source permits and lifecycle
admissions until every supervised unit physically settles. Required child
failure settles every successful sibling without publishing a partial registry.
The epoch-before/list/epoch-after check and atomic commit epoch validation remain
the authority for rejecting stale MCP candidates.

Native configuration application publishes independently valid, complete units.
The source/application fence and runtime gate order publication against new input
and Attempt capture. Prepared context, capability and model candidates commit
automatically at the Session's safe boundary under the admission lock, fenced by
the scope's desired application epoch. Existing Attempts and every derived request,
Tool batch, child and Workflow retain their captured immutable configuration.
Session bindings survive runtime unload/load within the process. See
[configuration application](configuration.md#save-and-automatic-application).

```text
ConfigurationApplication publication is configuration-domain state.
A superseded candidate never commits after a newer desired application.
Every committed binding change records exactly one configuration_applied fact.
Runtime Client snapshot identity is never a configuration invalidation signal.
Ordinary streaming Runtime Client deltas cause no Session-configuration RPC.
```

See [Automatic Session configuration commit](app-server-protocol.md#automatic-session-configuration-commit-v63).

Session/Node/Conversation/ToolExecution identities are typed UUIDv7, allocated with
collision/no-overwrite checks. Semantic order uses explicit metadata. The fixed
process runtime root owns Session/Conversation directories, one SQLite store per
Conversation, and retained foreground/background Tool output outside OS temp.


## Capability immutability

An attempt sees one immutable capability revision for its entire lifetime.
M6 makes this operational: one `AgentExecution` holds one RAII attempt
capability lease (`src/capabilities`) pinning one immutable
`CapabilitySnapshot` (revision, immutable ToolRegistry handle, immutable
Skill snapshot/catalog with `SkillId` + `SkillVersionId` bindings and the
effective ToolEnvironment) for the complete lifetime of the attempt. There is no
capability-free execution constructor, and no model turn re-discovers
Skills.

M6 quiescence is exactly: **a capability activation/commit is legal only
when there are zero active attempt capability leases for that
conversation.** Conversation-owned detached background executions do not
hold attempt leases and never block a capability commit.

- Attempt lease acquisition and candidate capability commit serialize
  through the same synchronization boundary: acquisition wins first →
  the admitted Attempt retains the old complete snapshot; publication wins first
  → the next independent Attempt captures the new revision. There is no unchecked window
  between the deciding quiescence observation and the active-snapshot
  swap, and no sleep-based coordination.
- A candidate may be prepared independently (Skill discovery and optional
  source preparation); only its activation respects the
  commit boundary. An identical rediscovery/preparation is a no-op that
  never fabricates a new revision; a candidate prepared from an obsolete
  base revision is rejected as stale.
- The no-op equivalence covers the executable identity, not only the
  model-visible contract: a candidate is a no-op only when the tool
  definitions, available catalog, Skills, **and** the
  effective frozen MCP server bindings are all equivalent. A changed
  executable binding — a configured server whose command/args/env/cwd/
  endpoint/headers/policy changed, or a managed Python package whose
  source edit moved its prepared state to a new fingerprint-keyed
  directory (a new synthesized launch program) — is a real publication
  even when the model-facing `tools/list` schema is byte-identical; after
  a successful commit, newly admitted executions use the new executable
  generation, while an already-admitted execution keeps its old
  generation until its leases settle.
- Failed preparation or commit leaves the current active revision
  authoritative.
- `CapabilityRevision` and `SkillVersionId` remain distinct identities: a
  description-only Skill change yields a new Skill version and a new
  capability revision. It does not change the effective tool environment.
  Managed Python package fingerprints are a separate identity owned by
  `src/tools/python.rs`.
- Native Agent Bash, Workflow Bash, and Subagent Bash inherit the launched
  host environment, then the configured `[environment]` overrides, then the
  Workspace `.venv` when it is ready. The command environment is frozen
  before permission approval and is not recomputed when a background command
  starts. Managed Python, manual terminals, generic `command/exec`, and MCP
  keep the fixed `child_environment` baseline. Skills do not change either
  environment. Workspace Python preparation never deletes or rebuilds an
  existing `.venv`. `uv` is optional for reuse and must be at least 0.10.0
  to create a missing environment. Preparation belongs to process/host drain,
  not transport lifetime. The original root identity and one validated input
  generation authorize physical work and Ready publication. Creation rechecks
  its target after acquiring capacity, and uv selects over all root version
  constraints. An existing empty directory is never initialized. Physical programs
  inherit that Owner's cancellation signal. Command environments travel in
  private snapshots retained through settlement, not an aggregated OS
  environment string. UI Workspace registration persists metadata only and
  no longer schedules Python preparation through `HOME`; Server startup
  never consumes `HOME` workspace-preparation handoff files. See
  `docs/execution-environment.md`.
- Skill, native-tool, and MCP capability mutations (a Python tool package's
  included, since it is an MCP source) in a live product
  runtime occur through native configuration coordination. Complete preserved
  closures can publish while old Attempts retain their leases. After the runtime claim,
  the ordinary `CapabilityCoordinator::commit` API is rejected; only the
  runtime's private resource-publication authority can advance live
  capability state.
- The immutable `CapabilitySnapshot` carries the physical MCP lease authority
  for its paired generation. Attempt leases acquire from that snapshot, never
  from a later mutable coordinator-current MCP vector.
- MCP retirement is semantic ownership, not an `Arc`-counting accident:
  candidate ownership transfers only at publication, superseded generations
  remain owned while attempt/background leases exist, and only proven
  physical settlement permits registry reclamation. A
  `PhysicalSettlement` failure is retained as terminal evidence, fences
  healthy runtime continuation, and is reported after the committed new
  generation; it is not converted into a pre-publication preparation failure.
- MCP `PhysicalSettlement` failure is persistent runtime fencing authority even
  while the runtime is inactive. Retirement-registry callback installation
  replays pre-existing failures. MCP PhysicalSettlement failure publication
  and the `ConversationLifecycle` transition to `Draining` are one runtime
  coordinator linearization point: the callback's single coordinator
  critical section publishes the persistent failure latch, performs current-
  attempt cancellation arbitration, and closes healthy lifecycle admission
  before releasing the coordinator lock. The latch is diagnostic/admission
  evidence retained by the coordinator; `ConversationLifecycle` remains the
  generic gate for inbound, attempt, compaction, adoption, interaction,
  background, and subagent semantic ownership. There is no interval after
  the authoritative failure transition in which the runtime is still
  healthily `Running`. Activation therefore cannot reopen a failure-fenced
  runtime, and a background-late settlement failure uses the same atomic
  failure-drain transition. A generation's close completion becomes
  observable only after its generation state, registry evidence, fencing
  callback, and lifecycle-admission release are complete. Native application state
  and ordinary runtime health report post-publication retirement failures.
- The broader runtime-wide busy semantics (active tool calls, foreground or
  background processes, event-writer or drain transitions) remain the M9
  scheduler's concern, not part of the M6 commit guard.

The runtime-private environment-store root stays disjoint from the model
Workspace, including through symlinked ancestors. Managed Python may create
`<store>/python-tools` when a package is prepared. Skill discovery, selection,
refresh, and child propagation create no `python/` or `node/` environment
there and start no uv, pip, npm, or interpreter probe.

**Skill resource boundary.** Admitted Skill definitions are snapshotted.
Accepted Skill source files (`SKILL.md`, scripts, references, and assets)
remain current filesystem resources, read at use time through ordinary native
tool semantics at their host paths. The Skill catalog publishes the host path
established at discovery time, and ordinary Workspace authorization is not
weakened: native Read/Write/Edit/Grep/Glob already accept absolute host paths.
A package rewrite is observed only at the next quiescent re-discovery.
Discovery does not hash or watch package payloads.

### M7 external tool invariants

- One immutable `ToolRegistry` belongs to one `CapabilitySnapshot`. Candidate
  preparation composes a new registry from the deterministic base/native
  registry and the sorted MCP catalogs (the synthesized `python:<folder>`
  servers are entries of the same sorted server map); active
  registries are never mutated in place. Global model-facing name collisions
  reject the whole candidate.
- `ToolOrigin` identifies provenance only. Execution ownership remains
  `ToolExecutionPolicy` (foreground/background). Tool-level Sequential/Parallel
  authoring is removed (Issue #544): independent authorized calls may start
  concurrently; ToolResults commit in original call order; domain owners keep
  their own barriers. All origins use the canonical Agent Loop, progress,
  cancellation, and background paths.
- **MCP Resources have a negotiated zero-or-three Tool contract.** Only a ready
  source with negotiated Resources support and the profile's `All` selection
  enters that profile's resource authority. `Exact` selection, configured or
  pending source hints, and Workflow-only demand grant none. One or more eligible
  sources compose exactly one group of `list_mcp_resources`,
  `list_mcp_resource_templates`, and `read_mcp_resource`; zero compose none.
  A resource-only peer is valid without an ordinary Tools catalog. Helper names
  are reserved native identities and cannot be supplied by a remote catalog.
- **Resource facts and authority publish atomically with the capability
  snapshot.** Negotiated support and exact runtime bindings follow the existing
  catalog epoch, candidate validation, last-good and adoption boundaries. A
  changed authorized source set is a real capability change even when helper
  names and schemas remain identical. Resource-only authorized sources retain
  manifest provenance; attempts keep their captured authority and runtimes.
- **Resource discovery never injects content into Context.** Capability
  preparation does not fetch resource lists or bodies. Only an explicit helper
  call reads resource data, through the ordinary Tool execution, cancellation,
  result normalization and canonical Tool message path. It starts no separate
  model turn and creates no alternate Context channel.
- **MCP configuration ownership.** `mcpServers` is an ecosystem-compatible
  named map keyed by `McpServerId`; the key is the one authoritative
  identity. Configuration parsing owns validation and normalization, and the
  runtime consumes only the typed `BTreeMap<McpServerId, McpServerBinding>`
  it produces. Duplicate identity is structurally impossible, iteration order
  is identity order rather than document order, and no shorthand spelling
  (`url`, `command`, `env`, `type: "http"`) exists past that boundary. rustX
  invocation policy lives in the separate keyed `mcpToolPolicies` overlay, so
  an `mcpServers` entry stays copy-pasteable from an MCP server's own
  documentation.
- **MCP protocol-revision negotiation.** rustX offers the resolved rmcp
  build's complete `ProtocolVersion::KNOWN_VERSIONS`, newest first, through
  `ClientLifecycleMode::Auto`, and connects on the highest revision the peer
  and rustX actually share. rmcp (>= 3.1.3) probes the 2026-07-28 inline
  lifecycle (`server/discover`), walks the offered revisions down on
  `UNSUPPORTED_PROTOCOL_VERSION`, and classifies any other correlated
  non-modern JSON-RPC probe rejection — legacy peers variously answer an
  unknown pre-`initialize` request with `METHOD_NOT_FOUND`,
  `INVALID_REQUEST`, or session-middleware errors — as a legacy peer,
  falling back to the `initialize` handshake on the same connection with
  the newest pre-inline revision; a probe the peer silently ignores hits a
  bounded timeout and takes the same fallback. **That negotiation is for
  peers whose revision rustX does not know.** A managed MCP server — any id
  in the reserved `python:` namespace — instead uses the explicit
  `ClientLifecycleMode::Discover` lifecycle: rustX materialized it itself
  against a pinned inline-lifecycle FastMCP, so its revision is already
  known, exactly one handshake request is issued, and no probe window
  applies. Every other peer retains `Auto` unchanged. (Choosing `Discover`
  also removes exposure to a current rmcp probe/fallback defect; that is
  rationale, not contract — see
  [pr-321-mcp-handshake-flake.md](pr-321-mcp-handshake-flake.md).) rustX
  validates the
  negotiated revision against that offered set, because the legacy
  `initialize` handshake lets a server echo any revision; a peer sharing no
  revision fails with a bounded `McpError::ProtocolCompatibility`, which
  the capability plane records as that server's unavailable state — never a
  runtime-fatal error. The negotiated revision also selects the
  invalidation mechanism — `subscriptions/listen` from 2026-07-28 onwards,
  the plain `notifications/tools/list_changed` callback before it. At most
  one invalidation mechanism is installed per connection; when the server
  advertises `tools.listChanged`, exactly one revision-appropriate mechanism
  is installed. Negotiation therefore never duplicates a discovery session,
  a subscription, or a published tool. There is no user-facing knob for
  selecting a revision: protocol compatibility is not session product
  configuration.
- **rustX's committed capability snapshot is the only semantic cache of MCP
  tool availability.** Ordinary discovery follows `remote peer -> fresh protocol
  response -> adapter translation -> prepared candidate -> invalidation-epoch
  validation -> capability commit -> canonical tool snapshot`. The MCP SDK is
  transport and protocol machinery inside that chain, never a second
  capability store: rmcp 3.x caches list results per peer whenever a server
  supplies a positive SEP-2549 `ttlMs`, and by default serves an expired
  entry when a re-fetch fails, and either behavior would decide what a
  `tools/list` refresh returns. rustX therefore disables the SDK response
  cache outright — not merely its stale-on-error mode — at the single
  connection-construction seam every generation is born from
  (`start_client_service`), on the running peer before any semantic request
  crosses it. Every connection generation inherits the policy by
  construction, replacement generations from bounded reconnection included;
  there is no rustX configuration switch, feature flag, or compatibility mode
  that re-enables it, and no `tools/list` call site clears or reconfigures an
  SDK response cache. A positive `ttlMs` therefore never suppresses the next
  refresh's request, and a failed refresh is always observed as the failure
  it is — which is precisely the fact the capability plane needs to retain
  the exact old configuration generation, including source bindings, policies
  and successfully validated empty catalogs.
- **Initial MCP declarations require live readiness.** Only the finite selected
  Root/enabled-Workflow source-demand closure starts preparation, with the shared
  four-source concurrency bound. Every successful source has negotiated the
  protocol, discovered every tool page, passed canonical registration validation
  and retained a stable invalidation epoch. A fresh Conversation owns its own
  connections. There is no process-wide catalog-hint cache, speculative tool
  advertisement, or cached Connecting state. A valid empty catalog is successful.
  Pending discovery is never evidence that an exact selected name is absent;
  live-confirmed absence and duplicate identities retain ordinary validation.
  Optional Root terminal failures preserve healthy siblings and native tools;
  affected Workflows are disabled with diagnostics; frozen child contracts remain strict.
- **One initial batch has one submission-triggered budget.** Mere preparation,
  Session creation and client attachment do not start an owner-level elapsed-time timer.
  Native captures the first submission intent's monotonic receipt before any
  MCP-dependent load, attach, claim or readiness wait, then uses checked addition
  with the resolved positive `mcp_startup_policy.wait_timeout_ms` (default 15,000).
  The absolute deadline covers remaining queueing, negotiation, complete listing
  and validation. Joining, handoff, UI reconnect and revalidation cannot reset it;
  subsequent ordinary messages within that initialization do not start another
  budget. A cold Conversation load after unload creates a new physical
  initialization with its own first accepted submission needing preparation;
  it is not a per-message delay. Already-ready and no-MCP cases incur no
  artificial delay. This policy is separate from model
  response timeouts, Tool execution deadlines and protocol fallback timeouts.
- **Durable executable recovery is already accepted intent.** A load/headless
  entry captures a prospective monotonic receipt before metadata resolution or
  allocation claim. Before any source preparation, including selected managed
  Python, read-only existing RecoveryEvidence/RecoveryPlan recognition checks
  Pending Inbox or a safe ContinueAdoptedTurn. Only that accepted executable work
  arms the prospective receipt; empty/completed history alone remains unarmed.
  Recognition cannot reconcile history or move bootstrap/replay ownership. An
  earlier captured receipt learned after a later Send tightens the same absolute
  deadline and wakes the existing waiter; no observation can extend it. Persisted
  wall-clock age never substitutes for the native monotonic receipt.
- **Register inert catalog observation before activation.** Manager observer
  admission and conversion to counted resident ownership complete while the
  runtime is inactive, outside registry/control locks. Loaded publication then
  permits the future to consume revisions; an initialization that loses its
  retirement fence drops that inert owner. Observer bookkeeping must not newly
  acquire active preparation admission after Loaded, where it could refuse a
  concurrent compaction. Resident ownership remains counted until observer
  settlement and does not keep an otherwise idle runtime Busy.
- **Cold navigation cannot hide submission intent behind Attach.** Ordinary
  Session selection and History Return select the exact target's local draft
  before readiness. Changing targets replaces the visible editor binding; returning
  to the same History destination preserves it. Neither action sends input or
  arms a deadline. Explicit Send independently proves Host authority and records
  that target's node before waiting for Attach. Pending draft files remain local
  until executable route publication, preserving the previous route's registered
  intake and in-flight owners. Failure/cancellation cannot transfer them to another
  Session; ordinary explicit single-editor replacement does not restore discarded
  text on a later return.
- **Viewport dismissal is not selected-target retirement.** A cold Session's
  selected local route retains its exact preparation/publication owner across
  drawer dismissal and Settings. The dismissed Pending identity revokes only
  that gesture's right to close a later drawer. Attach can then promote the still
  selected target without input or model work. New selection, explicit Cancel
  and authority replacement retain their retirement fences; unselected
  History/Fork preparation retains its separate cancellation boundary.
- **Submission receipt precedes asynchronous target resolution.** The intent RPC
  requires an exact Session node, shared with the subsequent attachment. Missing
  node metadata is resolved through MCP-independent reads. Synchronous host
  Control admission captures `(Session, node, monotonic receipt)` and immediately
  registers it against compatible Loading work. A new flight consumes compatible
  receipts under the manager registry cut before entry publication or source
  work. Finite intent registration is FIFO; readiness is not serialized behind
  it. The admitted request owns the receipt until registration settles; its RAII
  release removes a weak index bounded by existing request owners. There is no
  independent draft/Session lease or physical resource in that bridge. An
  unpolled or dropped RPC waiter cannot postpone the accepted clock or abandon
  its native registration job.
- **Timeout is terminal initialization intent, not physical settlement.** An
  expired or cancelled initializer cannot publish Ready later. It drives owned
  stdio processes and HTTP requests through existing retirement/settlement, keeps
  occupied preparation permits and resource counts until settlement is proved,
  and retains honest diagnostics when that proof fails. Dropping a waiter never
  proves cancellation or process exit. Drain fences activation and settles every
  retained initializer, candidate and generation. Retained MCP resources permit
  idle publication but remain part of physical quiescence.
- **Loading retirement fences actual native admission and receipt reuse.** The
  flight, resident and accepted receipts share one generic Initialization. Its
  short control mutex orders retirement_requested with prepared-native-control
  installation before activation, never SQL or native retirement. If no native
  control exists, cancellation publishes before a publisher can install it. If
  native control exists, retirement closes the ordinary native
  PreparationRollback/drain lifecycle and admission boundary before publishing
  the token, outside host, registry and initialization-control locks. The actual
  Inactive-to-Running CAS uses the signal's short grant under the runtime
  coordinator, released before recovery SQL/admission. Both cancellation before
  CAS and native drain after CAS but before first admission prevent dispatch;
  a request already dispatched remains owned through ordinary shutdown. Inactive
  preparation settles before LoadingCancelled. Receipts bind only their exact
  non-retiring initialization: failed A cannot carry its receipt onto retry B
  and resurrect C after B unloads. Every Host begin_drain recollects existing
  owners and fences native admission; new manager initialization is permanently
  closed before the first inventory. Physical settlement stays counted after
  fencing.
- **Runtime MCP publication cannot park native admission.** The coordinator
  captures finite pending facts before next-Attempt admission, then uses a
  nonblocking native lifecycle commit grant. Busy retains the fact and defers
  that existing admission; the worker awaits actual commit_available outside
  the coordinator lock. Background ownership cannot park controls, and no
  advisory eligibility poll, new input or automatic user-request retry replaces
  that frontier. A later successful observation cannot be consumed by an older
  capture. Admission that wins before an eligible fact freezes the entire
  previous Attempt snapshot through every model step. Idle publication creates
  no provider/auxiliary request or history edit. Unpublished physical owners
  remain part of drain. Real request-shape/cache cost is reported.
- **Runtime source authority is continuous and source-local.** Exact adopted
  binding, selection and physical owner are checked together with a per-source
  continuity token. X-to-Y-to-X cannot revive an old completion, even without a
  live X connection. Unrelated Todo/context/model, sibling-source changes and
  genuine no-op commits preserve another continuously authorized source. A pure
  coordinator rebase retains eligible fresh retry R, the complete current adopted
  non-MCP base and newer sibling S facts without I/O; it cannot overwrite a source
  that advanced after capture or restore captured old context/model intent. All
  five profile-composed Agent controls remain in that base, outside the ordinary
  selectable catalog and independent of Workflow admission.
- **Runtime publication does not adopt pending user intent.** Unadopted
  instructions, source definitions/selection, environment, model/context and
  other authored intent retain ordinary adoption rules and captured newer
  intent. Their candidates revalidate against the new baseline. Superseded
  source success and failure have no publication authority. Managed Python
  admission retains its separate strict policy.
- **Explicit refresh failure has source scope and chronology.** Failed refresh
  retains the complete last-good snapshot and truthful execution failure. An
  older queued success, unrelated sibling success or context-only adoption
  cannot clear a newer explicit failure diagnostic. A genuinely newer successful
  explicit whole-batch refresh clears it. Public Reconcile must admit that retry
  for a retained failure under still-current runtime source authority, including
  when an older success already made the source Ready with a current epoch;
  stale-source diagnostics are not
  transplanted onto new authority. No automatic endless retry scheduler exists.
- **One Tool invocation validates one discovered transport.** Frozen-tool
  validation retains the exact transport, epoch and full tools returned by live
  discovery. It may establish one transport, but loss after discovery cannot
  initiate another connection establishment within that invocation. It fails
  before tools/call; only a later independently owned invocation may reconnect.
- **Streamable HTTP protocol semantics stay rmcp's.** rustX supplies its own
  `StreamableHttpClient` for exactly one reason — a cancelled tool call must
  terminate, and prove the release of, its own in-flight HTTP request — and
  that wrapper is protocol-transparent: it forwards rmcp's generated
  headers, the SEP-2243 `Mcp-Method` / `Mcp-Name` / `Mcp-Param-*` routing
  metadata included, without adding, rewriting, or synthesizing any. rustX
  introduces no session authority of its own, so a peer negotiating
  2026-07-28 — where SEP-2567 removes sessions — stays stateless and usable
  with no MCP session id on the wire in either direction.
- **MCP protocol-corruption observability (stdio).** A stdio server's
  stdout is protocol-owned — it is the MCP wire and nothing else — and
  stderr is the diagnostics channel. The generic rmcp transport framing
  remains the one protocol authority over those bytes. Plain non-JSON
  noise (serde `Syntax`/`Eof` class) is deliberately ignored by that
  framing as an implementation characteristic of the transport; it is not
  a supported logging contract. A confirmed structurally invalid
  MCP/JSON-RPC message — well-formed JSON that does not decode as an MCP
  message (serde `Data` class) — is a rustX runtime fact, never peer-only
  traffic: rmcp's bounded `Invalid Request` reply to the peer still goes
  out, and rustX's generic observation seam (`src/tools/mcp/framing.rs`, a
  read-side tee that classifies completed lines with rmcp's own codec —
  never a second MCP implementation, never a per-server special case)
  records the violation and ends the byte stream immediately after the
  offending line. The connection generation is then protocol-poisoned:
  the in-flight connect, discovery, or `tools/call` operation fails with a
  bounded `McpError::ProtocolViolation` naming the server identity, the
  poisoned generation never serves another call as healthy, no catalog is
  frozen from a violated connection, and physical settlement still goes
  through the ordinary runtime close/generation-retirement ownership. The
  capability plane attributes the failure to
  `ToolSourceId::Mcp(server_id)` or `ToolSourceId::ManagedPython(package)`
  according to the source owner. Package stdout corruption retains its typed
  package provenance while using the same protocol adapter.
- A capability revision freezes rustX's observed name, description, schema,
  policy, id, server identity, and executor binding; it cannot byte-snapshot
  or make deterministic the external server behavior behind that binding.
- **MCP invalidation linearization.** `tools/list_changed` epoch mutation and
  capability snapshot activation share exactly one synchronization boundary:
  the mutex-protected MCP invalidation state. A notification increments the
  epoch under that guard; preparation snapshots the epoch under it (never
  across network discovery); commit performs the final epoch validation and
  the snapshot swap under it. If the notification wins first, the prepared
  candidate cannot commit (`StaleMcpCandidate`) and the active snapshot is
  unchanged; if the commit wins first, the notification belongs to a future
  refresh and can never retroactively invalidate the already-committed
  snapshot. Lock ordering is explicit: the capability state lock is always
  acquired before the MCP invalidation guard, and the notification path
  acquires only the invalidation guard, so no cycle exists. Several
  notifications may coalesce, and an unchanged rediscovery is `NoChange`.
- Each MCP executor captures the server's stable `McpConnection`, never one
  transport generation, and resolves the authoritative generation at
  dispatch (Issue #205). Stdio runtime control is separate from the MCP
  protocol streams and owns the server process group, bounded diagnostics,
  TERM/grace/KILL shutdown, descendant reaping, and direct supervisor
  settlement. HTTP uses explicit static headers only.
- MCP cancellation is linearized against the response, and the full contract
  is owned by "MCP liveness, connection generations, and recovery
  (Issue #205)" below.
- Python candidate preparation snapshots every package-owned byte before
  commit, computes one fingerprint over the package identity (the
  synthesized `python:<folder>` MCP server identity), those bytes
  (including `requirements.txt`), the probed interpreter and uv identities,
  the rustX-pinned FastMCP build, and OS/arch, and binds the resulting
  prepared state to one synthesized MCP server identity (`python:<folder>`).
  The package identity is a first-class fingerprint input: two distinct
  folders never share one prepared environment, even when every
  user-authored byte is identical (cross-package environment deduplication
  is explicitly out of scope). The live host path is not an identity input:
  relocating the workspace never changes a package's logical identity.
  Calls
  never resolve source through the current
  capability pointer and never execute mutable workspace source: the server
  runs the frozen `source/` copy of its state directory.
- **The managed FastMCP pin is rustX-owned and material.** Exactly one
  version (`MANAGED_FASTMCP_VERSION`) is prepared, never a range and never a
  workspace-selectable one, because the pin is the identity of rustX's MCP
  wire implementation; a package declaring `fastmcp` itself is rejected with
  a diagnostic naming the managed pin. The pin is a fingerprint input, so
  moving it is always a new prepared-state identity: an old state is neither
  reused nor mutated in place. There is no FastMCP mode, compatibility
  fallback, or dual prepared environment; ownership ends at materialization
  and launch, and the protocol revision a managed child speaks is negotiated
  by the generic MCP runtime (FastMCP 4 answers `server/discover`, so the
  managed namespace is offered `ClientLifecycleMode::Discover` and
  negotiates MCP `2026-07-28` with a single handshake request).
- **A dependency-resolution failure is package-scoped.** uv remains the
  resolution authority; rustX only attributes the failure. A package whose
  declared dependencies cannot be satisfied against the managed FastMCP
  baseline fails its own preparation with a bounded diagnostic naming its
  synthesized source and the failing phase, and neither sibling managed
  sources, configured MCP sources, nor native capabilities lose availability.
- **Python prepared-state publication.** The published shape is
  `packages/<fingerprint>/` — the frozen `source/` copy, the rustX-generated
  `pyproject.toml` and `uv.lock`, the `venv/`, and the rustX-owned
  `manifest.json` — staged in a sibling directory and published with one
  atomic rename. On reuse the manifest, the recorded identity inputs, the
  frozen source digest, and the venv interpreter all re-verify — a directory
  name alone never validates a state — and a corrupt publication
  fails preparation explicitly; a valid published state is never
  mutated. A changed fingerprint prepares a new state directory and the old
  one is left untouched; no collector or retention task exists.
- **Python prepared-state ownership.** One `CapabilityCoordinator` lazily
  owns one stable `PythonToolStore` identity for its lifetime — lazy because
  Python is optional (a failed initialization is retryable and never poisons
  the slot), stable because the store is the single process-local
  coordination domain for build coalescing: one store-owned logical build
  owns a fingerprint until terminal publication, candidate callers only wait,
  dropping a waiter never releases ownership, and owner failure always
  publishes a terminal error and removes the in-flight entry. The prepared
  environment is a dependency-isolation boundary, not a security sandbox.
- **Environment identity input lock.** A published state is reusable only
  when its manifest matches every deterministic input that derives the
  fingerprint: the package identity, the source digest, the FastMCP pin,
  the probed Python runtime identity, the probed uv identity, the fixed
  entrypoint, OS, and architecture. The manifest's `origin` field is
  deliberately non-authoritative host provenance for diagnostics; reuse
  never depends on it.
- **Runtime selection pinning.** The interpreter whose identity enters the
  fingerprint is the exact executable passed to uv (`UV_PYTHON`), so
  project-local interpreter selection or uv heuristics can never silently
  choose another Python while the fingerprint claims the probed identity.
  Managed Python downloads stay disabled (`UV_NO_PYTHON_DOWNLOADS=1`,
  `UV_PYTHON_DOWNLOADS=0`). Every preparation command (runtime identity
  probes, `uv lock`, `uv sync`) has
  a finite deadline; a timeout is an explicit preparation failure that
  leaves the active capability unchanged, and no retries are added. The
  synthesized server launch never re-resolves dependencies: it names the
  prepared venv interpreter directly (`--skip-env`, never `uv run`), so no uv
  command and no per-call process re-entry happens after preparation, and
  stdout stays reserved for the MCP wire.
- **Canonical progress finite-value invariant.** Every origin's progress
  passes through the shared normalization boundary (`bound_tool_progress`),
  which drops non-finite `completed`/`total` values (`NaN`, `±inf`) so a
  canonical serialization can never fail on them; finite fractional values
  are preserved. Foreground progress is also cardinality-bounded: one
  active foreground call retains at most
  `MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL` normalized observations (first
  `MAX - 1` pinned, final slot tracking the newest); coalesced observations
  never become durable Event Journal facts.
- **M7 interactive MCP stdio supervision.** The interactive supervisor unit
  is the M5 Bash supervisor shape applied to a long-lived server, composed
  from the same shared structural ownership core
  (`crates/process-supervisor/src/supervised_unit.rs`): the inner calls `setsid()`, installs the
  fixed-membership seccomp restriction on Linux (a `setsid`/`setpgid` escape
  attempt fails with `EPERM`; macOS has no equivalent), ignores the group
  `TERM`, and issues
  `TERM -> grace -> KILL` with `killpg` against its own process group
  (provably allocated while signaling is legal); the kernel-mediated
  terminal proof is the group-scoped wait (`waitid(Id::PGid)` returning
  `ECHILD`) at the inner (normal) and at the outer (release gate) — never a
  `/proc` membership scan and never a `killpg(..., 0)` probe **on Linux,
  where child-subreaper adoption plus the fixed-membership restriction make
  that a complete whole-group proof**. On macOS that `ECHILD` only proves
  the waiting supervisor has no waitable group child left (a reparented
  descendant is invisible), so macOS escalates to the outer's fallback
  containment `SIGKILL` and proves the group absent with a bounded
  `killpg(pgid, 0)` probe reaching `ESRCH`. A macOS containment signal whose
  result is `EPERM` is never itself terminal: `EPERM` proves only that the
  signal operation was not authorized (the kernel also reports a zombie-only
  group as `EPERM`, indistinguishable from an unauthorized live member), so
  the group's absence is proven by the probe rather than inferred from
  `EPERM`. The inner
  supervisor pid is the unit's structural ownership anchor with exactly one
  reaping owner; the outer reports the authoritative terminal event only
  after its gate reaches `ECHILD`, and only after it released the anchor.
  When the inner terminates abnormally with possibly-live owned work, the
  outer issues the one fallback containment `SIGKILL` while the anchor is
  retained; when the outer itself is lost, Linux rustX (with the
  child-subreaper prerequisite established before the supervisor unit
  spawns) runs the shared adopted-anchor emergency containment, while macOS
  reports a lost non-waitable anchor as unproven. rustX's driver task owns
  physical settlement from the moment the supervisor spawn succeeds — a
  later handshake/control setup error can never strand a raw child — and
  the direct supervisor child is reaped before physical settlement is
  published.
- **`AnchorReady` is the anchor commit point.** It is the exact
  linearization point at which the inner supervisor's pid acquires the
  meaning `inner pid == owned process-group id == structural ownership
  anchor`. The inner connects its control socket *before* it runs `setsid`,
  the platform subreaper/signal setup, the platform membership restriction,
  and the
  anchor announcement, so a connected inner may still fail any of them.
  Before the commit point the inner is only a direct pre-ownership child of
  the outer: the outer owns and settles it **by pid** and must never run a
  group-scoped wait against `inner_pid`, because
  `waitid(Id::PGid(inner_pid))` can return `ECHILD` without reaping an
  inner whose `setsid` failed — such an `ECHILD` is never a terminal proof
  and can never produce `AllChildrenReaped`. A valid `AnchorReady` occurs
  exactly once, carries a positive pgid, and equals the direct inner
  child's pid; it is the only transition into the group-scoped ownership
  core.
- **A control frame that has been read is owned until it is processed or
  explicitly rejected.** This holds for every supervisor control-stream
  direction in both domains (M5 Bash and M7 interactive). Changing
  lifecycle phase never discards already-read bytes: Unix stream reads do
  not preserve the writer's frame boundaries, so gate recognition consumes
  exactly the gate frame and every valid frame that followed it in the same
  read stays owned by the next phase. One stream direction therefore has
  exactly one logical buffered reader (`FrameReader`, fed and drained as
  separate steps) across all its phases — for the interactive unit, rustX
  -> outer across `await_owner_attached` -> the pre-inner drain ->
  `attach_inner_control` -> `await_anchor_commit` -> the anchored relay
  loop, and outer -> inner across `await_start` -> the owned inner control
  loop; for the Bash unit, rustX -> inner across `await_start` -> the owned
  invocation control loop — never a gate-local one. Every phase drains what
  is already buffered before it waits for another read, so a pending
  `MSG_TERMINATE` is observed even when no further byte ever arrives.
  Correctness never depends on separate writes producing separate reads,
  and no ACK protocol or timing assumption is used to prevent coalescing.
- **`NoOwnership` is parsed by one strict, fail-closed grammar.** Because
  the frame is terminal evidence, its payload is exactly `length 0` (no
  pre-anchor child was ever created) or `length 4` carrying a **positive**
  reaped pid. Every other length, and any non-positive pid, is a protocol
  error: a malformed frame is never downgraded to the vacuous "no child
  existed" proof. There is one parser for both supervisor domains; the M5
  Bash supervisor's empty `MSG_NO_OWNERSHIP` remains valid under it.
- **`NoOwnership` is proof-carrying.** rustX may treat it as successful
  pre-ownership settlement only because a supervisor emits it only after it
  has proven that every pre-anchor child it created is gone and reaped (the
  frame's payload names that reaped pid; an empty payload means no
  pre-anchor child was ever created). The outer therefore never relays the
  inner's own pre-anchor `NoOwnership`: it records the setup failure, reaps
  the direct inner by pid, and only then reports `NoOwnership` itself. If
  that direct reap cannot be proven, the outer reports
  `ProcessControlFailure` and deliberately emits **no** `NoOwnership`, so
  terminality stays explicitly unproven. After the commit point
  `NoOwnership` is never terminality: a post-anchor inner failure (a failed
  server spawn, say) leaves the anchor with the outer, whose group-scoped
  wait reaches `ECHILD` and reports the authoritative `AllChildrenReaped`.
- **Bare pre-ownership control loss is not a terminal proof.** Once
  `MSG_OWNER_ATTACHED` opened the outer gate, the outer may already have
  spawned an inner whose identity rustX never received, so
  `PreOwnership` + control EOF/error settles as `TerminalityUnproven`. Only
  an explicit proof-carrying `NoOwnership` settles a pre-anchor unit
  physically. The two startup cases that still settle physically do so
  because the startup gate proves no inner could ever have been created:
  an outer that exited before rustX attached it, and a gated outer
  explicitly killed and reaped after an accept failure.
- An interactive subprocess unit may publish physical settlement **iff**
  the authoritative supervisor terminal event was received and the direct
  supervisor was reaped, or emergency containment returned
  `TerminalProven`, or an explicit proof-carrying `NoOwnership` was
  received, or the unit provably never passed the startup gate.
  `AnchorUnavailable`, a containment failure, a containment-task failure,
  and an unproven pre-anchor state are process-control outcomes without a
  terminal proof: they are published as an explicit unproven-terminality
  settlement (`wait_for_settlement` and `McpServerRuntime::close` return an
  error) and are never represented as successful physical settlement. No
  timeout ever converts unknown terminality into terminality.
- Interactive startup is ownership-gated in both directions, so every
  post-spawn setup outcome is physically owned. rustX writes the
  runtime->outer startup gate (`MSG_OWNER_ATTACHED`) only after it accepted
  and retained the outer control connection; a failed accept therefore
  finds a gated outer that provably owns nothing and transfers into an
  explicit containment/reap path, never a claim that the child was reaped.
  The outer attaches its inner supervisor with a bounded pre-ownership
  ownership state machine — inner control connection, inner direct-child
  exit, upstream termination/control loss — never a blocking one-shot
  accept, and then holds it in the explicit pre-anchor phase (inner control
  frames, inner direct-child exit, upstream termination/control loss) until
  the anchor commit point. Before the inner control/start gate completes no
  server-owned process tree can exist; an inner that exits, fails its
  setup, or is terminated before the anchor commit is reaped **by pid** and
  reported (`ProcessControlFailure` + proof-carrying `NoOwnership`), and
  the outer exits cleanly.
- The server's stderr is drained until EOF (only a bounded
  preview is retained; reading never stops merely because the preview limit
  was reached), and dropping the business-facing handle requests shutdown
  but never abandons the physical process owner.

## Tool ordering

Tool execution may be parallel. Runtime completion events may reflect actual completion order. Canonical tool-result messages are committed in the original tool-call order unless a future protocol explicitly defines otherwise. Deferred context observed from a settled tool batch (Issue #56) never interleaves between sibling tool results: it is admitted only at the next primary step, after the complete owning batch reached structural settlement. That timing does not decide its provenance or lane; its registered producer identity does.

## Tool plane (M5)

- Foreground/background ownership/settlement is decided by
  `ToolExecutionPolicy`. Tool-level Sequential/Parallel authoring is removed
  (Issue #544): independent authorized calls may start concurrently; ToolResults
  still commit atomically in original call order. Domain owners (Todo, Goal, …)
  retain their own synchronization. Ownership and permission are never combined
  into one axis.
- Every ordinary model Tool call uses a strict envelope with required
  `arguments` business input. Tools that can require approval expose optional
  `elevation_reason`. Flat calls, unknown outer fields, reserved `__rustx_*`
  envelope fields and invalid metadata fail preflight. Agent dispatch consumes
  Bash’s optional `arguments.run_in_background` after validating the call.
- Business schema semantics are independent of runtime metadata. Business
  properties may use runtime-looking names. The compiler preserves original
  resource identities, dialects and reference scopes rather than decorating
  the business root. For valid metadata, `canonical(B)` equals
  `compiled({arguments:B,...metadata})`, including finite objects,
  property-name constraints, compositions and recursive references.
- Schema compilation has no host file or network authority. Native resource
  owners supply resource bytes in a self-contained document; bundled resource
  IDs preserve reference semantics but never authorize retrieval. Missing
  resources fail before host access, regardless of URI scheme or tool origin.
  Registration freezes the canonical validator, supplied resources and model
  definition atomically. Observation, cloning, selected catalogs and calls reuse
  that capture without schema I/O. Structural catalog checks do not resolve
  references; executable admission still rejects invalid contracts.
- Git is `Unproven`: argv-only analysis cannot exclude repository-configured
  helpers. Plan, Automatic and FullAccess apply their ordinary permission
  decisions. Child Git environment defaults preserve real patch output, and
  every forcibly supplied environment key is rejected as an authorized override.
- Native Write/Edit keep the authorized parent directory object through commit.
  Reads, temporary-file creation/write and final rename use held directory/file
  handles. Ancestor pathname replacement after authorization cannot redirect
  the mutation to another tree.
- Automatic review inspects bounded native task provenance, prepared invocation
  facts and structured Bash analysis. Model-authored task claims and elevation
  reasons never substitute for Human authority. A successful primary request
  start commits the current canonical task identity in its request snapshot.
  A new Human input or unresolved native adoption supplies a request candidate;
  cancellation before request start cannot replace the committed task. Live
  settlement and reconstruction retain that same committed identity rather
  than guessing from historical text. Agent input establishes only an initial
  task; Runtime input cannot establish task authority.
- Reminder consumption belongs to successful primary request starts. Recovery
  uses the latest request's frozen mode and context activation; a successful
  compaction followed by cancellation or failed start remains pending. Mode
  changes without an intervening request do not erase consumed context identity.
- The registry rejects duplicate ids/names, empty identities, invalid or non-root
  JSON Schema, invalid policies and background-capable controls. A call whose id
  and name disagree is a contract violation, never an id-first fallback.
- The native executor implementation and its execution-ownership policy are
  independent: each ordinary native tool (Read/Write/Edit/Glob/Grep/Bash)
  independently selects ownership through the concrete bounded
  `NativeToolPolicies` configuration and may use any legal execution policy
  (`ForegroundOnly`, `BackgroundOnly`). Product defaults are foreground.
  A native Bash model call may request a conversation-owned job.
  Job/Agent controls and native image reading are fixed foreground-only and
  outside the configurable ownership set. Permission is the Issue #544 mode
  matrix, not a per-tool never/always axis.
- Invocation order is frozen: resolve tool, extract/resolve invocation
  metadata, strip metadata, apply tool-owned business-argument normalization,
  validate the normalized arguments against the canonical schema, dispatch
  executor. A business validation failure is a normal failed result slot; the
  executor never runs.
- Both `PreflightOutcome` variants carry the canonical registry-resolved
  `ToolId` and `ToolOrigin`, taken from the same resolved `ToolDefinition`
  that produces the invocation. Identity resolution always precedes
  argument validation, so every settled result slot of a committed batch has
  a stable typed identity, and no second stored identity can disagree with
  the registry.
- One native capability owns one module boundary: a native tool module owns
  its name, description, typed input contract, generated schema, executor,
  and private helpers, and constructs itself through its own
  `registration(...)` function returning the plane-internal
  `NativeToolRegistration` (definition, executor, and optional tool-owned
  normalizer). The native plane module only composes the
  known native tools — there is no discovery, plugin loading, registration
  macro, or generic tool factory, and the Bash supervisor is an
  implementation detail of Bash execution ownership, never a separate tool.
  Native registration is not public API: external consumers depend on
  `ToolDefinition`, `ToolExecutor`, `ToolRegistry`, and
  `ToolExecutionResult`.
- A native tool property that is optional because its Rust field expresses
  omission (`Option<T>` or a serde default) means the property may be
  *absent*: it is excluded from `required` and never implicitly accepts
  JSON `null`, so omission has exactly one model-facing spelling. Such a
  field generates `{"type": "T"}`, never `{"type": ["T", "null"]}`, and an
  explicit `null` is a business argument violation rejected by the registry
  preflight before dispatch. This constrains implicit nullability only: a
  native contract that genuinely needs a nullable or composite model-facing
  shape states it explicitly.
- A native tool's canonical schema is generated from its typed input
  contract, which is the single source of truth for its model-facing
  arguments. The executor ABI is unchanged: `ToolRegistry` applies any
  tool-owned normalization and then validates business arguments against that
  generated schema before dispatch, and the native executor receives the
  validated canonical `ToolInvocation` and
  immediately decodes its JSON arguments into the tool-owned typed input
  before any tool-specific filesystem, process, or other business work
  begins — no executor performs ad-hoc JSON inspection, and `ToolExecutor`
  never carries typed generics. Required fields, type correctness, and
  schema constraints belong to the input contract; workspace permission,
  filesystem existence, pattern compilation, and process lifecycle rules
  remain execution concerns. A rejected input is a normal failed result and
  never reaches the tool's work. MCP schemas keep arriving
  externally (a managed Python package's schemas arrive the same way,
  generated by FastMCP from the server's decorated functions); all sources
  converge on the same `ToolDefinition`.
- Tool outputs stay untyped: `ToolExecutionResult` is the only tool result
  contract, so no tool-specific output type or generic result parameter
  ever reaches the agent loop.
- Every valid committed tool-call batch settles structurally exactly once:
  each logical call receives exactly one attempt-facing result slot
  (success, failure, cancellation, timeout, unknown outcome, validation
  rejection, or accepted background dispatch with its `ToolExecutionId`),
  committed in model call order.
- Foreground work is attempt-owned: observable attempt cancellation reaches
  cancellable native foreground work through the shared runtime
  `CancellationSignal` and physically settles it. Background ownership
  transfers exactly once at the dispatch commit linearization point: before
  it the attempt can roll the prepared dispatch back, after it only the
  conversation owns the execution.

## Tool outcome certainty (Issue #202)

- **A terminal Tool status may claim only facts the owning runtime/executor
  can prove.** "rustX stopped waiting" is never "the external operation
  definitely stopped". The terminal vocabulary is `Success`, `Failed`,
  `Denied`, `Cancelled { reason, phase }`, `TimedOut`, and
  `OutcomeUnknown { detail }` (serde discriminators snake_case); the first
  five are confirmed terminal outcomes, while `OutcomeUnknown` is the
  admitted unknown.
- **`TimedOut` means proven settlement, not elapsed time.** The execution
  deadline expired AND the owning runtime/executor established terminal
  settlement (for example a local process tree killed, waited/reaped, and
  proven unable to continue). A deadline expiry without proven settlement is
  `OutcomeUnknown`, never `TimedOut`. The generic foreground deadlines that
  produce this intent are owned by the Agent Loop lifecycle (see
  "Tool execution liveness deadlines (Issue #204)" below).
- **A cancellation request is not a confirmed cancellation result.**
  `Cancelled` requires established cancellation settlement: `BeforeStart`
  (the call never started) or `DuringExecution` with proven terminal
  settlement (partial side effects may still have occurred). Unconfirmed
  post-dispatch cancellation — for example a remote MCP cancel accepted but
  unconfirmed — is `OutcomeUnknown`.
- **`OutcomeUnknown` is never silently converted.** An admitted ToolCall
  crossed the external-effect frontier but rustX cannot prove the final
  external outcome (runtime restart before the durable outcome commit,
  transport loss after dispatch, unconfirmed remote cancellation/deadline).
  The operation may have partially or fully completed. The status is never
  rewritten into `Success`, `Failed`, `TimedOut`, or `Cancelled`, and its
  bounded producer-owned `detail` string is rendered for the model but never
  parsed for semantics.
- **Recovery repairs ambiguity exactly once and never replays it.** A
  durable `ToolExecutionStarted` with no durable outcome makes recovery
  repair the canonical ToolCall exactly once with `OutcomeUnknown`: no
  re-execution, no invented success, and no automatic replay of ambiguous
  external effects. The recovered result becomes canonical and reaches the
  next model turn; repeated recovery is idempotent and never replaces an
  already-committed terminal ToolResult or rewrites a known terminal status
  into unknown.
- **Producers own their certainty claims.** The bash executor produces
  `TimedOut`/`Cancelled { DuringExecution }` only after its supervised
  process tree is proven terminal; the MCP executor maps post-dispatch
  transport loss and unconfirmed cancellation to `OutcomeUnknown`; the
  background registry preserves an executor's proven outcome — including a
  proven `Success` or `OutcomeUnknown` — instead of rewriting it to the
  cancellation winner; only an executor-proven cancellation settles as
  `Cancelled`.
- **The background lifecycle's terminal vocabulary is honest.** An execution
  settles as exactly one of `succeeded`, `failed`, `cancelled`, `timed_out`,
  or `outcome_unknown`. `failed` claims a known, proven failure — never
  "anything that is not success or cancelled". Cancellation intent (`cancelling`)
  owns only the cancellation-request fact and its reason: an executor-proven
  `Success` settles as lifecycle `succeeded` even when the cancellation
  request won the race, an executor `OutcomeUnknown` settles as lifecycle
  `outcome_unknown`, and a proven deadline settlement (`TimedOut`) is reported
  as lifecycle `timed_out`. Lifecycle `cancelled` requires an executor-proven
  cancellation settlement.
- **Every terminal non-success status produces non-empty, bounded,
  provider-independent model-facing feedback** through
  `ToolExecutionResult::model_facing_projection()` and the typed status
  feedback. Provider adapters consume the canonical projection and never
  manufacture their own timeout/unknown-outcome prose. `TimedOut` feedback
  states the confirmed settlement; `OutcomeUnknown` feedback states that
  dispatch happened, that the outcome is unconfirmed, that partial or full
  side effects are possible, and that the relevant state should be inspected
  and reconciled before retrying side-effecting calls.

## Tool execution liveness deadlines (Issue #204)

- **The Agent Loop's generic Tool lifecycle is the only generic deadline
  owner.** One admitted foreground ToolCall is bounded by the runtime's
  `ToolExecutionDeadlinePolicy`: an immutable **hard deadline** on total
  execution lifetime and an optional **idle-liveness** window. Executors own
  physical execution, cancellation propagation, progress evidence, and
  settlement evidence; no executor independently owns a generic timeout, and
  no executor can choose a conflicting canonical timeout status.
- **The policy freezes at attempt admission.** The effective policy is
  copied into the attempt's frozen execution authority together with the
  model timeout policy; a running ToolCall can never observe a later
  configuration value, and no executor receives a runtime-current
  configuration handle. Subagent children inherit the parent's frozen policy
  through their typed startup specification, exactly like the model timeout
  policy (Issue #138).
- **Both deadlines start at the executor-start frontier** of the call — the
  lifecycle's one clock read when the admitted invocation crosses into its
  executor, shared by the hard deadline and the initial idle window.
  Scheduling-barrier and approval time before that frontier is attempt
  lifecycle, never execution lifetime.
- **Progress refreshes idle liveness, never the hard deadline.** Executor
  progress reports through the existing `ProgressReporter` seam are the only
  liveness evidence; the lifecycle taps them into its idle watchdog. The
  watchdog exists only when the runtime policy configures an idle window
  **and** the executor declared `ToolProgressCapability::Meaningful`, frozen
  into the prepared invocation at resolution. Executors that cannot produce
  honest progress declare `None`, run under the hard deadline only, and must
  never fabricate heartbeat reports.
- **Deadline expiration is cancellation intent, not settlement.** A deadline
  winner cancels exactly that execution's child cancellation signal and the
  lifecycle then transitions to the executor's settlement authority: the
  `ToolExecutor` boundary splits one started execution into
  `ToolExecutionHandle { completion, settlement }` — the physical completion
  plane and the independent cancellation/settlement control plane, both
  executor-owned. Once intent wins, the lifecycle awaits only the settlement
  plane and never polls the completion plane again; dropping an executor
  future is never settlement, and the lifecycle never abandons ownership
  because its deadline expired. The settlement plane returns typed
  `ToolSettlement` evidence: `Confirmed` for executor-proven physical
  terminality, `Unconfirmed` when the executor's local rustX execution
  ownership reached its terminal cleanup boundary — no rustX-owned Tokio
  task, subprocess, unreaped child, or worker task remains — while
  terminality past the external-effect frontier stayed unprovable.
  `Unconfirmed` never means "the lifecycle stopped waiting": an executor
  whose local cleanup is still pending must keep its settlement plane
  pending until that cleanup completes. Executor-proven settlement after a
  deadline winner settles
  canonically as `TimedOut`; explicit `Unconfirmed` evidence settles as the
  honest `OutcomeUnknown`, and any executor-proven normal outcome survives
  untouched.
- **Settlement is finite even for an executor that violates the settlement
  contract.** The settlement control plane is the normal settlement
  mechanism and is awaited without a timeout of its own; typed evidence
  always wins a tie with the guard. `TOOL_SETTLEMENT_CONTROL_GUARD` exists
  ONLY as protection against a broken executor whose settlement plane never
  returns after observing the cancellation request: its expiry is a
  settlement control-plane failure — an executor settlement-contract
  violation, never settlement evidence, and never proof that the physical
  operation stopped — so the canonical result is `OutcomeUnknown`, never
  `TimedOut`. The two paths are type-distinct and never collapsed: the
  executor's `ToolSettlement` is evidence its authority returned, while the
  lifecycle's `SettlementAuthorityOutcome::ControlPlaneFailed` is generated
  when that authority never did. `OutcomeUnknown` comes from executor outcome
  evidence (including contained operation panic with unprovable effects),
  explicit `Unconfirmed` evidence, or the guard, never from "the execution future did
  not return" or from dropping a future. A conforming executor keeps every
  rustX-owned local ownership inside its handle futures — it never spawns an
  unmanaged local task or process behind them — so when the guard fires and
  the lifecycle drops the handle, that drop consumes all remaining local
  execution ownership; only external systems beyond rustX's ownership domain
  may remain uncertain. The committed terminal result is absorbing:
  the closed call slot guarantees that no late physical completion, no
  residual executor-owned physical cleanup, and no repeated intent can
  publish a second result, emit a post-terminal canonical event, or reopen
  the call's slot. No detached runtime-owned execution task is left behind.
- **The winner arbitration is one explicit linearization point.** At equal
  readiness the contractual order is: attempt cancellation > hard deadline >
  idle deadline > physical completion. The winner freezes the settlement
  provenance; the executor's typed settlement evidence (or the guard's
  expiry) then supplies the outcome certainty. There is exactly one
  terminal ToolResult per call.
- **Bash keeps its process through promotion.** The foreground budget
  defaults to 120 seconds or the configured hard deadline, whichever is
  shorter. An explicit `timeout` sets the budget up to 600 seconds. A Bash
  process still running at the budget can transfer to conversation ownership.
  When cancellation wins before transfer, Bash proves physical settlement
  through the supervisor.
- **A deadline never strands batch siblings.** A per-call deadline cancels
  only its own execution; every accepted sibling call still settles exactly
  once, and the batch commits in canonical model call order.
- **Runtime drain waits for the canonical settlement, which awaits the
  settlement authority.** Drain cancels the attempt, the lifecycle requests
  physical cancellation and awaits the executor's settlement control plane
  (guarded against a contract-violating executor by
  `TOOL_SETTLEMENT_CONTROL_GUARD`), and the attempt returns only after every
  admitted execution reached its accepted terminal contract —
  `OutcomeUnknown` included. Runtime quiescence is published only after all
  rustX-owned foreground physical execution and cleanup ownership has
  settled: an executor-returned `Unconfirmed` already carries that local
  settlement (only the external effect frontier remains uncertain, and
  external uncertainty never blocks local quiescence), and on the
  guard/control-plane-failure path the lifecycle drops the handle, which for
  a conforming executor consumes all remaining local ownership, before drain
  may publish `Quiescent`. Residual rustX-owned local cleanup still in
  flight — a kill/wait/reap or join ladder inside the settlement plane —
  keeps drain pending until the settlement plane returns. The closed call
  slot seals the settled call from canonical history: no late state can
  publish conflicting canonical facts after drain returns.
- **The Event Journal records the typed lifecycle facts.** Per started call
  the journal orders `ToolExecutionStarted`, retained
  `ToolExecutionProgress` facts, `ToolExecutionDeadlineFired { kind }` when
  a deadline fired, `ToolExecutionCancellationRequested { cause }` when a
  non-physical winner drove the settlement phase, then exactly one
  settlement fact — `ToolExecutionSettlementObserved { certainty }` when
  the executor's settlement authority returned typed evidence, or
  `ToolExecutionSettlementControlFailed { reason }` when the settlement
  control-plane guard expired without the authority ever returning — and the
  terminal `ToolExecutionCompleted` last.
  `ToolExecutionSettlementObserved` never appears on the control-plane
  failure path: no executor settlement evidence was observed there. The
  journal is observational evidence; the canonical ToolResult remains the
  only outcome authority.

## Background executions (M5)

- One conversation owns one authoritative `ConversationBackgroundRegistry`;
  registry state is authoritative — never messages, never Agent Status
  text, never Event Journal text. Cross-conversation access is structurally
  impossible (no global lookup table).
- The conversation tool runtime binds every background-runtime dependency
  (mailbox, clock, event sink, environment, workspace, artifact store)
  exactly once at construction; the background-registry identity and its
  execution records can never be replaced or reset by a configuration
  change.
- `ToolExecutionId` values are Conversation-owned typed `exec_<uuid-v7>`
  identities. Allocation validates absence and refuses collisions without
  overwriting output. Explicit admission ordinals and durable journal sequences
  determine order; UUID lexical order has no execution semantics.
- Starting, Running, and Cancelling can settle directly or retain a candidate
  in PublishingTerminal until durable publication succeeds. The six terminal
  states (`Succeeded`, `Failed`, `Denied`, `Cancelled`, `TimedOut`,
  `OutcomeUnknown`) are absorbing; exactly one terminal transition
  settles an execution. `Cancelling` is non-terminal: it means cancellation
  intent committed and the cancellation was requested — terminal certainty
  is still pending, and it is not a confirmed cancellation. When the
  executor returns, its proven settlement decides the terminal state: an
  executor-proven cancellation settles as `Cancelled` with the
  registry-retained reason and the phase derived from its logical start
  frontier (`BeforeStart` or `DuringExecution`), while every
  other executor-proven outcome (`Success`, `Failed`, `Denied`, `TimedOut`,
  `OutcomeUnknown`) settles under its own truthful lifecycle state.
- The dispatch ownership commit is the background linearization point: the
  registry synchronization boundary is acquired first, the deciding
  attempt-cancellation observation happens at that same protected boundary,
  and the prepared→owned transition follows. Cancellation observable at the
  boundary rolls the prepared dispatch back completely (no published
  record, no accepted result, runner never begins); ownership wins commits
  exactly once and later attempt cancellation can never reclaim the
  execution.
- The cancellation-vs-completion race is linearized: the first registry
  transition that commits either terminal completion or cancellation intent
  wins. Completion-first makes later cancels idempotent no-ops returning the
  terminal snapshot. Cancellation-intent-first commits the request and its
  reason (`Cancelling`), but the request alone is not a confirmed
  cancellation: the executor owns the physical terminal outcome. Only an
  executor-proven cancellation settles as `Cancelled`, canonicalized with
  the retained registry reason; an executor that raced past the request and
  proved success settles as `Succeeded` with `ToolExecutionStatus::Success`
  — the cancellation intent can never manufacture a cancellation settlement
  over a proven success. The remaining executor-proven outcomes likewise
  survive under their own truthful terminal states: a known executor
  failure as `Failed`, a proven deadline settlement as `TimedOut` (the
  cancellation request did not manufacture it), and an executor
  `OutcomeUnknown` as `OutcomeUnknown` — a cancellation request is not a
  confirmed cancellation result, so the registry preserves the executor's
  honest unknown instead of rewriting it to the cancellation winner.
- Every successfully dispatched execution reaches exactly one terminal
  registry state and claims at most one terminal inbound publication
  (a timestamped `UserMessageBlock` with `UserSource::Runtime` through the
  conversation mailbox, `background-<exec>-terminal`); publication failure
  retains the terminal registry state without rolling the execution back.
- A background dispatch returns an accepted result (`execution_id`, state,
  tool) without blocking the originating attempt on detached settlement;
  background completion never reopens or mutates a settled attempt.
- One conversation has one canonical inbound mailbox ordering domain: the
  conversation tool runtime owns the mailbox, background terminal
  notifications publish into exactly it, and the Agent Loop drains exactly
  it at every safe boundary. An attempt over a tool runtime of a different
  conversation is rejected structurally.
- A `ConversationToolRuntime` may only contain resources belonging to its
  own `ConversationId`: it composes one `ConversationStoreBinding`, derives
  the narrow mailbox capability and full store handle from that same binding,
  and rejects a binding for another conversation before the background
  registry is built with typed `DurableConversationMismatch`.
  `request.conversation_id == tool_runtime.conversation_id ==
  tool_runtime.mailbox().conversation_id == background_registry.conversation_id`
  therefore holds structurally, and no production configuration can split
  mailbox and full-store authority.
- The artifact store and the model workspace are disjoint filesystem
  regions: construction rejects an artifact root that equals the workspace
  root, nests inside it, or contains it — including symlink-resolved
  overlap — so runtime-private output files are not included in the default
  cwd-based Glob/Grep traversal. An explicit absolute path still resolves
  under the ordinary native file-tool contract: Write/Edit treat it as a
  host path, while Read, Glob, and Grep refuse one outside the Session's
  admitted Client workspace. The conversation's
  managed tool-output namespaces are disjoint from artifact and workspace
  roots. Namespace bindings, filesystem identities and ownership markers
  authorize only those private temporary directories, never the temporary
  parent. Symlinks cannot redirect allocation or transfer read authority.
- All progress entering runtime state and events passes through one shared
  UTF-8-safe bound (`bound_tool_progress`); the foreground reporter and the
  background registry produce the same normalized value, and an oversized
  multibyte message can never panic or strand an execution. The foreground
  reporter additionally retains at most
  `MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL` observations per active call
  (earliest prefix plus latest), so a misbehaving executor cannot grow the
  transient per-call progress buffer without bound; background progress
  keeps only the latest bounded snapshot per execution record.
- Agent Status is a read-only projection: the executing attempt captures the
  active registry snapshot once and the runtime-owned `background_execution`
  built-in section shows only `Starting`/`Running`/`Cancelling` entries in
  allocation order, under explicit count/text bounds. Omitted active entries
  are reported structurally; no extension provider can register or construct
  a status section.

## MCP liveness, connection generations, and recovery (Issue #205)

MCP is a Tool executor and transport adapter. It owns MCP-specific physical
execution, external-effect certainty, connection health, protocol
cancellation, and capability acquisition. It owns **no** generic Tool timeout
policy, **no** Agent retry policy, and **no** canonical Tool settlement:
those belong to the generic lifecycle of "Tool execution liveness deadlines
(Issue #204)" and the outcome contract of "Tool outcome certainty
(Issue #202)".

### The external-effect frontier

- **The frontier is `rmcp::Peer::send_cancellable_request` returning `Ok`.**
  rmcp's `Err` is produced by exactly one condition — the peer's outbound
  channel send failing because the service event loop is gone — so it proves
  the request was never enqueued, never serialized, and never written. `Ok`
  proves only that the request is enqueued: the write happens in the service
  loop's own send task, and nothing observable to the call distinguishes
  "not yet written" from "written and executing". The frontier is drawn at
  enqueue deliberately and conservatively, never from convenient future
  polling behaviour.
- **Before the frontier, failures are ordinary.** A poisoned generation, a
  closed runtime, invalid arguments, an unavailable transport (including a
  failed bounded reconnect), and a retired capability generation all settle
  as `Failed`: rustX can prove no remote side effect was possible, and
  claiming `OutcomeUnknown` there would be dishonest in the opposite
  direction. Cancellation intent observed before the frontier settles as a
  proven `Cancelled { DuringExecution }` and no request is dispatched at
  all.
- **After the frontier, only a correlated remote response proves
  terminality.** A `CallToolResult` or a JSON-RPC error answering this
  request id is proven remote terminality (`Success`/`Failed`). Transport
  loss, a poisoned generation, a cancellation notification rmcp
  acknowledged, and an abandoned response channel all leave the external
  outcome unknown, so the executor reports `OutcomeUnknown` — which the
  generic lifecycle surfaces as unconfirmed settlement evidence. Dropping a
  response future is never evidence of anything.

### Cancellation propagation

Cancellation past the frontier has **two planes**, and only one of them holds
settlement authority:

```text
remote control plane            local ownership plane
  notifications/cancelled         this request's in-flight HTTP request
  best-effort, unacknowledged     (Streamable HTTP only)
  MAY never complete              terminated and *proven released* by
                                  rustX-owned state alone
```

- **Remote cancellation is best-effort and never holds settlement hostage.**
  `notifications/cancelled` is the strongest cancellation the negotiated MCP
  protocol defines and the protocol defines no acknowledgement of it, so
  sending it is never proof that the remote operation stopped. It is also
  never an unbounded prerequisite of settlement: the send is *raced*, not
  awaited. Once generic cancellation or deadline intent reaches an MCP
  `ToolCall`, the MCP settlement plane reaches a terminal decision without
  depending on that send completing — the generic Issue #204
  settlement-control guard is never the bound for an MCP transport fact.
- **The bound is rustX's own local request ownership, and it is an explicit
  lifecycle.** Over Streamable HTTP a dispatched `tools/call` is a live HTTP
  request: its POST future while the response headers are outstanding, and
  then its SSE response body. rustX supplies the HTTP client the transport
  posts through, so it owns those objects, and it keeps **one lifecycle entry
  per admitted tool invocation**, keyed by the exact JSON-RPC `RequestId` rmcp
  put on the wire. One request id is one entry for one connection generation;
  a duplicate dispatch or a duplicate registration fails closed rather than
  overwriting a live ownership state.

  ```text
  admit(id)  or  begin_dispatch(id), whichever interleaving arrives first
      -> AwaitingDispatch   on rmcp's peer outbound queue: no local activity
                            has begun and the outbound participant has not
                            reached the seam
      -> DispatchOwned      the send future owns it and has not handed it to
                            the inner transport
      -> HttpOwned          (baton passed) the POST future, then the SSE
                            response body it produced
      -> Released           terminal: every local participant is gone and
                            none can dispatch it or hold HTTP activity again
      -> forgotten          the admission guard dropped *and* the outbound
                            participant decided
  ```

  Ownership is a **baton, never two parallel owners**: registration hands it
  from the outbound participant to the POST, because settlement must never
  come to depend on rmcp resolving an outbound send.
- **Terminal Tool settlement happens-after every local participant capable of
  later dispatching that request id has become terminal.** This is the whole
  point of the first phase above. `Peer::send_cancellable_request` returning
  `Ok` only enqueues the request; rmcp's service loop dequeues it later and
  *calls* `Transport::send`, and only then spawns the future that call
  returned. `Transport::send`'s **synchronous prologue** is therefore the
  dispatch linearization point — the decision is frozen before the returned
  future exists — and one further check immediately before that future could
  poll the inner send drops it **unpolled** when a termination landed in
  between. Cancelling a token that a future dispatch *would* observe is
  intent, never evidence.
- **A correlated response does not prove local HTTP release.** rmcp 3.2.0
  forwards a POST SSE response before draining and dropping its response
  body. `dispatch_owned_request` retains admission and awaits the exact
  request's release latch before returning, including for successful
  `tools/call` and Tasks ACKs. Cancellation and the existing absolute
  control-request bound cover release cleanup too; the captured response
  retains its arbitration authority. Standalone GET activity is
  connection-owned and is not part of this request-local wait.
- **Request lifecycle authority is created once per request id per connection
  generation and may only move toward terminality. It is never resurrected.**
  An entry is removed only once every participant is terminal, so a late
  outbound participant can never find its entry missing and mint a fresh,
  uncancelled one in its place. After the generation's outbound seam ends the
  seam creates nothing at all and refuses unconditionally.
- **A tracked POST registration requires the dispatch baton.** `Released ->
  HttpOwned` is impossible, and so are `HttpOwned -> HttpOwned` and
  `AwaitingDispatch -> HttpOwned`: each is refused with a pre-cancelled,
  untracked guard that can neither reach the network nor release ownership
  that is not its own. A released request's release proof stays terminal.
- **Absence never means "not yet registered".** Cancellation reads the entry's
  explicit phase, and each has different settlement evidence:
  - `AwaitingDispatch` — the token is cancelled and settlement **awaits the
    outbound participant's own decision**: it reaches the seam, observes the
    terminal lifecycle state and refuses, or the generation's outbound seam
    ends first and publishes that it can never arrive. Either way the request
    never reaches the network, and the settlement that follows is a proof
    rather than an expectation;
  - `DispatchOwned` / `HttpOwned` — that exact local activity is terminated
    and settlement awaits an explicit release proof that the inner send, the
    POST future, or the response body was **dropped before the proof fired**;
  - `Released` — every local participant already finished. This is the race an
    absence-based reading could not see: a cancellation landing after the POST
    released but before rmcp delivered the correlated response looked
    identical to "the POST has not started", so it created a pre-termination
    record for a request that could never register again, and that record then
    survived until the connection generation closed. Nothing is terminated,
    and nothing is recorded.

  That proof depends on no remote response, no protocol acknowledgement, and
  no timer. Over stdio there is no such local half — an outbound write owns no
  resource that outlives it — so the termination is already settled.
- **Every request lifecycle has a request-local forget point.** The
  invocation's admission guard drops on every path out of the executor and its
  outbound participant decides exactly once, so a normally completed request
  cleans up its own state with the connection still open. The memory bound of this layer is `O(in-flight tool calls)` and never
  `O(requests this generation has ever raced)`; connection close only clears
  what is still genuinely in flight.
- **`notifications/cancelled` alone never owns HTTP cancellation.** Local
  HTTP request termination is a separate owned control primitive inside the
  MCP adapter, not a hoped-for side effect of the protocol notification.
  Timing a future out, or dropping one and calling the drop a proof, is never
  settlement evidence.
- **A correlated remote response always wins.** The response channel is
  retained across the whole cancellation path. rmcp resolves the request's
  local responder in the same event-loop step in which it reports the
  notification's send outcome, and rustX's own local termination resolves it
  through the ordinary transport-send failure path, so after either fact the
  response channel is *checked* without waiting. A result that beat the
  cancellation therefore still becomes the call's outcome as proven remote
  terminality; only when no correlated remote response can be established is
  the external outcome unknown.
- **A call that terminated its own transport-level request is not evidence
  about the connection.** The transport-send failure it then observes is
  explained by that termination: the Streamable HTTP session survives an
  aborted request, so the connection generation is not retired over rustX's
  own cancellation.
- **`Unconfirmed` keeps its Issue #204 meaning.** Nothing is reported until
  the local ownership proof has resolved, so when the MCP settlement plane
  reports unconfirmed evidence every rustX-owned local activity of that
  invocation is over — no task, no process, no in-flight HTTP request, no
  response body — and only the remote external effect remains uncertain.
- **Drain owns these primitives.** Closing a runtime terminates every request
  it still owns locally before it joins the transport worker that holds their
  futures, so no per-request control primitive outlives the connection.
- **MCP never chooses a canonical terminal status.** Whether confirmed
  settlement becomes `Cancelled` or `TimedOut` is decided by the generic
  lifecycle from the winning cause. Repeated cancellation signals are
  idempotent with respect to canonical settlement: the call slot is
  absorbing once its terminal result commits.
- **Progress is liveness evidence only.** Remote progress notifications are
  forwarded through the one generic `ProgressReporter` seam, which refreshes
  the idle watchdog and can never extend the hard deadline. The MCP executor
  declares `ToolProgressCapability::Meaningful` because it forwards genuine
  remote notifications; it fabricates no heartbeats, and a server that sends
  none stays bounded by the hard deadline alone.
- **The liveness guarantee.** Progress is idle-liveness evidence, so the exact
  guarantee matters:

  > Every admitted MCP request that rustX can identify as belonging to a live
  > local `ToolCall` retains at least one liveness occurrence once genuine
  > remote progress for that request has been observed, until that `ToolCall`
  > consumes or relinquishes that liveness state.

  Payload detail is explicitly **not** guaranteed. Progress delivery is not
  lossless and is not claimed to be: payloads may be coalesced, and a
  subscriber's delivery queue drops on full. What may not be lost is the
  *occurrence*, because losing it turns genuine remote progress into a false
  idle timeout.

  The qualifier "has observed" is load-bearing and marks where the adapter's
  ownership begins. Delivery of an inbound notification *into* the adapter is
  rmcp's: its service loop hands notifications to the handler on a spawned
  task while it resolves a response's local responder inline, so on an
  ordered transport a notification that the peer sent immediately before its
  response may not have reached the router when that response settles the
  call. rustX cannot preserve evidence it was never given. That window is not
  a liveness hazard, because it can only lose a notification when the
  correlated response has already arrived: the call settles at once and no
  idle watchdog is consulted.
- **Two windows could lose the occurrence, and both are closed.** An MCP
  client cannot know a request's progress token before the request exists —
  rmcp mints it inside `send_cancellable_request` — so a server that answers
  with a progress notification immediately races the dispatching call's
  subscription. And because a correlated response outranks progress in the
  executor's biased arbitration, a ready response would otherwise end the call
  with notifications still queued. The executor therefore drains its
  subscription before classifying a response or settling a cancellation, so
  notifications the peer already delivered on the same ordered transport are
  reported before the terminal result — durable fact order stays terminal-last.
- **Remote terminality and caller ownership are separate dimensions.** A
  correlated answer — a `CallToolResult` or a JSON-RPC error for the request
  id — ends the request's *remote* execution. It is not evidence about the
  dispatching call, which may still be between its effect frontier and its
  subscription, because rmcp mints the progress token inside the request.

  > A correlated response ends remote execution but does not end the
  > dispatching caller's progress-consumer ownership.

  Admission consumption is tracked independently of both facts:

  | caller | admission | remote | action |
  |---|---|---|---|
  | live (awaiting subscription or subscribed) | pending or consumed | open or terminal | retain evidence/delivery |
  | relinquished | pending | open | payload-free tombstone, no delivery index |
  | relinquished | pending | terminal | forget |
  | relinquished | consumed | open or terminal | forget |

  > A relinquished progress record survives only while it is still needed to
  > prevent a not-yet-consumed outbound admission from resurrecting caller ownership.

  A subscription is therefore never refused because the request is already
  answered: the call is alive until it has processed that response and
  settled, and the buffered occurrence is claimed atomically when it
  subscribes and reported before its terminal result.
- **One RAII owner represents the caller dimension.** The dispatching call
  takes a progress lease in the same await-free step that admits its request
  locally, and dropping that lease is the only relinquish. Cancellation, a
  deadline, transport loss, protocol corruption, a refused dispatch, a send
  failure and ordinary completion therefore all release progress ownership
  through one path, so a call that exits before ever subscribing leaks
  nothing and no exit branch carries progress cleanup of its own.
- **Tombstones protect only the pre-admission race.** Caller relinquishment
  before `Transport::send` consumes admission leaves a payload-free tombstone
  with no delivery index. Late admission consumes and forgets it without
  recreating caller ownership. Remote terminality also makes it unnecessary.
  After admission is consumed, caller relinquishment forgets immediately,
  including when the remote server never answers. Refused dispatch consumes
  admission in the synchronous prologue and marks the remote side terminal.
  Remote execution uncertainty does not retain progress-router state; it is
  represented by the canonical `OutcomeUnknown` Tool result.
- **The subscription window is closed by ownership, not by capacity.**
  Bounding a speculative pre-subscription cache can never be correct: nothing
  bounds how many admitted requests are inside that window simultaneously, so
  any capacity there makes a legitimate live request's only liveness
  occurrence an eviction candidate — including at the hands of another
  legitimate request. rustX instead hands rmcp its own transport wrapper and
  registers a tool invocation's `(RequestId, ProgressToken)` pair
  **synchronously inside `Transport::send`**, before the message reaches the
  wire. That registration *happens-before* the server can receive the request,
  which happens-before the server can emit progress for its token, so **there
  is no unowned request-token window**.
- **Known tokens and unknown tokens do not share a container.** A token
  registered by the dispatch seam is a *known live request token*: O(1) state,
  **never evicted by capacity**, removed at the request's own terminal forget
  point defined above. A token stops being deliverable the moment
  its call relinquishes, so progress that arrives afterwards is unsolicited
  rather than stored. Any other token
  is *unsolicited peer progress*: it is counted and dropped, and occupies no
  storage at all. Peer-controlled traffic therefore has no capacity to consume
  and nothing of a live request's to displace.
- **Payloads may be coalesced; the occurrence may not be lost.** A known
  token with no subscriber yet keeps one entry — the latest payload plus an
  occurrence count — so repeated notifications collapse to O(1) without losing
  the fact that progress happened. A subscriber's queue is bounded and drops
  on full, which cannot erase an occurrence either: the queue is full
  precisely because that many undelivered proofs of remote liveness are
  already in the subscriber's hands. Progress delivery is explicitly **not**
  lossless and is not claimed to be.
- **The live set is bounded by in-flight requests, not by a router constant.**
  O(live callers + unresolved outbound admissions): one entry per live caller
  and one payload-free tombstone per relinquished request still awaiting its
  outbound admission. Repeated admitted calls whose remote outcomes remain
  unknown retain no history. Concurrency above any fixed cache size cannot
  starve a call of its own progress. The router reorders and coalesces
  delivery of notifications the peer genuinely sent; it never invents one.

### Connection generations

- **A connection generation is one concrete negotiated transport/session
  authority**: one spawned stdio unit or Streamable HTTP session, its
  completed handshake, its negotiated revision, its rmcp peer, and its own
  protocol-corruption observation seam. A generation is never repaired — it
  is live or dead.
- **`McpConnection` is the stable connection owner**, and it is what a
  published capability generation and every discovered executor bind to.
  Executors resolve the authoritative generation at dispatch, so a replaced
  transport is served immediately by every already-admitted tool and a dead
  transport never permanently poisons a published capability generation.
- **A generation becomes dead only on proof**: its runtime was closed, the
  framing seam recorded a confirmed structurally invalid peer message, or an
  operation observed a transport-class rmcp failure. A tool call that merely
  failed proves nothing about the transport. The proof is recorded
  monotonically, so repeated loss signals produce exactly one retirement.
- **Reconnection is bounded by construction**: at most one connect attempt
  per dispatch, driven inline by the dispatching execution future, before
  that dispatch crosses its own frontier. There is no reconnect loop, no
  backoff timer, no detached reconnect task, and no background health
  prober. A failed attempt fails exactly that one pre-frontier dispatch.
- **Reconnect is never replay.** Reconnection is reachable only from a *new*
  dispatch's transport resolution. There is no queue of in-flight requests,
  no correlation-id carry-over, and no resubmission path: a request that
  crossed the frontier lives entirely inside its own execution future, which
  has already reached a terminal classification before any replacement
  generation exists.
- **A reconnect advances the shared invalidation epoch**, marking frozen
  capability knowledge as needing revalidation. It never erases the
  published last-known-good generation.
- **The connection owns physical settlement of every generation it created.**
  Retired-but-unclosed generations are closed before a replacement is
  established and again at connection close, so at most one server process
  of a connection is alive at a time and drain never inherits an unsettled
  corpse.

### Configuration failure preserves the published generation

Selected-source preparation failure rejects the whole candidate. The exact old
snapshot, endpoint bindings, policies, profiles and executors remain authoritative.
No unavailable replacement catalog or changed policy is partially published.
Physical connection recovery inside a frozen source binding remains the existing
MCP lifecycle owner's responsibility; it cannot republish configuration.


### Protocol corruption

- Every catalog health rejection of confirmed protocol corruption invokes the
  existing poison/shutdown owner before returning. This includes the checks
  before discovery, after listing and before invocation validation completes.
  No `tools/call` effect is needed to request shutdown. Generation retirement
  retains physical settlement ownership; a diagnostic, business-stream EOF or
  execution-lease release alone cannot discharge it.
- Source credentials are removed before protocol evidence is truncated. The
  recorder owns this transport generation's captured `SourceCredentials`; it
  redacts the original reason and offending line before retaining the bounded
  previews. Classification and bytes delivered to rmcp stay unchanged. Runtime
  health, poison and listing diagnostics are also redacted at their credential
  owner before catalog rejection or a pre-dispatch failure can reach a generic
  Tool result, canonical history or a model-facing projection. This boundary
  applies even when `tools/call` was never created.
- Confirmed protocol corruption stays fail-closed and unchanged: the
  generation is poisoned, the in-flight operation never synthesizes a
  successful result and never guesses correlation ownership, and the
  generation never serves later operations as healthy. Corruption observed
  after the frontier with no correlated remote response is `OutcomeUnknown`
  under the Issue #202 contract, never an ordinary `Failed`. A poisoned
  generation is retired and may be replaced by a later healthy generation
  for future work — never by replaying the invocation it poisoned.

### Observability and drain

- **MCP-specific facts are bounded, typed, and diagnostic.** Each connection
  keeps a bounded ring of typed connection facts (generation established,
  generation lost with its proof, replacement unavailable), and a dispatch
  that could not obtain a transport carries a bounded rendering of the most
  recent ones into its `ToolExecutionResult` diagnostic, which the Event
  Journal already commits with the call's terminal fact. Every post-frontier
  MCP diagnostic names the connection generation it happened on, so an
  ambiguous call and the later call that succeeded are correlated. MCP
  connection state deliberately never becomes canonical conversation state,
  and no MCP fact redefines a generic Issue #204 lifecycle fact.
- **Drain closes publication authority.** Closing a connection cancels its
  ownership root first, so a connect in flight settles its own physical
  process and returns rather than blocking drain behind a handshake; then
  every generation it established is driven to physical settlement. After
  drain no acquire can establish a generation, no reconnection can spawn a
  server, and a later dispatch through a stale handle settles as an ordinary
  pre-frontier failure — never as a second terminal outcome. No reconnect,
  refresh, or notification task introduced by this contract can outlive the
  connection, because none of them is a task: reconnection is owned by the
  dispatching execution future.

## Native tools and Bash (M5)

- Native Write/Edit resolve relative model paths against the
  authoritative execution cwd (`Workspace::root()`) and use absolute paths
  as ordinary host filesystem paths. Both forms are lexically normalized for
  `.` and `..` before filesystem behavior, without requiring intermediate
  components to exist. They no longer impose workspace containment. Native
  Read, `read_image`, Glob, and Grep share the lexical normalization but
  require the
  result to stay inside the Session's admitted Client workspace — their
  physical reads and traversal cross the Execution Client boundary, and an
  unbound
  Session answers `Session execution unavailable`. Workspace remains the runtime/Bash cwd authority, while
  `locator.rs` remains the runtime read resolver for advertised managed-output
  paths and unrelated runtime invariants; `ManagedToolOutput` owns the narrow
  model-mutation rejection for that namespace. Final-component symlinks are
  followed by atomic
  Write/Edit commits so the link itself is not replaced.
- The model-facing contracts of the ordinary native tools are
  `read {path, offset?, limit?}`, `write {path, content}`, `edit {path,
  edits:[{oldText, newText}]}`, `glob {pattern, path?, limit?}`,
  `grep {pattern, path?, glob?, ignoreCase?, literal?, context?, limit?}`,
  `bash {command, description?, timeout?, run_in_background?}`, and capability-gated
  `read_image {path}`. Bash description is presentation metadata only. Read accepts
  offset zero and normalizes it to one; Grep defaults to 100 matches and
  Glob to 1000 results, with larger caller limits accepted.
  Adopting the schema convention never imports another agent's runtime,
  subprocess model, permission system, ignore behavior, or result ordering.
  `file_path` is intentionally not an alias for `path` and is rejected by
  the canonical schemas, as are unrelated obsolete spellings.
- **Cwd-oriented file paths.** Native file tools resolve a relative `path`
  with `Workspace::root().join(path)` and use absolute `path` values
  directly. Resolution is a small native file-tool boundary, not a second
  authorization system. An invalid filesystem operation is a normal failed
  result, never an Agent Loop failure. Read/Grep/Glob may inspect advertised
  managed output, while ManagedToolOutput rejects model-originated Write/Edit
  mutations of that runtime-owned namespace.
- **One Edit invocation is one atomic transformation from one original file
  snapshot to one final file snapshot.** Every `oldText` is resolved against
  that same snapshot; exact matching is preferred and an NFKC-based fallback
  normalizes trailing whitespace, smart quotes, dashes, and special spaces.
  Effective occurrences use non-overlapping counting, ambiguous or
  overlapping ranges fail, and all validation precedes one atomic commit.
  BOM and the original LF/CRLF/CR style are restored. Any failure leaves the
  file unchanged. The registry normalizes known malformed Edit arguments
  before canonical schema validation; the provider and Agent Loop remain
  unaware of those variants.
- **Glob and Grep observe one shared file universe.** The Execution
  Client's private `search` module — not either tool, and not a traversal
  crate's defaults — owns that policy, enumerated descriptor-relative
  below the retained workspace `PackageDirectory`: relative roots are
  cwd-oriented and absolute roots must stay inside the Session's admitted
  Client workspace, hidden files visible, ignore files (`.gitignore`,
  `.ignore`, git global excludes, `.git/info/exclude`) deliberately not
  applied, symlinks never followed (neither directory-symlink recursion nor
  a file symlink's target enters the universe, and a symlinked root is
  refused), normalized root-relative
  paths, and deterministic lexical enumeration. A caller filter — Glob's
  `pattern`, Grep's optional `glob` — only narrows that shared set; neither
  tool can reach a file the other cannot see. The substrate is not a tool:
  it is never registered, never model-facing, and never a generic
  search-provider framework.
- Native search is linked, never spawned: `globset`,
  `grep-regex`, and `grep-searcher` are implementation dependencies of the
  Client-side shared substrate and of the Grep engine. The runtime never
  depends on a
  system-installed or vendored `rg` executable, none of those crates'
  defaults are part of a model-facing contract, and `grep-searcher` never
  owns workspace traversal — it only decides how matching happens inside a
  file the substrate handed it.
- Glob and Grep results are deterministically ordered and bounded: Glob
  returns lexically ordered POSIX root-relative paths, and Grep returns
  `path:line: text` matches plus `path-line- text` context. Both use a
  complete-line 50KB text projection and actionable continuation messages;
  Grep also shortens long lines to 500 Unicode characters. Read owns the
  corresponding sequential 2000-line/50KB head and never uses head/tail
  preview semantics.
- These five tools publish plain text, not JSON envelopes. Their 50KB
  content budgets remain below the unchanged global 64KB model-result safety
  boundary, which remains a last-resort limiter for Bash, MCP, and other
  tools. Every recoverable cutoff tells the model the next offset/limit or
  refinement to request.
- Grep distinguishes a content policy from an execution failure. A file
  whose bytes are not valid UTF-8 is not searched, contributes no matches,
  and is not an error — binary content is never fabricated as text. A file
  the shared traversal enumerated but that cannot be *read* is an explicit
  Grep failure naming the path: silently reporting it as "no matches" would
  remove a file from the searched universe without telling the caller.
- The model-facing Bash `timeout` is measured in **seconds** and is
  converted to the internal `Duration` at the Bash input-contract boundary.
  No unit conversion exists anywhere below it: the executor, supervisor,
  process-group lifecycle, cancellation, timeout settlement, descendant
  termination, and output capture keep their existing native representation.
- Finite background Jobs expose `job_list`, `job_status`, `job_wait` and
  `job_cancel`; durable native Agents expose `subagent`, `list_agents`,
  `send_message`, `wait_agent` and `interrupt_agent`. Separate registries own
  separate domains, with shared lower-level cancellation/settlement machinery.
  Listings are bounded and conversation-scoped. Jobs never resume; Agents may
  resume under the same identity with a fresh activation. No generic
  model-facing execution handle, kind discriminator or action mega-tool exists.
- Model-facing output is bounded by named limits. Text overflow is not an
  artifact (Issue #86): native Bash and MCP logical results (a managed
  Python tool's results included — Python tools are MCP tools) all
  cross the shared Tool Plane normalization seam in `tools/output.rs`. The
  managed tool-output store owns two deliberately distinct lifecycles over
  one authorized read-only root. `FOREGROUND_TOOL_RESULT_PREVIEW_BYTES`
  (currently 16 KiB) is the shared foreground projection threshold;
  `MAX_MODEL_TOOL_RESULT_BYTES` (currently 64 KiB) is the absolute
  canonical/model-facing safety bound for every complete
  `ToolExecutionResult::model_facing_projection`, including tool-owned
  content, runtime-owned status feedback, and managed continuation; and
  managed output is complete
  auxiliary execution text, not canonical history or a semantic artifact.
  Foreground output at or below the threshold remains a direct result and
  creates no file. Past the threshold the contract splits by adapter: the
  native Bash path lazily allocates exactly one result spill
  (`<temp>/rx-<16 hex>/r-<16 hex>.txt`, independent random names,
  `create_new`), writes the complete representation once, and publishes a
  bounded deterministic preview plus typed continuation metadata
  (`ToolExecutionResult::managed_output`, never a magic tool-JSON key,
  never a `FileReference`, never a semantic artifact, and never a model
  `File` modality); on that path allocation failure is `Unavailable` and a
  write failure retains the locator as `Partial`. A foreground MCP result
  instead has no eligible Execution Client save binding: its capture is
  preview-only, so crossing the threshold publishes the bounded preview
  plus a typed `Unavailable` continuation with an explicit not-saved
  diagnostic — no spill, no locator, no Read/Grep promise, no Client
  launch/query/wait and no local retention of the complete output; the
  remote `is_error` verdict is never rewritten by the absent optional save.
  Result size alone never turns semantic
  success into failure. Failing tool results are intentionally passed back
  to the model as bounded correction evidence. `ToolExecutionStatus` remains
  the typed canonical state; `ToolExecutionResult::model_facing_projection`
  is the single provider-independent owner of status rendering,
  content/continuation priority, UTF-8-safe truncation, and the aggregate byte
  bound. Provider adapters only translate that projection and do not choose
  failure policy or truncate independently. The bounded preview is the
  canonical replayable record and the model can Read/Grep the complete
  auxiliary path explicitly only when a locator exists.
  MCP content blocks — a managed Python tool's results included — are
  budgeted collectively, so UTF-8/JSON framing is never delegated to bounded
  subprocess stdout capture. The upstream `rmcp` `CallToolResult` is already
  fully materialized when it reaches the adapter; bounding the HTTP receive
  itself remains issue #578.
  A **background** execution instead owns one live-output channel from the
  dispatch commit point on (`<temp>/rx-<16 hex>/e-<16 hex>.output`): the file is
  allocated before the accepted result advertises its absolute path
  (`output_path`) with Read/Grep continuation guidance. Bash appends from the
  first byte; MCP writes its final complete deterministic result
  there when it becomes available. Accepted and terminal messages reuse the
  exact same path, no secondary `r-<16 hex>.txt` is created, and the
  terminal canonical projection remains bounded while structurally retaining
  the typed locator/guidance. An output-storage failure of an
  already-advertised background path settles as explicit `Partial`, never a
  false `Complete` claim.
- Background output ownership has a concrete linearization order: dispatch
  allocation precedes accepted publication; the origin owns its sink until
  its executor future returns; the runner invokes terminal settlement only
  after that return; and registry terminal publication is the structural
  settlement winner. No MCP writer remains after settlement can win,
  so cancellation cannot be followed by a late result write that mutates
  settled output/result state. The complete managed payload remains auxiliary
  output only; canonical history contains the bounded projection and typed
  continuation, never the full oversized payload.
- The advertised background live-output locator participates in EVERY
  terminal settlement after the dispatch commits — execution status and
  output completeness are independent axes, and no post-accept Bash
  return path escapes with `managed_output: None`. A settlement whose
  storage was healthy and whose subprocess never started (input parse
  failure, non-unix refusal, supervisor spawn failure) settles Failed
  with the locator as COMPLETE EMPTY output: the zero bytes in the
  already-advertised file are the complete textual output of an
  execution that produced none. A settlement whose storage was NOT
  healthy (the sink could not be opened after the dispatch committed)
  settles Failed with the locator as explicitly PARTIAL and a diagnostic
  naming the storage failure — never falsely Complete, never dropped.
  Foreground Tool Plane normalization keeps its own spill lifecycle (lazy
  allocation, no file below the preview bound, allocation failure is an
  invocation failure); the post-accept axis invariant is a
  background-execution property rooted at the dispatch commit. Every
  advertised path holds valid UTF-8 text: each byte stream is decoded
  with its own incremental UTF-8 decoder (invalid sequences become
  U+FFFD) before fragments are multiplexed, so a sequence split across
  read boundaries can never be corrupted by interleaving and Read/Grep
  always work on advertised paths. Genuine semantic artifacts
  (real files a tool produces for the user) keep the existing
  `ArtifactStore`/`FileReference` publication path.
- Test infrastructure owns every `ConversationToolRuntime` storage root by
  RAII: `common::tool_runtime`/`tool_runtime_with_store` (integration and
  scripted suites alike) return a fixture that holds the runtime and a
  `TempDir` whose drop removes the root AFTER the runtime drops (declared
  in that order); the fixture is deliberately not `Clone`, so a raw
  runtime handle can never outlive its storage owner. No test creates a
  raw `std::env::temp_dir()` storage root anymore — the pre-RAII
  `rustx-tool-runtime-*` dirs (and their in-crate duplicates
  `rustx-agent-crate-tests-*`, `rustx-crt-*`, `rustx-art-*`,
  `rustx-reg-*`) that accumulated in `/tmp` are gone, and nothing
  recreates them.
- Tool-owned structured content and runtime-owned managed-output metadata
  are different domains with different typed fields.
  `ToolResultContent::Json` is arbitrary tool-owned structured data:
  rustX reserves NO ordinary JSON field names, and no generic runtime
  code may infer semantics from properties that happen to be named
  `full_output`, `partial_output`, or `note` — an MCP or future
  plugin tool may legally return such properties as ordinary business
  data, and they project verbatim. Managed textual-output continuation
  (the absolute read-only locator, the typed complete-vs-partial state,
  and any output-storage diagnostic) is explicit rustX-owned metadata on
  `ToolExecutionResult::managed_output` — one typed source of truth,
  never encoded as magic tool-JSON keys and never a semantic artifact.
  The generic background terminal publication consumes only that typed
  metadata: the absolute locator and its fixed Read/Grep guidance are
  structurally retained under bounding, advisory diagnostics are bounded
  to `MAX_OUTPUT_CONTINUATION_DIAGNOSTIC_BYTES`, and the complete
  complete model-facing result projection — status, body, and continuation —
  never exceeds `MAX_MODEL_TOOL_RESULT_BYTES`. The bounded textual record
  remains the canonical replayable history; managed output files are
  auxiliary.
- Bash owns a distinct process group per invocation inside a dedicated
  invocation session created by a small per-invocation supervisor;
  cancellation/timeout signals the owned group (`TERM`, then a bounded
  grace period, then `KILL` when the group is still alive) and never signals
  unrelated runtime processes. The child environment is explicit
  (`env_clear()` plus runtime-approved basics and authorized entries);
  parent-process secrets are absent unless explicitly authorized.
- Shell-parent exit is not by itself the Bash settlement boundary: the
  invocation settles naturally only when the shell's terminal status is
  known, the invocation-owned process group reached its kernel-mediated
  terminal state, AND the runtime-owned output capture is settled. A
  descendant that remains in the owned group after the shell exits — with
  the pipes either still held or already redirected away — keeps the
  invocation active under the same deadline and cancellation until the
  owned group is terminal or cancellation/timeout/process-control failure
  settles it.
- **The Bash invocation ownership boundary is its dedicated process
  group.** Linux additionally makes membership immutable for descendants
  with an inherited seccomp policy rejecting `setsid(2)`/`setpgid(2)`, and
  enables child-subreaper adoption; those primitives make the group-scoped
  `waitid` terminal proof complete even for orphaned descendants. macOS has
  the same real process-group/cancellation path but no equivalent seccomp or
  child-subreaper primitive, so it does **not** treat a group-scoped
  `ECHILD` as a whole-group proof: it escalates to the outer supervisor's
  fallback containment `SIGKILL` and proves the group absent with a bounded
  `killpg(pgid, 0)` probe reaching `ESRCH`. The injected EXIT `wait` wrapper
  is a best-effort convenience for ordinary background jobs, never an
  ownership boundary. A descendant that deliberately calls
  `setsid(2)`/`setpgid(2)` leaves that boundary and exits rustX's ownership
  domain: it is not tracked, contained, reaped, or waited for, and
  settlement of the owned group does not imply it terminated. A supervisor
  loss without a waitable anchor is reported as unproven, never as a
  fabricated terminal result.
- **The `START` gate consumes only `START`.** The Bash inner supervisor's
  rustX-facing control direction has one `FrameReader` for the whole
  invocation: `await_start` drains what is already buffered before it reads
  again, consumes exactly its gate frame, and hands the same reader to the
  owned control loop, which drains it before every further read. A
  `MSG_TERMINATE` that the kernel delivered in the same `read()` as
  `MSG_START` therefore still drives the ordinary `TERM` -> grace -> `KILL`
  path — cancellation and timeout stay authoritative until physical
  settlement, and the runtime never depends on two writes becoming two
  peer reads. This is the shared control-frame ownership invariant stated
  above, applied to the M5 unit.
- **The inner supervisor PID is an ownership anchor with exactly one
  reaping owner; generic child-reaping paths can never consume it.** A
  process used as a lifecycle identity anchor has one dedicated reaping
  owner. In the normal lifecycle the outer supervisor's dedicated anchor
  path is that owner (observe with `WNOWAIT`, issue any fallback
  containment signal while the identity is retained, release only through
  the group-scoped gate), and the outer supervisor has **no generic
  `waitpid(-1)` reaping loop** — every child of the outer is either the
  anchor or an in-group adopted descendant, so the gate reaps the whole
  child domain and a generic loop could only ever consume the anchor and
  lose the abnormal-exit fallback-containment decision. The inner
  supervisor's own reaping hygiene consumes only its own children (bash
  and adopted in-group descendants), never an anchor of another owner. In
  the catastrophic lifecycle rustX becomes the anchor's reaping owner only
  by adoption (see the catastrophic-containment bullet below).
  Subreaper adoption is a process-reaping implementation detail and does
  not by itself expand semantic ownership beyond the defined
  process-group boundary.
- **An anchor `ECHILD` is never a terminal process-group proof.** If the
  dedicated anchor observation (or the catastrophic adoption path) sees
  `ECHILD`, the anchor identity is unreachable — the owned group may still
  exist. It is an ownership invariant violation (before the intentional
  release no other code may reap the anchor) and is handled as such: the
  violation is reported, no numeric group id is signaled, no canonical
  terminal event is fabricated, and the invocation remains non-terminal.
  `waitid(anchor) == ECHILD` implies the owned group is terminal **only**
  when a separate, already-completed terminal proof exists (the parsed
  `AllChildrenReaped` event).
- **Every Bash result status — `Success`, `Failed`, `Cancelled`, and
  `TimedOut` — is terminal with respect to the invocation-owned process
  group**: no invocation-owned Bash process remains capable of executing
  work before any result is returned. In particular, a detected
  process-control/runtime failure determines the eventual result status but
  does not itself settle the invocation lifecycle: after a failure is
  observed, the invocation's owned group is contained, the outer
  supervisor's group-scoped wait reaches its terminal `ECHILD`, the capture
  is finalized, and only then is the remembered `Failed` result returned. A
  `Failed` result can therefore never be observed while owned work is still
  alive.
- **Process confirmation and capture boundedness are distinct**:
  `BASH_TERMINATION_CONFIRMATION` records `QuiescenceTimeout` failure intent
  when the supervisor has not confirmed terminality, but cannot settle the
  invocation. rustX continues waiting for the authoritative terminal event.
  Only after process terminality may the capture deadline force-finalize
  reader tasks and return `Failed(CaptureTimeout)`.
- Each Bash invocation owns one invocation-local supervisor process unit
  (an outer reaper-of-last-resort plus an inner session/group leader that
  spawns `/bin/bash`). Linux enables child-subreaper reparenting for
  descendants that outlive the shell; macOS has no equivalent, so a
  descendant that outlives the shell but remains in the invocation group is
  reparented to launchd and is still contained by the outer's fallback
  `SIGKILL` rather than claimed reaped. A descendant that deliberately
  leaves the group is outside that ownership domain. `/proc` enumeration is
  never the source of truth for process ownership or quiescence.
- Bash ownership commits at the successful `/bin/bash` spawn, after the
  inner has created the invocation session/group and installed the
  platform's membership policy. The inner first reports its retained anchor and waits
  for rustX's start acknowledgement; a successful spawn then reports the
  explicit ownership commit. Before that gate, setup failure may settle
  without an owned Bash domain. Once the gate is acknowledged, rustX
  conservatively treats ownership as possible even if the commit frame is
  lost.
- **Control-channel EOF is never a post-ownership process-terminal event.**
  It records `UnexpectedSupervisorExit` and channel loss, but cannot move an
  owned lifecycle to terminal. Normally only `AllChildrenReaped` does so.
  On Linux, if both supervisors are lost, the runtime process's
  child-subreaper capability adopts the invocation descendants; rustX retains
  the adopted inner anchor with `WNOWAIT`, contains the group, and reaches its
  own group-scoped `ECHILD` before committing the failed result. On macOS,
  the outer's descendants are not adopted by rustX; an unavailable anchor is
  reported as `AnchorUnavailable` and remains unproven, never terminal.
- **Runtime child-subreaper capability is a process-level kernel
  coordination primitive, not a Bash-local setting and not a generic
  reaper.** On Linux, rustX activates `PR_SET_CHILD_SUBREAPER` as a
  runtime-level prerequisite for catastrophic supervisor-loss recovery. The
  capability is owned by the runtime coordination layer
  (`crates/process-supervisor/src/process_supervision.rs`), activated lazily once per process,
  idempotently and sticky, before any supervised ownership exists. Kernel
  adoption does **not** by itself assign arbitrary adopted children to
  lifecycle ownership: in M5 and M7, only registered supervisor units rely on
  orphan adoption, containment remains unit-scoped (anchor pid and unit
  process group only — never `waitpid(-1)` or `waitid(P_ALL)`), and no generic
  unknown-child reaper exists. macOS has no equivalent primitive; its normal
  process-group path does not claim the Linux orphan-adoption proof.
- Bash signal ownership is reuse-safe by construction: `TERM`/`KILL` are
  issued by the inner supervisor with `killpg` against its own process
  group, whose numeric id is its own pid — provably allocated exactly while
  it lives. The final signal is the last `killpg`; afterwards the anchor is
  released by the reap and no further signal exists. A numeric process-group
  id that was released can therefore never receive a foreign signal — there
  is no probabilistic "reuse window". Unrelated rustX/sibling processes live
  in different sessions and can never join the invocation's process group.
  When the inner supervisor fails and containment escalates to the outer
  supervisor, the outer signals the invocation group only while its
  structural anchor — the un-reaped inner pid, which is the group id — is
  provably held (`waitid` with `WNOWAIT` observes the inner's terminal state
  without releasing its identity), and the anchor is released only by the
  final reap after that last signal. A numeric group id whose allocation has
  ended is never signaled.
- The kernel-mediated terminal condition of the invocation-owned process
  group is the **group-scoped wait**, with one authoritative reporter:
  `waitid` with `Id::PGid` matches children of the waiting process inside
  the invocation group. On Linux, `P_PGID`'s `ECHILD` is a complete
  whole-group terminal proof because seccomp makes membership immutable and
  child-subreaper adoption keeps orphaned descendants in the supervisor's
  child domain. On macOS, that `ECHILD` only proves the waiting supervisor
  has no waitable group child left, so macOS proves the group absent with a
  bounded `killpg(pgid, 0)` probe reaching `ESRCH` after the fallback
  containment signal — the Linux descendant-escape and orphan-adoption
  guarantees do not apply, and an unproven lost-anchor case is never
  converted into terminality. The outer `AllChildrenReaped` event plus
  output-capture settlement is the exact lifecycle linearization point on
  the normal path; on Linux `killpg(..., 0)` probes are never the terminal
  point because an un-reaped group-leader zombie keeps the numeric group
  observable.
- Process-control failures are never silent: supervisor setup, shell
  spawning, waiting/reaping, signaling, and control-channel failures surface
  as an explicit failed tool result — never as an ordinary `Success`,
  `Cancelled`, or `TimedOut`. Failures are distinguished by ownership:
  failures before any Bash process tree was established (control-channel
  setup, supervisor spawn, bash spawn, SIGTERM handler-installation failure)
  may return `Failed` immediately because no owned work exists; failures
  after ownership exists (signal failure, wait/reap failure, IPC failure,
  control-channel read failure, unexpected supervisor exit, rustX
  control-channel abandonment) follow the containment lifecycle — the
  failure is remembered, the owned group is contained and reaches its
  terminal state, the capture is finalized, and only then is `Failed`
  returned. If ownership of a numeric process group can no longer be
  proven, no further signal is issued and the invocation fails explicitly.
  Control-channel loss is never treated as permission for owned work to
  continue: dropping the rustX-side execution future triggers the
  supervisor unit's fail-safe containment, so an abandoned owned group can
  never escape. Cancellation/timeout intent that cannot be established
  through process control is consistent with the background registry's rule
  that an explicit process-control failure may override canonical
  cancellation settlement.
- Bash result semantics are typed: zero exit is success, non-zero exit is a
  failed result with the exit code preserved, signal death, timeout, and
  cancellation map to their canonical statuses and are never misreported as
  a successful non-zero execution. Descendant status never replaces the
  shell's business result; descendants affect when settlement is legal, not
  the shell's exit code.

## Tool replay

The default replay policy is `Never`.

After a crash, a tool with unknown completion state is not automatically replayed. Automatic replay is allowed only for tools that explicitly declare an idempotent replay policy.

## Agent-to-agent communication

Agent communication is asynchronous durable messaging, not synchronous nested agent RPC.

A send operation returns a tool result that reports durable acceptance or rejection only. The recipient later receives the payload as a `UserMessageBlock`.

Delivery acceptance means the message was durably committed for delivery; it does not mean the recipient processed it.

## Compaction

Asynchronous Summary lifetime belongs to the Session's active runtime. An
Attempt's ordinary completion or cancellation cannot revoke that operation;
blocking/manual work retains its native foreground owner. One proactive slot
includes a retained ready result, with at most one competing foreground operation.
The worker never installs. Current Safe Boundary, idle-maintenance or mandatory
recovery authority validates before staging; ordinary late completion cannot
change a frozen request or transient replay.

Only a complete accepted ChunkPlan can seal source coverage. Comparable roots
and strict continuous-prefix advancement permit current validation; equal
coverage retains the active checkpoint, smaller coverage is superseded and
incomparable coverage is refused. Installation preserves the exact current suffix
and later appends, reprices the complete primary request and commits through
current source/owner fences and Head CAS. Operation identity and admission
generation fence all callbacks and progress. Clone/Fork/import does not transfer
native installation coverage authority.

Asynchronous generation retains its original Auxiliary deadline, request/EOF
timeouts and cumulative work allowance, without an added compaction-wide
deadline or ready-result TTL. Joining/retry/re-entry never renews it. A new
blocking replacement keeps the separately derived blocking deadline. See
[asynchronous compaction](asynchronous-compaction.md).

Compaction preserves immutable canonical facts and commits a typed historical
projection. It materializes Derived summary context with scoped provenance and
retained Original references, makes a complete inclusion/exclusion decision
through base B, and activates it atomically with the local completion and
idempotent operation receipt. Omitted history at or before B never reappears in
Tail; only eligible commits strictly after B are added.

Canonical Tool occurrences, checkpoint message/block coordinates, actual-request
coordinates and provider wire labels are distinct identities. Original/Derived
call-result combinations require explicit unambiguous pairing. Repeated wire
labels across historical batches are valid; orphan or split batches reject.
Projected tools never create execution events or statistics.

The committed summary combines a validated rolling JSON summary rendered as
fixed Markdown sections with deterministic canonical tool facts. The runtime
strict schema owns semantic fields; generated prose cannot create trusted paths.
Native `read(path)` contributes a read and native `edit(path)`/`write(path)` a
modification. Lists are unique, sorted and disjoint, with modification winning
over read. Typed metadata is retained on the immutable checkpoint.

Metadata accumulates over the selected compaction lineage only: the typed
metadata of earlier compaction summaries inside the selected retired span is
inherited (`read ∪ inherited_read`, `modified ∪ inherited_modified`, then
`read -= modified`), and a summary outside that span contributes nothing.
There is no conversation-global accumulator, no sidecar file-history store,
and no hidden previous-summary channel. The metadata records conversation
facts, not filesystem state: a path is never removed because the file no
longer exists, and generated summary prose never adds a path. After the
structured body, the committed summary text appends the deterministic
metadata-derived `<read-files>`/`<modified-files>` sections (empty sections
omitted); those sections are a model-visible rendering of the metadata,
never its authority.

Because canonical history has no System role, the whole structurally valid
active prefix is eligible for replacement. Effective System authority remains
outside Surface history and is carried exactly by each Request Snapshot.

The runtime derives one deterministic policy from the frozen primary and Summary
models. For context window C, the safety margin is `M(C) = clamp(ceil(C / 20),
1, 65536)`. With primary window Cp and effective primary output Op, hard input
limit `H = Cp - Op - M(Cp)` must be positive. Proactive compaction begins at
`T = floor(0.9 * H)`; input above H requires compaction. The recent-history
target is `min(ceil(0.15 * H), 20000)` tokens.

For Summary window Cs and output capability cap, initial total Summary output is
`min(cap, max(1, floor(Cs / 4)), max(1, floor(H / 4)))`, raised when necessary
to cover frozen explicit reasoning plus 1024 visible JSON tokens. An impossible
reasoning/output combination is rejected. Summary input is independently limited
to `Cs - M(Cs) - Summary output`; neither the primary nor Summary model borrows
the other's window. Summary output can grow within the bounded derived ceiling
when output is exhausted; frozen reasoning settings do not change.

For example, Cp=256000, Op=16000, Cs=128000 and Summary cap=64000 give
M(Cp)=12800, H=227200, T=204480, recent=20000, Summary output=32000 and
Summary input=89600. With Cp=128000, Op=8000, Cs=16000, cap=8000 and an
explicit 5000-token Summary reasoning budget, H=113600, recent=17040, Summary
output=6024 and Summary input=9176. These are accounting values, not claims
about the quality of a model's summary.

Summary processing uses sequential largest-fitting UTF-8 source ranges and a
private rolling JSON value validated against the runtime-owned strict schema.
Each complete Summary request and the final complete primary request are priced
independently. Summary input reductions and primary overflow corrections apply
only to the respective measured request. No tools or spill-file fetching are
available to Summary. One final checkpoint commits after all chunks and final
fit validation; partial summaries never activate a projection.

A provider-reported input measurement is authoritative for the request it
measured and for every request context that measured one is an ordered prefix
of, under unchanged non-conversation input. In the first case the projection
is `ProviderReported`; in the second it is `ProviderAnchored` — the reported
number plus a deterministic estimate of exactly the canonical messages
appended since. Neither is ever fabricated from an estimate, cumulative usage
snapshots are never summed, and a broken prefix (a changed historical projection)
or changed non-conversation input (Effective System Prompt, tool definitions)
refuses the measurement outright rather than patching it with a guessed delta.
The anti-loop compaction progress rule is unaffected: it compares two
deterministic estimates of the actual request content and never a measurement
of one provenance against a measurement of another.

The primary request uses its frozen System, Tools, context and compatible
continuation. The Summary side request has only runtime-owned guidance, the
selected source range and previous private rolling summary. A typed native format
rejection or completed contract violation can trigger one operation-local fallback
only with sealed evidence of a real native execution. A locally validated JSON
value is deterministically rendered to Markdown.

Runtime observations in the retired span remain historical evidence. A
summary may say that a task ran earlier and later completed, but summary text
never reconstructs current Agent Status, background ownership, Tool execution,
or subagent state. Missing Agent Status output is not completion unless the
relevant status contract explicitly gives absence that meaning.

The Ledger is immutable historical fact storage; the Surface is the active
historical representation sent to the primary model; compaction replaces one
Surface span only; and RequestSnapshot freezes exact historical request-time
System bytes, ordered sections, Tool definitions, model values, Surface
revision, and continuation. The process-local Runtime Resource Snapshot is
current executable authority, not durable compaction state. Compaction never
discovers or applies configuration. The native coordinator owns application;
explicit Session adoption leaves the Ledger and Surface untouched.

A successful compaction must make measurable progress: coverage advances and
the deterministic post-compaction estimate decreases. Invalid, stale,
cancelled, failed, or post-summary-fit compactions leave both Ledger and
Surface unchanged. The pending provider continuation is invalidated exactly
once, only after the incompatible Surface rewrite succeeds. Overflow
compact-and-retry remains bounded to one retry per model turn.

Proactive work at or above T can defer only classified pre-commit failures, and
only while the complete frozen primary request still fits H. Above H and after
actual provider overflow, failure is terminal. A skipped compaction is distinct
from completion; cancellation has its own typed fact. Rapid refill is evidenced
by successive committed compactions at unchanged H, with at most one accepted
Assistant step between them, both occupancies at least 80% of H, and each gain
below 5% of H. Two rapid cycles suppress optional work; two consecutive mandatory
cycles refuse the next mandatory compaction. Two accepted steps, restored
headroom, meaningful gain, changed H or missing evidence reset the cycle counts.

When a logical step has frozen unresolved-output carryover, the carryover is
charged as the exact admitted request-only variant during fit planning and
actual-request estimation. It is auxiliary continuity context: canonical
history and protected fresh inbound retain their existing compaction
semantics, and carryover degrades or is omitted before those mandatory
semantics can fail. The frozen source identity does not change across
transient retries or an overflow compaction.

## Context assembly, admission, and Agent Status

Fresh inbound identity is explicit execution state, never inferred from
message role, history shape, or timestamps:

- A `FreshInboundTurn` is non-empty, ordered in inbound order, and
  duplicate-free; every referenced message exists in canonical history, is
  `MessageBlock::User` with `InboundKind::Message`, and carries a persisted
  timestamp. A compaction summary is user-role history and can never be
  marked fresh.
- A `FreshInboundTurn` must name canonical messages in strictly increasing
  canonical position in `message_ids` order
  (`FreshInboundError::OutOfCanonicalOrder` otherwise); the runtime never
  sorts or reinterprets a caller-supplied turn order, and canonical inbound
  order — never a timestamp maximum — is authoritative for the final
  message.
- The first-turn execution mode is an explicit trigger
  (`InitialTurnTrigger::FreshInbound(fresh)` vs `Continuation`), never an
  `Option` used to select status behavior. A FreshInbound turn offers the
  optional Agent Status opportunity; launch configuration can disable the
  configurable Time and Background modules, while the closed Todo policy
  remains enabled and emits only for committed actionable work.
- One logical primary step owns exactly one finite
  `ContributionOpportunities`. Its independent `fresh_inbound` and
  `post_tool_batch` members may coexist; they are not enum alternatives. A
  settled finite sibling-tool batch sets the attempt-local `PostToolBatch`
  member only after the canonical ToolResult batch commits. The marker is
  consumed by the next already-existing primary step and never creates,
  wakes, schedules, or prolongs a model request. FreshInbound remains pending
  until the first successful model invocation observes it (including a
  `ToolCalls` response); a failed `ContextWindowExceeded` attempt does not
  consume it. A module interested in both members captures once and evaluates
  once against the complete set.
- At the beginning of Agent Status preparation, the runtime samples its clock
  once, freezes one current Conversation Surface head, and hydrates exactly
  the captured active `MessageId`s through keyed Message Ledger reads. The
  resulting immutable `AgentStatusSurfaceView` contains the Surface revision,
  compaction generation, active ordered identities, canonical bodies, and only
  the bounded status-visibility indexes needed by the current modules. It
  never enumerates the complete Ledger. Its representation is private and its
  read-only accessors cannot replace identities, bodies, or the indexes derived
  from them. Time and Background receive that same view; neither module scans
  live conversation state independently.
- When a module contributes, Agent Status is structured runtime-owned input
  before rendering, then follows the normal Context Assembly path as a
  canonical `UserSource::Runtime` /
  `InboundKind::Context(ContextKind::AgentStatus(metadata))`
  `UserMessageBlock`. The canonical metadata carries the one UTC generation
  instant and typed admitted module membership (`Time`, `Background`, and/or
  `Todo`);
  it is the durable source of truth for later Surface scans, including after
  restart/resume. `AgentStatusGenerationMetadata` is validated canonical truth:
  construction and deserialization reject empty, duplicate, unknown, or
  non-semantic-order membership and never normalize invalid input. Renderer
  text is presentation only. The message is
  committed to the Message Ledger and Surface once at model-turn start;
  adapters never inject it. Equal rendered bytes at different admitted steps
  remain distinct facts with distinct MessageIds. If no module contributes,
  there is no empty wrapper/message and no structured status observation.
- Every composed Agent Status has exactly one deterministic presentation
  anchor, and once observable in conversation history its placement never
  changes or disappears because a later attempt starts. Placement is published
  by the runtime, never inferred by a client: each eligible opportunity
  carries the durable identity it was established against. A composition with
  a `FreshInbound` opportunity is anchored to that opportunity's
  `target_message_id`; one without is anchored to the `PostToolBatch`
  opportunity's `transcript_anchor`. A composition eligible through both is
  anchored by the message identity alone, so it can never be presented twice.
  Clients never parse the model-facing rendered body to recover section
  structure, and no layout instruction crosses the projection boundary.
- A `PostToolBatch` Agent Status is anchored to the durable transcript
  frontier of the canonical `ToolResult` batch that caused the composition,
  and later unrelated durable transcript activity cannot move that anchor. The
  anchor is frozen by the semantic owner — the Agent Loop, at the batch commit
  that establishes the opportunity — and travels with the opportunity through
  composition into the observation. The Runtime Client projects that already
  determined fact; it never reconstructs placement by reading whatever the
  global transcript frontier happens to be when it folds the status
  observation. Inbound acceptance is an independent durable boundary and may
  commit between the composition and its observation, so a fold-time frontier
  would place the status after an unrelated inbound turn.
- The Runtime Client snapshot carries a bounded window of compositions in
  composition order rather than a latest value, identified by
  `status_message_id`: a new attempt clears none of them and a replayed
  observation adds none. The retention bound is Runtime Client projection
  policy and is not part of the wire contract; `agent_status_composed`
  publishes the whole window transition — the admitted composition and the
  `evicted_status_message_id` that admission caused, if any — and a client
  folds exactly that and applies no retention rule of its own. Folding every
  live event through cursor `C` and replacing state from the authoritative
  snapshot at cursor `C` therefore reconstruct the same window, the same
  order, and the same placement, past the bound as well as below it. A
  replayed observation admits nothing and evicts nothing, so replay stays
  idempotent in a full window.
- Time, Background, and Todo are compile-time-owned modules represented by a
  closed rustX engine in semantic source order `Time -> Background -> Todo`.
  There is no provider registration API, dynamic plugin boundary, provider
  listing, or lexical ordering contract. The engine validates the code-owned
  typed mapping `Time <-> Temporal`, `Background <-> BackgroundExecution`, and
  `Todo <-> Todo`.
- Time contributes when no visible typed Time membership exists, or when the
  latest visible Time generation is at least 30 minutes old. The threshold is
  inclusive. It renders only the configured IANA timezone (or deterministic
  UTC) and the frozen instant as `YYYY-MM-DD HH:mm:SS`; it does not parse
  rendered text or use delivery-opportunity-specific timestamps.
- Background captures one immutable snapshot from the authoritative
  `ConversationBackgroundRegistry`, never from historical status text. It
  contributes only when active work exists and either no visible typed
  Background membership exists or at least 8 active model-visible canonical
  non-AgentStatus messages follow the latest visible Background generation.
  Agent Status messages do not advance that distance, and an empty active set
  produces no Background generation. The heuristic is code-owned, not TOML
  configuration.
- Surface visibility, authoritative domain state, and durable emission history
  are distinct inputs. Compaction may retire a visible Time or Background
  generation, making that module eligible immediately on the next existing
  primary step; it never resets Todo suppression. Todo reads only the
  conversation-owned committed `ConversationTodoList` snapshot and performs
  one bounded lookup of its durable latest-emission head. Suppression is not
  inferred from active Surface membership or rendered status text.
- Todo's concrete policy is intentionally small: any committed snapshot with
  at least one non-terminal `Pending` or `InProgress` task is actionable;
  blocked active tasks remain relevant and are marked/count as blocked. An
  empty, completed-only, or deleted-only snapshot contributes nothing. The
  first `InProgress` task is shown as `current`, remaining active tasks retain
  creation order, at most six active tasks are shown in total, each subject and
  active-form is bounded to 256 UTF-8 bytes, and complete-snapshot active,
  blocked, completed, deleted, and omitted counts are included. The stable
  semantic key is `active_actionable`; the fingerprint is a SHA-256 of that
  bounded structured presentation. The latest durable head for
  `(module=Todo, key=active_actionable)` suppresses an identical fingerprint
  while fewer than four later newly committed first requests of logical
  primary model steps have followed the reminder's durable origin; the
  identical fingerprint is eligible again at exactly four later starts. A
  changed fingerprint bypasses that duplicate window at the next eligible
  opportunity. The progress coordinate is the store-owned
  `logical_step_sequence`, not a Surface revision: one successful
  `retry_number == 0` model-turn-start transaction advances it once, while
  request-scoped context, Agent Status (including Time and Background),
  RuntimeToolObservation, compaction, provider-overflow retries, cancellation,
  and failed transactions do not add units. The sequence survives restart and
  compaction. There is no wall-clock polling or generic cooldown framework;
  cooldown expiry only changes eligibility for a step that already exists.
  FreshInbound and PostToolBatch use this same policy.
- Each interested module captures authoritative runtime state once into a
  finite immutable snapshot, then evaluates only that snapshot plus immutable
  configuration. Capture, evaluation, and payload-validation failures are
  isolated to the module and quarantine it for the rest of the current
  attempt; surviving modules continue. Quarantine is not persisted, and a
  fresh attempt creates a new engine and retries the module. These optional
  failures never become `ContextPreparationFailed`, alter provider request
  count, or create a continuation.
- Context failures are classified at the attempt boundary: invalid pending
  fresh-inbound state and projection preparation failures before compaction
  remain `RuntimeError::ContextPreparationFailed`; only an actual proactive
  compaction pipeline failure is `RuntimeError::ContextCompactionFailed`.
- Background applies semantic bounds before rendering: at most 8 active
  executions are retained, and each dynamic tool/progress text field is at
  most 256 UTF-8 bytes; omitted active entries are reported structurally.
  The final Agent Status renderer applies its defensive 4,096 UTF-8-byte cap
  by admitting whole sections in `Time -> Background -> Todo` order, re-rendering
  every retained set and continuing after an omitted section; it never slices
  wrappers or strings.
- Fresh inbound that has not been observed by a successful model invocation
  must remain literal in the projection: compaction may never retire it, and
  planning fails explicitly (`CannotFit`) rather than summarizing the
  unobserved instruction. The admitted Agent Status fact participates in
  normal canonical history, projection, and request token accounting, while
  the current unobserved inbound material remains protected from compaction.
  One admitted primary step samples one clock and captures one authoritative
  Background snapshot. An overflow compact-and-retry reuses its accepted
  status generation, Surface/Ledger-derived context, Skill, extension output,
  provenance, ordering, and ContextGeneration; it does not rescan the Surface,
  recapture authoritative state, resample the clock, rerun contributors, or
  append duplicate context facts.
- `ContextWindowExceeded` is a rejected provider request, not proof that the
  model observed fresh inbound. Overflow compaction therefore receives the
  still-pending `FreshInboundTurn` constraint while reusing the accepted
  context generation. The retry cannot solve fresh-inbound protection by
  rerunning assembly, and cannot solve generation reuse by dropping the
  constraint.
- Neither the 30-minute Time threshold, the 8-message Background threshold,
  nor the Todo four-primary-start progress reminder threshold schedules, wakes,
  creates, or prolongs a model turn. They only affect eligibility or
  contribution when an already-existing opportunity reaches this preparation
  boundary.
- The context path is mandatory: every normal `AgentExecution` carries a
  `ContextRuntime`; there is no no-context execution mode. Agent Status is
  optional enrichment inside that path.

### Issue #55 request boundary

- ContextContributor receives only the finite immutable
  ContributorInputSnapshot. It cannot mutate history, allocate MessageIds,
  choose UserSource, claim a native lane, register a provider, admit a
  request, or dispatch an adapter.
- ContextContributor is an awaited boxed-future boundary and
  `ContextAssembly::assemble` is async. All bounded contributor work settles
  before the final generic admission cancellation observation; the finite
  input contract is unchanged and no mutable runtime handle is exposed.
- UserContextLane and SystemSectionLane are finite rustX-owned contracts;
  there is no arbitrary numeric priority. Native-reserved single-owner
  slots reject a second owner. Multi-extension entries sort by stable
  canonical CertifiedExtensionIdentity, independent of registration,
  discovery, address, or package generation.
- The one cancellation-vs-start linearization point of every model turn is
  `AgentCancellation::arbitrate_model_turn_start`: the attempt's start gate
  is held across the cancellation check and the fused
  `ConversationStore::commit_model_turn_start` transaction (canonical
  request-scoped User context appends + `RequestSnapshot` containing the
  frozen Effective System Prompt + `ModelRequestStarted` + sequence binding).
  When the prepared context contains Agent Status, that same transaction also
  commits the exact canonical status message, its canonical-message-bound
  `ContextContributionEmitted` fact(s), and the materialized latest-emission head(s).
  The typed commit receipt contains `ModelRequestStarted` followed by every
  newly committed `ContextContributionEmitted` fact in durable sequence order. An
  idempotent replay returns the historical facts as a verification but does
  not republish them through the live observer.
  The head is a bounded projection of durable emission facts, not an
  independently writable Todo authority.
  Accepted system sections are transient assembly values; they are not
  independently persisted. Cancellation that linearizes first commits nothing: no dynamic
  context, no Surface advancement, no RequestSnapshot, no start fact, and
  no provider request. Once the start commit linearizes first, the request
  is durably started; a later cancellation is post-start, settles the
  started request, and can never be reclassified as never-started. A
  start-commit failure rolls the whole transaction back, so canonical
  request-scoped User context can never become canonical without its request
  starting.
- A successful start commit publishes the canonical Agent Status message
  through `observe_committed` before publishing its structured `observe_status`
  projection. The structured projection carries the exact committed
  `status_message_id` and mirrors the internal opportunity set. Its
  `opportunities.fresh_inbound` member is optional and, when present, carries
  the inbound `target_message_id`; its `post_tool_batch` member is optional
  and carries only the fact that one complete batch made this existing step
  eligible. FreshInbound and PostToolBatch therefore publish one observation,
  never two. Cancellation winning before start publishes neither.
- A settled tool batch by itself is not a durable answer obligation. Under the
  current external-side-effect recovery contract, the earlier
  `ToolExecutionStarted` evidence makes a dead attempt unsafe to replay, even
  when its canonical ToolResult batch is complete; recovery terminalizes that
  attempt with `PendingInboundOnly` and never creates a replacement model step
  to consume the dead `PostToolBatch` marker. An adopted FreshInbound turn has
  its separate durable answer obligation and follows the ordinary recovery
  contract; the process-local PostToolBatch marker is never reconstructed.
- Runtime Client carries structured PostToolBatch/Todo context independently of
  typed projection heads and historical details. Trusted cumulative file metadata
  belongs to immutable checkpoints; canonical inbound has no summary kind. Only
  the current generated protocol version is supported.
- `ModelRequest.effective_system_prompt` is the sole System authority. It is
  rustX-rendered from ordered native/extension sections; canonical history
  has no System role. Every primary Root and child Agent request starts with
  the built-in rustX coding-assistant guidance in `CoreRuntimeIdentity`.
  Agent and project instructions extend that baseline in their own lanes;
  omitting either cannot remove it. Execution, manual compaction budgeting
  and configuration comparison use the same static System input. Auxiliary
  summary requests remain isolated from primary System guidance.
  Frozen project instructions occupy the
  `WorkspaceInstructions` lane and the active Skill catalog is one
  request-time `NativeCapabilityGuidance` section rendered from the attempt's
  immutable `CapabilitySnapshot`; it is absent when no model-visible Skills
  exist. The rendered string is frozen by value in RequestSnapshot; native
  sections cannot be shadowed and an extension cannot replace the entire
  prompt.
- Chat and Trajectory project System changes from native request summaries,
  including the independent prompt and complete Tool-catalog states. They do
  not compare current settings or infer a predecessor from adjacent loaded rows.
  Chat disclosures belong to the exact native Attempt/publication; the first
  request's prompt precedes its native first input when that input is retained. Tool changes name
  additions, removals and definition edits. Expanded prompts and catalog diffs
  read complete immutable fields at the selected source's read cut, preserving
  Root, child activation and historical Conversation ownership. A predecessor
  outside the reading window is resolved by its native recorded identity through
  bounded Trace pages. Missing or partial evidence never produces a fabricated
  initial prompt, empty catalog or complete diff.
- The Skill catalog is never a canonical User message, `UserSource::Runtime`,
  `ContextKind`, Ledger fact, or Surface identity. It contains routing
  metadata only; full `SKILL.md` content enters the conversation only as the
  result of an explicit native Read.
  Compaction operates on canonical facts and cannot remove Skill catalog
  visibility.
- RequestSnapshot contains RequestIdentity, SurfaceRevision, the exact
  ordered System Sections and effective_system_prompt, runtime-resource and
  capability revisions, ModelInvocationConfig, context window, reasoning
  values, exact tool definitions, ContextGeneration, and opaque continuation
  state. It references only the exact historical Surface revision; all
  request-time derived values that are not durably addressable are values. If
  the step consumed carryover, the snapshot also freezes its source
  `PublicationStreamId`, request-only rendered representation when admitted,
  and `RequestOnlyInsertionAnchor`; reconstruction uses those frozen fields
  only and never consults current pending state or audit state.
- RequestSnapshot::reconstruct resolves that historical Surface and combines
  it with the frozen fields. The Agent Loop compares the reconstructed
  provider-neutral ModelRequest structurally with the actual request before
  adapter translation. Current configuration, Skills, contributors,
  filesystem state, and runtime status are never consulted.
- During `AgentExecution`, the current request snapshot is transient hot
  state, while `ConversationStore::commit_model_turn_start` is the durable
  authority. `RequestHistory` is a read handle over durable snapshots, not a
  long-lived `Vec<RequestSnapshot>`. Lookup by RequestId reconstructs from
  the retained snapshot and exact SurfaceRevision on demand; page reads are
  bounded, cursor-based, and fallible. No transcript or second history
  authority is created.

M8's bounded-working-set invariant covers Event Journal facts as well:
`AgentExecution` has no complete event vector, and `AgentExecutionResult`
has no attempt trace or Request Snapshot collection. A committed event is
published to the live observer only after durable append and is then released
from hot execution state. Complete request and event history remains
inspectable through keyed reads and bounded `ConversationStore` pages.

## Typed lifecycle interception (Issue #56)

Durable hooks (#632) run only for admitted native operations. A queued edit
must qualify for the native text mutation before its hook can be reserved.
The caller's edit ID deduplicates the gate. The expected pending revision
fences the separate mutation. A successful gate is consumed in the same
transaction as the accepted edit.

Core invariant:

> An extension receives only the authority required by its lifecycle phase.
> No lifecycle extension can mutate arbitrary Agent Loop state, the Message
> Ledger, the Conversation Surface, canonical message commit, tool identity
> or arguments, cancellation ownership, provider dispatch/retry, or terminal
> state.

### Configuration

- Every `AgentExecution` carries exactly one required immutable
  `AttemptLifecycle`. `AttemptLifecycle::inert()` is the identity
  configuration (always enter, never defer context). No code path branches on
  whether a seam is attached, so attaching one cannot change ordering,
  cancellation, or settlement semantics.
- The pre-step phase has exactly one owner per attempt: one `PreStepPolicy`.
- The tool-result phase **binds** observers to a `DeferredContextProducer`, at
  most one per semantic owner; a duplicate binding is rejected. There is no
  hook registry, policy chain, middleware chain, around-dispatch wrapper, or
  priority number, and therefore no registration-order, address-order, or
  map-iteration-order semantics anywhere in the seam: observers are invoked and
  ordered by logical producer only.
- **Binding is not admission.** `ContextAssembly::register_extension` is the
  single semantic identity/provenance/attestation authority. The lifecycle
  seam exposes exactly two binders — `with_native_tool_result_observer` and
  `with_extension_tool_result_observer` — and no public generic binder over an
  arbitrary contributor identity, so it cannot read or act as a second
  extension registry. A `CertifiedExtensionIdentity` passed to the extension
  binder is a reference, not a credential.
- The existing `AgentExecutionObserver` remains a read-only projection
  observer of committed facts. It is never a policy owner, a tool-result
  decision owner, a deferred-context producer, or a cancellation owner.

### PreStepPolicy

- The policy observes the **final** immutable `AcceptedContext` — the exact
  batch that would otherwise be admitted, including native Agent Status, the
  native Skill system section, certified-extension proposals, and deferred
  context from every producer — plus attempt/conversation identity, the
  turn, and the pre-start `SurfaceRevision`. It returns `Enter` or
  `Reject { reason }` and nothing else; it cannot rewrite, extend, or replace
  the batch.
- There is exactly one model-visible dynamic-context admission path. No
  contributor and no observer may commit context around this evaluation.
- The evaluation happens after `ContextAssembly::assemble` and before the
  cancellation-vs-start arbitration, which remains the one model-turn
  linearization point; staging in between has no durable effect. Therefore
  a rejection proves: no proposed dynamic context committed, no Surface
  revision caused by those proposals, no `RequestSnapshot`, and no provider
  request.
- `Reject` settles as `AttemptFailed(Runtime(PreStepRejected { reason }))`; a
  policy failure settles as
  `AttemptFailed(Runtime(PreStepPolicyFailed { message }))`. Neither admits
  partial context.
- The policy owns no cancellation signal. Cancellation observed while a
  bounded evaluation is pending lets the evaluation settle; the start
  arbitration then owns the decision — the same settlement rule Issue #55
  defines for a pending contributor future. A policy can never convert
  cancellation into success, restart a turn, trigger a provider retry, or
  force continuation.
- An overflow compact-and-retry is not a new model-step admission: it reuses
  the staged `ContextGeneration` and never re-enters assembly, so the
  policy is evaluated exactly once per primary step. The retry passes
  through the same start arbitration with an empty staged context; the
  compaction between overflow and retry is an independent durable commit
  whose candidates are evaluated through the same `TokenEstimator` over the
  exact hypothetical post-compaction request — typed checkpoint/Tail plus the
  staged request-scoped context overlay
  (`CompactionConstraints::staged_request_context`) — never as a scalar
  token delta.

### ToolResultObserver

- The observation pass runs **after** the owning tool batch reaches
  structural settlement — the atomic `commit_tool_result_batch` of every
  sibling — and before `tools_finished()` and the safe-boundary mailbox drain.
  Observer failure therefore cannot split a batch or prevent a committed
  Assistant tool-call message from receiving its complete canonical result
  batch.
- The observation carries only immutable facts: attempt/conversation
  identity, turn, canonical batch position, canonical `ToolCallId`,
  registry-resolved `ToolId`, typed `ToolOrigin`, the finalized
  `ToolExecutionResult` exactly as committed, and an `ObservedToolInvocation`.
- `ObservedToolInvocation` carries the registry-resolved `ToolId`, the typed
  `ToolOrigin`, the resolved `ToolInvocationMode`, and the **validated
  business arguments** — the stripped value preflight checked against the
  canonical schema. Reserved `__rustx_*` invocation metadata is already
  removed and no raw provider payload is exposed. It exists so a consumer can
  name the fact a result under-determines (which file the native Read
  capability touched) without re-reading history, parsing Assistant messages,
  or keeping a duplicate invocation index.
- `ObservedToolInvocation` is absent exactly when preflight rejected the call
  before invocation resolution: no invocation was ever validated, so none is
  exposed. `ToolId` and `ToolOrigin` still identify the refused capability.
- The invocation facts carry no authority. They are a read-only borrow held
  after the result is already canonical, with no interior mutability and no
  execution handle, so an observer cannot re-run, rewrite, or replay the
  invocation.
- The model-facing tool **name** is not part of the observation. Capability
  recognition uses `ToolId` + `ToolOrigin` only, so an MCP tool (a managed
  Python package's tool
  included) whose public name is `read` can never be classified as the native
  rustX
  Read capability. Both `PreflightOutcome` variants carry the
  registry-resolved `ToolId` and `ToolOrigin` from the same resolved
  `ToolDefinition`, so no second stored identity can disagree with the
  registry.
- `ToolInvocationMode::Background` reports an accepted background dispatch,
  never completion of the detached work.
- An observer may return zero or more bounded `UserMessageProposal` values and
  nothing else. It returns *content*, never *semantics*: it cannot choose a
  `UserSource`, a `ContextKind`, a semantic lane, or a contributor identity.
  It cannot mutate a finalized result, reject or undo it, create a second
  `ToolMessage`, mutate `ToolCall` id/arguments, dispatch another tool, start
  a hidden model request, own cancellation, change the terminal outcome, or
  touch the Ledger/Surface.
- The observer seam produces **User context only**. It cannot contribute an
  Effective System Prompt section on the following turn; system sections stay
  owned by the request-time `ContextContributor` path. The restriction is the
  return type, so a deferred system section is unrepresentable rather than
  rejected at runtime.
- Every observer return value is validated at the **observer transaction
  boundary**, before any proposal is staged: the proposal count against the
  established `MAX_PROPOSALS_PER_CONTRIBUTOR` bound, the running total against
  `MAX_DEFERRED_CONTEXT_PROPOSALS` (counting what the attempt already staged),
  and every proposal body against the same bounded content contract Context
  Assembly applies. The deferred path reuses the established context proposal
  limit; there is no separate deferred-only per-observation constant. An
  observer can therefore never append an unbounded proposal set to the attempt
  buffer for a later step to reject. A violation settles as
  `AttemptFailed(Runtime(DeferredContextRejected { message }))`.
- **Cancellation precedence.** Cancellation ownership stays with the Agent
  Loop. Observable cancellation is checked before each observer starts and
  again once it settles, before its return value is consumed. An in-flight
  bounded observation is allowed to settle rather than being dropped, but once
  cancellation is observable: no later observer starts, every pass-local
  proposal (including an earlier observer's) is discarded, and neither the
  observer's success nor its failure can decide the terminal outcome — an
  observer that errors during an already-cancelled attempt settles
  `AttemptCancelled`, never `ToolResultObservationFailed`.
- Observer failure settles as
  `AttemptFailed(Runtime(ToolResultObservationFailed { message }))`. The
  finalized results stay canonical and unchanged, no second result appears,
  the batch is never partial, no provider request begins afterwards, and the
  attempt commits exactly one terminal event, last, when the required Event
  Journal append succeeds; an append failure remains an explicit durable
  failure with no fabricated event.
- The pass is one transaction. Any failure — a failing observer, a bound
  violation, or invalid content — discards every proposal of the pass,
  including proposals earlier observations of the same pass already produced,
  and clears the attempt's deferred buffer. No partial deferred state
  survives a failed observation pass.

### Deferred context: timing is not ownership

The load-bearing split of this seam:

| Questionnaire | typed submission or explicit decline | Runtime Client / TUI |
| --- | --- | --- |
| *When* does a proposal become eligible? | after its owning tool batch reaches structural settlement, at the next primary step | Agent Loop |
| *Who* owns the fact it states? | the trusted identity its observer was registered under | Context Assembly |

- "Post-tool" is a **lifecycle timing** property. It never determines a
  `UserSource`, a `ContextKind`, a semantic lane, or a contributor identity.
  There is no rule converting post-tool proposals into native runtime
  context.
- Each staged proposal carries the `DeferredContextProducer` the Agent Loop
  stamped from its observer's **binding** — never from anything the observer
  returned. Context Assembly first resolves that reference to an authoritative
  registration, then derives lane, provenance, and semantic family from the
  resolved identity alone, through the same table it applies to that owner's
  request-time proposals:
  - `Native { identity: RuntimeToolObservation }` → the native-reserved
    `UserContextLane::RuntimeToolObservation` (immediately after
    `ClaimedInbound` and before `ExtensionEnvironment` and `AgentStatus`),
    `UserSource::Runtime`,
    `InboundKind::Context(ContextKind::RuntimeToolObservation)`. rustX owns
    this owner, so it needs no registration and carries no attestation;
  - `CertifiedExtension { identity }` → the matching **registered** extension:
    `UserContextLane::ExtensionEnvironment`,
    `UserSource::Extension { contributor: key }`,
    `InboundKind::Context(ContextKind::ExtensionEnvironment)`, and **that
    registration's own** `ContributorGeneration` including its attestation.
  An extension cannot claim the native-reserved logical key or lane, and an
  extension's deferred fact is never attributed to the native observation
  owner in the accepted `ContextGeneration`.
- A deferred producer naming an extension the attempt's Context Assembly never
  registered fails the assembly with
  `ContextAssemblyError::UnregisteredContributor` before admission: no lane,
  no `UserSource::Extension`, no synthesized generation, and no partially
  admitted batch. Naming an extension never makes an observer one.
- Registration, not request-time output, is what makes an extension. A
  certified extension that produces deferred context and nothing else still
  resolves to its authoritative registered generation.
- The deferred buffer is Agent-Loop-owned and transient. It is not canonical
  history, not a second transcript, not a second context ledger, and not a
  second Surface. A proposal becomes a conversation fact only after the
  normal Context Assembly, the pre-step policy, and the admission boundary
  accept it, so a later rejection or cancellation prevents it from ever
  becoming canonical.
- The buffer is filled after structural settlement and drained by the very
  next primary step's assembly, so it never accumulates across turns. It is
  bounded twice: at the observer transaction boundary, and again by
  `MAX_DEFERRED_CONTEXT_PROPOSALS` in assembly, which never trusts its input.
- Canonical deferred order is `(canonical ToolCall batch position, producer
  identity, proposal FIFO)`. Physical completion timing never appears in the
  key: the observation pass walks the preallocated call-order vector after
  the whole batch settled, invoking registered observers in logical identity
  order. Registration order is not observable.
- Inside one `(lane, contributor)` bucket a deferred fact precedes the same
  owner's request-time fact, because it describes the batch that precedes the
  step. Beyond that, ordering is the one documented total lane order, never
  incidental `Vec` concatenation or map iteration.
- For `Assistant(A, B)` canonical history is always
  `Assistant(A, B)`, `ToolResult A`, `ToolResult B`, and only afterwards any
  admitted deferred context — even when B physically completes first.
  Deferred context never interleaves between sibling results.
- A deferred proposal is a `UserMessageProposal`, laned by the same owner
  table as a contributor's User proposal. An observer cannot contribute to the
  Effective System Prompt, replace the system prompt, or create Tool or
  Assistant messages.
- Because accepted deferred context is an ordinary canonical fact before the
  corresponding snapshot is frozen, the Issue #55 reconstruction invariant is
  unchanged: no historical request reruns a policy or an observer, and none
  consults the current lifecycle configuration.

### Seams intentionally absent

Tool-execution wrappers/middleware chains, post-tool result replacement or
retroactive blocking, pre-tool argument or identity rewriting, question/form
frameworks, generalized permission/risk policy, subagent lifecycle
observation (Issue #60), and `TurnStoppingPolicy`/forced continuation are
**absent by decision**, not TODO compatibility hooks. Native Approval plus the
bounded Questionnaire/`ask_user` seam is now the concrete Issue #100 capability; it
does not imply any of those broader frameworks.

## Conversation runtime coordinator (Issue #61)

Issue #61 extracted the conversation runtime coordinator
(`src/runtime/conversation_runtime.rs`) from the Runtime Client boundary.
The frozen invariants:

- **Conversation execution exists independently of any Runtime Client
  attachment or projection.** The conversation runtime coordinator owns
  the semantic conversation/session state: session model authority,
  between-attempt bounded `ConversationState`, durable-store handle/
  `RequestHistory`, attempt-id
  allocation, the current-attempt slot, attempt admission, the mailbox
  wake/admission relationship, the shared lifecycle/drain authority, and
  settlement handoff through quiescence.
  A conversation with zero Runtime Client attachments runs the exact same
  `AgentExecution`, Context Assembly, `ConversationToolRuntime`,
  `CapabilityCoordinator`, and provider/model path as an interactive
  runtime. Headless composition is the same coordinator — never a fake
  client host and never a second execution implementation.
- **Production composition is layered: one shared semantic assembly, three
  final paths.** `LocalConversationCore` (in
  `src/local_runtime/composition.rs`) is the single assembly of the model
  catalog/session/tool/capability/context pieces and constructs the
  `ConversationRuntime` **inactive**. The interactive path
  (`LocalConversationRuntime::compose`) binds the Runtime Client host over
  the inert core and then activates; the subagent-child path binds the same
  host, adds a bounded parent-observation subscriber, and activates; the
  headless path (`HeadlessConversationRuntime::compose`) activates the same
  core with no Runtime Client host ever constructed. All three production
  paths return already-active handles, all activate through the one
  `ConversationRuntime::activate` boundary, and none duplicates the semantic
  assembly.
- **The semantic runtime does not depend on Runtime Client vocabulary.**
  The conversation runtime publishes a runtime-owned semantic
  observation contract (`ConversationObservation` in
  `src/runtime/observation.rs`) whose variants carry runtime-owned source
  types only: `RuntimeEvent`, `InboundItem`, `InboundBatch`,
  `BackgroundExecutionSnapshot`, the authoritative `CapabilitySnapshot`,
  the frozen `AttemptModelView`, and so on. The Runtime Client projection
  owns the translation into `RuntimeClientEvent` /
  `RuntimeClientSnapshot` / capability views; the runtime never imports,
  stores, or returns a Runtime Client projection or snapshot type, and
  `RequestHistory` lives in `src/runtime/request_history.rs` as
  runtime-owned semantic state. A subagent child reuses this same
  contract: the child-side projector of the Issue #178 observation plane
  folds its own `ConversationObservation` stream into the live
  `SubagentObservation` it forwards to the parent.
- **There is exactly one production owner of next-attempt admission.** Any
  producer may publish ordinary inbound work through the conversation
  inbound boundary, but only the coordinator admits the next
  `AgentExecution`: the mailbox's shared wake handle notifies the
  coordinator's admission worker on every enqueue, and `admit_next_attempt`
  performs the admission under the one coordinator lock. No producer —
  human submit through the Runtime Client, runtime/agent inbound,
  background completion, future subagent/fleet/external producers —
  constructs or starts an `AgentExecution` itself.
- **Idle asynchronous inbound wakes the runtime itself.** An enqueue while
  the runtime is idle notifies the admission worker through the mailbox's
  own wake handle; no client request, submit, or later host-lock drain is
  required for the next attempt to be admitted exactly once. The
  admission worker is guaranteed to exist for an activated runtime:
  `ConversationRuntime::new` rejects construction outside a Tokio
  execution runtime with the typed
  `ConversationRuntimeError::NoExecutionRuntime` error, so
  `ConversationRuntime::activate` can always spawn it, and native/headless
  producers never depend on a client call for activation.
- **The conversation has one authoritative lifecycle.**
  `ConversationRuntime::new` constructs the runtime **inactive** and
  `ConversationRuntime::activate` performs the single `Inactive -> Running`
  transition of the one shared
  `ConversationLifecycle` token, composed by the runtime and shared with
  every runtime-owned semantic boundary. An inactive runtime is inert and
  this is **structural, not conventional**: once a `ConversationRuntime`
  owns its semantic subsystems, the inactive phase admits no
  conversation-semantic mutation. Composition-only capability candidate
  preparation is counted separately and cannot publish a live revision:

  - the mailbox refuses `enqueue` with `MailboxError::ConversationInactive`
    and `submit_inbound` fails with `InboundAdmissionError::Inactive`;
  - `model_set` fails with the typed `ModelUpdateError::Inactive` and
    consumes nothing (construction-time model configuration belongs in the
    `SessionModelState` supplied to `ConversationRuntime::new`);
  - `shutdown` fails with the typed `ShutdownError::Inactive` and consumes
    nothing — an inert conversation has no runtime lifecycle to end;
  - the background registry refuses `commit_dispatch` with the typed
    `BackgroundDispatchError::ConversationInactive` while its mailbox is
    runtime-owned inactive: a new background ownership commit cannot begin
    before activation, and the prepared dispatch rolls back completely;
  - the capability coordinator refuses a runtime-owned ordinary `commit` with
    `CapabilityCommitError::RuntimePublicationRequired` before and after
    activation; the startup commit performed *before* the conversation
    runtime is constructed remains allowed. Live publication uses the
    native configuration coordinator.

  Capability candidate preparation is the one composition/readiness
  exception: it may run while inactive, but its counted owner prevents an
  activation/drain race from escaping quiescence, and it cannot activate a
  revision until a later live commit observes `Running`.

  The lifecycle has one `AcqRel/Acquire` state authority plus a short
  shared commit boundary. The mailbox stores no lifecycle state (runtime
  ownership is the lifecycle handle itself), the capability coordinator
  stores no independent lifecycle flag (the handle is attached at its
  claim), the coordinator keeps no copy, and the background registry reads
  the same gate through its mailbox. Activation, drain, background
  ownership, and capability revision commits therefore have one total order
  at their concrete boundaries. Every gate observes exactly the same
  decision: an operation that observes `Inactive` linearizes before
  activation and is refused, one that observes `Running` linearizes after
  activation and follows normal subsystem rules, and `Draining` closes new
  semantic admission while retaining only required settlement. No
  subsystem-specific intermediate activation state exists, so background and
  capability commits can never disagree about whether the conversation
  admits new work. `admit_next_attempt` returns without admitting, no
  admission worker exists before activation, and an inactive runtime
  therefore publishes no `ConversationObservation` at all.
  The one terminal exception is an authoritative MCP physical-settlement
  failure replayed or published before activation. It is not healthy semantic
  work: one coordinator critical section publishes the persistent failure
  evidence, explicitly transitions `Inactive -> Draining`, and
  starts the normal drain supervisor for final reporting. `activate()`
  then observes `Draining` (or the persistent failure latch) and
  cannot open ordinary admission.
- **Runtime drain is a stronger contract than cancellation.** The one public
  `ConversationRuntime::shutdown()` operation linearizes `Running -> Draining`
  under the coordinator lock shared with inbound acceptance and attempt
  admission. It is idempotent and completes only at `Quiescent`: the current
  Agent Execution and its started provider request/foreground tools settle,
  conversation-owned background executions reach terminal state after their
  exactly-once terminal Pending Inbound publication, counted capability and
  environment preparation/commits return, retained MCP stdio runtimes close
  through their physical settlement contract, the admission worker exits, and
  owned process terminality is proven by the existing process contract.
  `Draining` refuses new semantic admission but permits required settlement
  writes; `Quiescent` refuses stale callbacks. An unproven runtime-owned
  process settlement is an explicit shutdown failure and does not publish
  `Quiescent`. A Pending Inbound item accepted before drain keeps its original
  identity, sequence, and provenance at quiescence; it is not adopted into a
  new shutdown-time attempt. Client detach and transport loss are projection
  lifetime changes, never this semantic drain. Cancellation requested,
  operation settled, and quiescent are never interchangeable.
- **A settlement failure is evidence, never permission to stop
  supervising.** A failure in one runtime-owned participant — an exhausted
  background terminal-publication budget, an MCP runtime whose close cannot
  prove physical settlement, a degraded durable authority — never releases
  the supervisor from another participant that can still produce an external
  effect or call back into the conversation. Drain closes admission, requests
  cancellation/closure of every concrete owner, and then supervises **each**
  owner to its own native terminal boundary before it decides anything.
  Failures are collected in deterministic identity order and reported
  together as one bounded diagnostic. Every wait has a native boundary that
  cannot be starved: a background record either settles terminally or
  explicitly abandons its bounded durable publication (neither fact leaves
  any callback authority behind), an MCP runtime's close proves or disproves
  physical settlement, and a counted admission is released only by its
  owner. No drain
  wait is conditioned on a global health flag, so one owner's failure can
  never be mistaken for another owner's settlement. Consequently
  `shutdown().await == Ok(())` means exactly "the lifecycle reached
  `Quiescent`", and `Err(RuntimeOwnedSettlement)` means "admission is closed
  and every settleable owner was supervised to its strongest available
  boundary, but rustX cannot truthfully prove all required
  ownership/physical/durable terminal conditions". An unresolved
  `PublishingTerminal` record stays explicitly non-terminal; it is never
  reinterpreted as success.
- **A settlement fact is published only after the owner's last
  conversation-facing callback.** `publication_abandoned` is the fact runtime
  drain consumes as one background execution's settlement, so it is committed
  only after that runner has exhausted its bounded durable terminal
  publication **and** completed every remaining conversation-facing failure
  callback: the failure report to the owning runtime commits first, the
  abandoned fact second, and waiters are notified last. Once the abandoned
  fact is observable, the execution owns no remaining callback authority —
  no failure-sink callback, no registry observer callback, no Pending Inbound
  attempt, no durability-health mutation, no progress callback, no terminal
  retry, and no semantic registry mutation can follow it. The whole
  continuation is held inside one counted settlement admission, because a
  *failed* drain leaves the lifecycle `Draining` — where settlement callbacks
  are intentionally still legal — and therefore cannot rely on admission
  refusal the way `mark_quiescent` can. The boundary is logical callback
  settlement, not the runner task's syntactic return. Consequently a cached
  `DrainCompletion` result — `Ok` or `Err` — can never precede a later
  conversation callback from the work it supervised.
- **Waiter lifetime is not ownership lifetime.** The future that awaits an
  operation is never treated as that operation's owner. Once a
  conversation-owned preparation has created a real physical owner — an MCP
  stdio process spawned before its handshake completes — cancelling or
  dropping the caller must not remove that owner from the quiescence proof.
  The MCP connection owner is therefore a task of its own that holds the
  counted lifecycle admission and an ownership cancellation signal, and it
  releases the admission only after it has either **transferred** the
  connection into the coordinator's retained `mcp_runtimes` or **driven** its
  spawned process to the same physical settlement proof normal drain uses.
  Runtime drain cancels those owners; it never drops their futures. `Drop`
  requesting a shutdown is a cancellation signal, never proof of settlement.
- **The current-attempt slot and the attempt task are distinct ownership
  facts.** Clearing the current-attempt slot hands the conversation state
  back to the coordinator; it does not end the attempt task, which still owes
  the coordinator its final admission callback. The attempt task therefore
  holds its own counted lifecycle admission from the publication that fills
  the slot until the task body has fully returned, so quiescence covers the
  task's callback authority and not merely the slot. A late callback from a
  settled attempt is refused by the lifecycle gate *and* is inside the
  quiescence proof.
- **A cancellation cause is read from an authority, never copied at start
  time.** A tool execution context carries a cancellation *view*: the runtime
  cancellation signal plus a live read of the owner's absorbing first-winner
  cause. Foreground executions view their attempt's `AgentCancellation`;
  background executions view their conversation background registry record.
  Both stores are absorbing — the first cancellation request that wins owns
  the cause and no later request can relabel it — and there is exactly one
  store per owned execution. An executor that started before the
  cancellation race therefore reports the cause that actually won it (for
  example `RuntimeShutdown` when runtime drain won), not the owner's
  pre-cancellation default.
- **Binding a Runtime Client host is a pre-activation composition
  decision.** A `RuntimeClientHost` binds while its runtime is inactive;
  a bind after activation is refused with the typed
  `HostConstructionError::RuntimeAlreadyActivated` (from
  `RuntimeBootstrapError::RuntimeAlreadyActivated`, checked under the same
  coordinator lock `activate` takes for its lifecycle transition, so the
  two can never interleave ambiguously). rustX makes **no** promise that a
  first host installed after semantic execution began would reconstruct
  the read state a continuously attached client would have — that
  speculative contract is deliberately not supported. A headless runtime
  (Issue #60 subagents, every zero-client regression) never constructs a
  host at all. Runtime Client **attachments** remain fully dynamic after
  activation: host
  binding lifetime and attachment lifetime are different axes.
- **Admission linearization is one coordinator-owned point.** The idle
  observation, the shutdown/admission-gate observation, the finite
  watermark-bounded mailbox drain, the canonical-history commits, the
  attempt-id allocation, the model snapshot freeze, and the
  current-attempt publication share the one coordinator lock. A
  conversation therefore has at most one active `AgentExecution`, one
  finite inbound batch is admitted exactly once (either consumed by the
  active attempt at its safe boundary, or used to create the next attempt
  after settlement — never both), and an enqueue during an active attempt
  can never create a second `AgentExecution`.
- **Model configuration freezes at the admission boundary.** A session
  model update that linearizes before admission is observed by the
  admitted attempt; one that linearizes after admission affects only
  future attempts. Both share the one coordinator lock, so there is no
  third possibility and no timing assumption.
- **Capability authority is unchanged.** The capability coordinator
  remains the capability authority; the coordinator acquires the attempt
  lease at admission, the lease pins its revision for the attempt's
  lifetime, and a capability commit during an active attempt is rejected
  (`Busy`) by the coordinator itself. The Runtime Client projection only
  observes capability facts.
- **`AgentExecution` still owns attempt execution and terminal
  settlement.** The coordinator keeps the current-attempt cancellation
  control handle and verifies attempt identity before cancelling, but it
  implements no second cancellation state machine, never decides a
  terminal outcome, and never fabricates a cancellation settlement.
  Attempt cancellation semantics and canonical turn settlement remain
  `AgentExecution`'s.
- **A conversation runtime identity is bound to at most one
  `ConversationRuntime` for its lifetime.** The coordinator binding is
  claimed once at coordinator construction on the tool runtime and the
  capability coordinator; a second coordinator over any clone of the same
  identity is rejected with a typed already-bound error and has no
  semantic side effect. The Runtime Client binding (one host per
  coordinator) is a second, independent claim taken by host construction.
- **A `ConversationRuntime` is constructed only over a pristine
  tool-runtime background plane.** The `ConversationToolRuntime ->
  ConversationRuntime` ownership transfer is one synchronization
  contract, not three independent steps: under the background registry
  lock — the same boundary the dispatch ownership commit linearizes at —
  it requires no prepared dispatch and no committed record, claims the
  one-time coordinator binding, and binds the canonical mailbox
  runtime-owned with a fresh `Inactive` shared lifecycle, all at one
  point. Either a standalone background
  commit wins that section first (construction fails typed with
  `ConversationRuntimeError::ToolRuntimeNotQuiescent` and consumes
  nothing — no coordinator claim, no capability claim, the mailbox stays
  standalone, and the staged/committed work keeps its standalone
  semantics), or the transfer wins first and every later background
  commit fails `BackgroundDispatchError::ConversationInactive`. There is
  no adoption protocol: committed or staged background work is rejected,
  never inherited. Construction is transactional: if the capability claim
  fails after the transfer, the mailbox is unbound and the coordinator
  claim released, restoring the exact previous standalone state, so a
  fresh construction of the same identity may be attempted once the
  background plane is pristine again.

  The ownership transfer (`standalone -> runtime-owned/inactive`) and
  activation (`Inactive -> Running`) are **two distinct commit points**: the
  transfer establishes runtime ownership plus the `Inactive` lifecycle
  relationship under the registry lock, and
  `ConversationRuntime::activate` later performs the one lifecycle
  transition. Nothing in the transfer can skip or reorder the two.
- **An inactive runtime cannot receive a background semantic transition
  inherited from before construction.** Because the ownership transfer
  requires a pristine background plane and then refuses dispatch commits
  while the mailbox is bound inactive, the first `Runtime Client` event
  and the first `RuntimeClientCursor` after bootstrap belong to a real
  post-activation transition — cursor 0 stays stable until `activate()`
  is the ownership-transfer invariant, not an assumption about production
  construction order.
- **The adapter bootstrap is one global cut, not four independent ones.**
  `RuntimeClientHost::new` claims the one-time client binding, then
  performs exactly one fallible step —
  `ConversationRuntime::install_observation_bridge`. That handshake runs
  entirely under the one coordinator lock over an inert runtime,
  installing the observation queue and every subsystem seam and capturing
  the seed in this order:

  ```text
  T0  coordinator lock; reject if activated; install the queue;
      capture shutting_down / canonical messages / session model
  T1  background registry: install observer + capture snapshots
  T2  mailbox:             install observer + capture pending
  R   capability:          install observer + capture snapshot   <- the cut
  ```

  > There exists one runtime bootstrap cut `R`. The initial semantic
  > snapshot contains every projected runtime fact committed through `R`.
  > Every projected semantic transition after `R` is delivered exactly
  > once through the live observation stream, in semantic publication
  > order. No transition before `R` is published as a post-`R` event.

  This is proven by synchronization, not asserted. At `R` every captured
  value is still its authority's live value: coordinator facts cannot
  move because every mutator takes the lock held across `[T0, R]`; the
  background plane is pristine by construction — the ownership transfer
  requires no prepared dispatch and no committed record, and the registry
  refuses `commit_dispatch` while its mailbox is bound inactive, so no
  background record exists across `[T0, R]` and none can be created; the
  mailbox refuses `enqueue` while its bound runtime is inactive; the
  capability coordinator refuses a runtime-owned ordinary `commit` before
  activation; and the capability snapshot is captured *at* `R`. Live
  capability publication is only available through the runtime resource
  owner.
  Each authority installs its observer in the same lock section that
  captures its seed, so no transition is both seeded and queued, and none
  is neither. The bootstrap cut `R` **precedes** the activation
  transition: the handshake completes over the inert runtime and the
  shared `ConversationLifecycle` `Inactive -> Running` CAS happens
  afterwards. Because the runtime remains semantically inert from `R`
  until that transition — mailbox, background, capability, and
  coordinator mutations are all inactive-gated — no projected semantic
  fact can appear in the interval `[R, activation)`, so the live stream
  carries every observation the runtime ever emits.

  If the bridge step fails, the claim is released and the failure is a
  typed error: a failed host construction never leaves a
  claimed-but-invalid binding.
- **Bootstrap state never fabricates a live event.**
  `RuntimeClientProjection::bootstrap` installs every seeded fact —
  canonical history, session model, capability snapshot, and pending
  inbound — as snapshot state. No seeded
  fact is routed through `RuntimeClientProjection::apply`, so bootstrap
  publishes no `RuntimeClientEvent` and allocates no
  `RuntimeClientCursor`. `{ snapshot, cursor 0 }` is the state at `R`, and
  the first allocated cursor always belongs to a real post-activation
  semantic transition: the background seed is provably empty by the
  ownership-transfer invariant, and every other authority's semantic
  commit is lifecycle-gated until activation.
- **The runtime keeps no mirrored client read model.** The runtime folds
  `ConversationObservation` exactly zero times: `src/runtime/observation.rs`
  owns the vocabulary and the leaf queue, and the Runtime Client
  projection is the one and only fold. There is no runtime-side attempt
  phase, in-flight streaming, foreground-tool, Agent Status, or
  compaction mirror to drift from the projection or to be reset at
  settlement.

## Runtime Client projection (Issue #37)

The Runtime Client boundary (`src/runtime_client`) is the one external
semantic normalization boundary. The frozen invariants:

- **Runtime is the sole semantic authority; Runtime Client state is a
  deterministic external projection.** Internal `RuntimeEvent` is an
  execution-fact vocabulary, never the wire contract; `RuntimeClientEvent`
  and `RuntimeClientSnapshot` are explicit runtime-owned projection types
  with their own versioning, lifecycle, and cursor domain. Every external
  observation is classified PROJECT / FOLD INTO CLIENT STATE ONLY /
  INTERNAL by one mapping owner.
- **Streaming Assistant output reaches a client only as a durably committed
  publication frame** (Issue #108). The projection folds frames into the same
  client streaming vocabulary it always published, but every one of them was
  committed for release before it arrived. A stream that settles without
  canonical acceptance publishes `AssistantPublicationSettled`, whose audit a
  transcript consumer must present as committed-for-release, **noncanonical**
  transcript output containing model **proposals** — never as a Message Ledger
  message and never as Tool Plane invocation facts.
- **The snapshot transcript is a bounded durable read model.** It contains
  the newest page of canonical visible messages, non-canonical publication
  audits, and historical interaction audits. It is resolved from the Ledger,
  publication-audit, and Event Journal owners through `transcript_order`; no
  body is copied into a transcript database or retained as an unbounded
  Runtime Client vector. Surface `messages` remains the current active model
  working set and is not a substitute for transcript history after compaction.
  `transcript_order` identifies each reference by the composite
  `(reference_kind, reference_id)` key, so independent MessageId,
  PublicationStreamId, and EventId domains may reuse an opaque string. The
  same transaction that commits the owning fact allocates its
  `TranscriptCursor` and supplies it to the live observation.
- **`transcript_page_get` uses a separate stable cursor domain.** The snapshot
  bootstrap page is capped at 64 entries. A page request accepts an exclusive
  `before_cursor` and a limit of 1..=256, returns chronological entries and
  an exclusive next-older cursor, and never changes `RuntimeClientCursor`.
  The caller passes the previous response's `next_cursor` unchanged as the
  next request's `before_cursor`; it is the oldest boundary, not the newest
  entry cursor. Page walking is duplicate-free and gap-free; a reattached,
  headless, or cold-reopened client reads the same durable order. The TUI
  merges live and older pages by durable transcript cursor (identity only
  rejects the same fact twice) and shows a transient failure if a page read
  fails.
- **Durable acceptance and canonical adoption separate pending visibility from
  transcript order.** The TUI never adds an optimistic semantic user row. It
  sends input through the Runtime Client, shows accepted pending work only
  after durable acceptance, and places the user message in canonical transcript
  order only once adopted into the Message Ledger. Context-kind User messages,
  including Agent Status and runtime resource observations, are not normal
  transcript items.
- **Historical audit rows are never actionable.** Incomplete and Unaccepted
  publication audits are distinct typed non-canonical Assistant output. Tool
  proposals inside them render as proposed/unaccepted/unexecuted and can
  never produce Tool Plane execution, a ToolResult, or side effects.
  Interaction requested/settled rows are audit evidence only; recovery never
  reconstructs their pending waiters. Configuration adoption produces no transcript
  item, and a RequestSnapshot still reproduces its old System/resource bytes
  after a cold reopen.
- **Client detach never implies semantic cancellation.** Detaching an
  attachment changes only attachment state; the current attempt,
  conversation-owned background executions, mailbox contents, canonical
  conversation history, and capability state are untouched. Detach never
  calls attempt/background cancellation and never drains the mailbox.
- **RuntimeClientCursor is distinct from mailbox and Event Journal
  ordering domains.** It is never an alias of `u64`, never
  `InboundSequence`, never `RuntimeEventEnvelope.sequence`, never a
  future Event Journal sequence. Cursor allocation is committed by
  exactly one linearization owner together with event publication;
  overflow fails explicitly and never wraps.
- **A checkpoint returned at cursor C contains all published Runtime Client
  state through C.** The conversation runtime sends native
  `ConversationObservation` transitions to the existing leaf queue. Its
  projection worker captures a finite publication draft, materializes and
  encodes outside the Projection lock, then installs the complete transition
  and its single cursor under the native publication boundary. Pure reads
  capture the already-published seed and never drain the queue, flush
  publication buffers or drive execution. Checkpoint materialization uses
  that captured cut outside the lock and validates its evidence before
  returning. A queued transition not yet installed at C is published at a
  later cursor; it cannot be partially included in C. The coordinator's
  execution admission boundary remains separate from projection publication.
  Bootstrap and the live stream share the original adapter linearization
  and one Projection owner.
- **A successful resume after C observes every subsequent Runtime Client
  event, otherwise the runtime reports `resync_required`.** Serviceability
  is decided under the same boundary that registers the subscriber, so no
  resume silently jumps and no gap exists. Replay is a bounded projection
  cache; the durable Event Journal and current Surface head remain the
  reconnect/bootstrap authorities, and the client cursor is never durable
  conversation state.
- **The bounded replay ring is the only retained Runtime Client event
  backlog.** A subscription is a consumed cursor into that ring plus an
  edge-triggered, payload-free wakeup; it owns no event storage. Total
  retained memory is bounded by the retention limit regardless of consumer
  speed, a stalled consumer cannot grow memory, and notification never
  blocks the publisher or any authoritative runtime state.
- **A subscriber that falls behind retention is told so explicitly.** It
  never receives a silently non-contiguous stream: cursors delivered to
  one subscription are strictly contiguous, and once the events it still
  needs are evicted, every subsequent poll returns the stable, terminal
  `resync_required` result until the client re-subscribes.
- **Projection failure after an authoritative transition is explicit.**
  Cursor exhaustion stops publication without wrapping and makes every
  read (`checkpoint_get`, `capability_get`, `initialize`, subscribe, and
  subscription polls) fail with `projection_exhausted`; no read hands back
  a model that silently stopped folding transitions.
- **Runtime Client protocol versioning is independent from internal
  RuntimeEvent/Event Journal schema versioning.** Version negotiation is
  explicit at attachment admission; the current protocol is the sole
  supported version, and every superseded version is rejected explicitly.
- **Runtime Client protocol v34 removes global Session focus.** Session summaries
  omit `active`; strict initialization rejects v33 clients. Route-changing results
  require reattachment whenever the returned Session/Conversation differs from
  the installed runtime. Durable publication never shuts that runtime down.
- **Runtime Client protocol v16 introduces the Issue #202 explicit tool
  outcome certainty projection.** The canonical `ToolExecutionStatus`
  replaces `interrupted` with `outcome_unknown` (carrying a bounded
  producer-owned `detail` that is never parsed for semantics), and the
  background terminal state `interrupted` becomes `outcome_unknown`.
  `timed_out` now claims proven terminal settlement, and every terminal
  non-success status carries bounded model-facing feedback through the
  canonical projection. The background lifecycle gains the `timed_out` and
  `outcome_unknown` terminal states, so an unknown outcome is never observed
  as `failed` through the Runtime Client. There is no v15 -> v16 conversion
  and no legacy `interrupted` decoding: a v15 client is rejected explicitly
  at negotiation.
- **Runtime Client protocol v68 retires the Agent workspace object (Issue
  #462).** `RuntimeClientAgent.workspace` is the frozen Session binding path.
  The v13 isolation projection, the v15 retained-workspace resource lifecycle
  and its `subagent_workspace_dispose` request, Workflow Candidate and handoff
  fields, Candidate Review subjects and the `review_invalidated` settlement are
  removed. A v61 client is rejected explicitly at negotiation.
- **Runtime Client protocol v15 introduces the Issue #194 Agent Status
  contextual annotation projection.** The snapshot's latest-only `status` is
  replaced by the bounded window `statuses`; each status opportunity carries
  the durable identity it was established against (`FreshInbound` the inbound
  message, `PostToolBatch` its settled tool batch's `transcript_anchor`); and
  `agent_status_composed` publishes the whole window transition, including the
  `evicted_status_message_id` that admission caused. The retention bound stays
  Runtime Client projection policy and never reaches the wire. v15 carries the
  v13 workspace authority projection unchanged; it does not replace it. There
  is no v13 -> v15 conversion and no legacy `status` decoding: a v13 client is
  rejected explicitly at negotiation.
- **Runtime Client protocol v13 introduces the Issue #187 subagent
  workspace representation.** The workspace projection separates logical
  child project authority (`logical_workspace`) from physical Git worktree
  ownership: `isolation` is a closed `shared`/`git_worktree` tagged
  projection carrying the source repository root, repository-relative
  workspace, physical worktree root, base commit, branch, and parent dirty
  fact, and a retained handoff carries `logical_workspace` and
  `physical_worktree_root` alongside its branch/base/head/dirty facts. v68
  retired this representation.
- **Runtime Client protocol v12 adds the routed interaction projection.** The
  root-facing pending-interaction set carries Approval and Questionnaire
  requests from the primary conversation and live supervised children. Each
  entry is addressed by `InteractionRef` and carries `InteractionSource`
  metadata; the v11 subagent live-activity projection remains a separate
  observation-plane fact. Version 10 added subagent workspace facts and
  preserved handoff metadata; version 9 added `interrupted` to the closed
  `SubagentState` vocabulary. Rust serialization and the maintained TUI
  mirror describe the same states and projections. Runtime Client v48 separately
  projects durable `AgentState` and finite activation `SubagentState`. Superseded versions are
  not decoded compatibly.
- **The semantic layer owns protocol negotiation and attachment
  admission; transports are framing only.** `initialize` is dispatched by
  `RuntimeClientEndpoint` and is by itself sufficient to establish the
  attachment. A normal endpoint establishes the one control attachment;
  an inspection endpoint establishes a read-only attachment. No transport
  implements version negotiation, control/read-only attachment admission,
  `AttachmentId` creation, or
  attachment replacement/rejection semantics, and none requires an
  out-of-band semantic attach operation.
- **One `ConversationToolRuntime` identity is bound to at most one
  `ConversationRuntime` and to at most one `RuntimeClientHost` for its
  lifetime.** The coordinator binding is claimed once at coordinator
  construction, and the client binding once at host construction, both on
  the tool runtime and the capability coordinator; every clone of either
  shares that one binding, so cloning a runtime bundle never yields a
  second bindable identity. A second construction fails with a typed
  already-bound error and has no semantic side effect: the claim is taken
  after every fallible validation and before the single fallible bridge
  step, so no observer is replaced and no mailbox, background, or
  capability state moves. The runtime's bridge handshake installs the
  observation seams (one per authority, under that authority's own lock),
  so a rejected host never touches them and a second host can never unhook
  the first. Observer installation is crate-private, so no external caller
  can replace the Runtime Client observer by another route.
- **The `ConversationToolRuntime` is the one conversation authority at the
  conversation runtime and Runtime Client host boundary.**
  It composes one `ConversationStoreBinding`; the narrow mailbox capability
  and the full `ConversationStore` handle are both derived from that binding,
  so no production configuration can pair independent mailbox and full-store
  authorities.
  `RuntimeConversationConfig` and `RuntimeClientHostConfig` carry no
  conversation id: `ConversationRuntime::new` derives the coordinator's
  conversation identity from `ConversationToolRuntime::conversation_id`,
  and the host derives everything it reports from the coordinator. Every
  conversation-scoped value the runtime publishes or derives — the
  projection's conversation, the `initialized` result, generated inbound
  message ids, generated attempt ids, and the `conversation_id` of every
  `AgentExecutionRequest` it issues — is that one identity. A coordinator
  whose conversation identity disagrees with the runtime it runs is
  therefore unrepresentable rather than rejected by an equality check, so
  an admitted attempt can never fail `AgentExecution::new` with
  `MailboxError::ConversationMismatch` because of configuration. The
  capability coordinator is a separate authoritative identity and is still
  validated explicitly against the tool runtime.
- **Runtime Client host lifetime is not attachment lifetime.** Reconnect
  replaces the attachment on the same host — detach, then a fresh endpoint
  `initialize` with a new `AttachmentId` — and never reconstructs the host.
  The binding is not released when the bound host is dropped: rebinding a
  surviving runtime bundle would require a separate host-lifecycle policy;
  the durable ConversationStore already owns canonical history, pending
  inbound, Surface revisions, requests, and events, but M8 does not broaden
  the one-host binding contract. Host recreation over the same runtime bundle
  is therefore not supported by the current host-lifecycle contract. A new
  `ConversationToolRuntime` identity.
- **Observation edges are non-owning with respect to the conversation
  runtime and the Runtime Client host.** No observer and no worker may
  extend `RuntimeInner`'s or `ClientInner`'s lifetime: the concrete
  observer installed into the mailbox, background registry, and capability
  coordinator holds a weak runtime handle, the admission worker holds a
  weak runtime handle plus the wake gate it waits on, and the projection
  worker holds a weak client handle plus the queue it waits on, never a
  strong handle across an await. When the last semantic owner is released,
  the runtime, the host, and their workers are reclaimed at that release —
  reclamation never depends on process exit. An observer whose upgrade
  fails returns without publishing; that is never an error for the
  authoritative subsystem, which remains authoritative whether or not a
  runtime is observing it, and an observer can neither resurrect nor
  prolong a destroyed runtime. Attachment detach is not runtime or host
  destruction.
- **No authoritative subsystem acquires the coordinator or projection
  lock.** The mailbox, the background registry, and the capability
  coordinator fire their observation seams while holding their own lock;
  each seam only appends an immutable observation to the shared leaf
  synchronization boundary — the runtime performs no fold of its own, so
  no intermediate lock sits between a subsystem and that leaf.
  The admission worker waits on the mailbox's own shared wake handle — a
  leaf signal, never a lock. The lock graph is therefore acyclic by
  construction rather than by a call-order convention, an authoritative
  commit never waits on the coordinator or projection lock, and
  subscriber notification never blocks authoritative runtime state.
- **Exactly one authoritative mutable `ConversationState` owner at a
  time.** The conversation runtime owns it while idle; admission moves it
  into `AgentExecution`, which is the sole authority for the duration of
  the attempt; settlement moves it back in `AgentExecutionResult`.
  `ConversationState` is not Clone, so no second mutable canonical
  authority can be derived from one revision.
  `RuntimeClientSnapshot.messages` is projection only, the runtime keeps
  no derived message mirror of its own, and deterministic regressions
  verify the projection mirror against the authoritative ledger rather
  than coordinating two histories.
- **One control attachment plus read-only subscribers.** The Runtime Client
  protocol admits at most one control attachment per live runtime instance;
  a second control attach fails deterministically without evicting the first.
  Explicitly read-only inspection attachments may coexist with the control
  owner and with one another. Reconnect receives a fresh attachment identity;
  request ids are attachment-scoped; cursor/replay state belongs to the
  runtime observation stream and survives detach.
- **Current-attempt coordination is one coordinator boundary.** The
  current-attempt slot, current-attempt cancellation, and the next admitted
  attempt linearize through the one coordinator lock. The native
  `cancel_active_attempt` selects the current identity and requests its exact
  cancellation while retaining that guard, including existing Goal pause
  handling. The Host never selects from a published snapshot, drains observation
  preparation, or repairs Source unavailability to authorize cancellation.
  Native callers that already own an exact identity retain identity-checked
  cancellation; a stale identity cannot transfer to its successor. Snapshots
  and terminal display events remain separate presentation boundaries.
  The cancellation acceptance response is never
  terminal settlement: the Agent Loop remains the settlement authority,
  and the coordinator holds the exact cancellation trigger the attempt
  task runs against.
- **One accepted contribution freeze per primary step.** Generic preparation
  supplies a finite Surface and `ContributionOpportunities`. Registered producers
  capture their own read-only domain inputs. Agent Status captures one clock,
  Background projection, and committed Todo presentation within that lifecycle. Its independent
  FreshInbound and PostToolBatch members may coexist. The closed Agent Status
  engine traverses its code-owned `Time -> Background -> Todo` modules once:
  each interested module captures at most one module snapshot and evaluates it
  at most once against those shared values. A complete tool batch establishes
  PostToolBatch only after canonical ToolResult batch settlement; the marker is
  attempt-local and is not recovered. The accepted generation fans out to one
  canonical Runtime context UserMessageBlock and, only after model-turn-start
  commit, one Runtime Client projection. Overflow compact-and-retry reuses the
  same accepted generation; no client path composes again and no projection
  parses rendered context text to recover structure. RuntimeToolObservation and
  AgentStatus remain distinct producers, with deterministic observation-before-
  status ordering.
- **Control responses preserve their settlement contract.** A successful
  `submit_inbound`, `cancel_current_attempt`, or `background_cancel` response
  means the runtime accepted the operation at its semantic commit point, not
  that unrelated model/tool/background settlement finished. A successful
  `shutdown` response is different: it is returned only after the one runtime
  drain reaches `Quiescent`. State changes are observed through Runtime
  Client events and snapshots.

## Runtime Client transports (Issue #38)

A transport is a bounded byte-stream adapter around the semantic
endpoint. It frames; it never becomes a second authority.

- **Bounded dispatch.** No Runtime Client semantic request is applied
  until one complete, in-bound-size framed record has successfully
  deserialized to the exact Runtime Client request type. A record that
  violates framing, exceeds the record limit, or fails exact
  deserialization ends the transport having applied nothing; the Runtime Client protocol
  has no uncorrelated error envelope, so no transport fabricates a
  protocol record for it.
- **Transport loss is not semantic cancellation.** Runtime Client
  transport loss — EOF, a truncated or malformed record, an oversized
  record, a broken output pipe, subscription lag, or a dropped session —
  detaches an attachment and does nothing else. It never cancels the
  current attempt, never settles anything, never drains the mailbox,
  never mutates canonical history, and never shuts the runtime down.
  Conversely a successful semantic `shutdown` never closes a transport.
- **One serialization/write owner per transport session; the output
  stream is protocol only.** Exactly one code path serializes, delimits,
  writes, and flushes, so two protocol records' bytes never interleave
  and the completion order of that path is the stream's serialization
  point. Successful output bytes are Runtime Client JSONL records and
  nothing else — no human or operator logging shares the sink. The one
  production sink is a child's read-only live inspection socket.
- **A transport retains no event backlog.** The projection's bounded
  replay ring remains the one retained Runtime Client event backlog. A
  transport holds at most the one outbound record it is writing, so a
  stalled consumer stalls the transport rather than growing memory or
  blocking authoritative runtime publication. When a stall pushes an
  active subscription behind retention, the transport terminates with a
  typed local error and the client repairs from an authoritative
  snapshot; it never invents a wire message for that state.

## Durability

Production runtime events are persisted before external publication when the
append succeeds. A required terminal append failure publishes neither the
terminal fact nor a synthetic substitute; the owning runtime enters its
explicit durable-failure state.

A complete canonical Assistant message is committed only after a model
response has been successfully assembled. Partial model output is durable in
the publication plane and is never a canonical message.

## Durable user-facing publication (FND-03 / Issue #108)

No semantic output is released to a user-facing Runtime Client before rustX
has durably committed that publication.

### Final model settlement

P (provider completion), U (final frames/terminal marker) and C (canonical
Assistant acceptance) are distinct facts with the durable implication
`C => U => P`. Ordinary accepted output commits them together. For no-tool output,
TurnCompleted and either finite inbox adoption or empty-inbox AttemptCompleted
share that same transaction. Before commit all final changes roll back; after
commit the complete final result survives healthy-OS process death. Observer
notification follows commit, including when a process dies before publishing it.
A terminal commit failure cannot leave a canonical final answer behind.
The final accepted output uses its canonical receipt; final staging frames are
consumed inside COMMIT and their invalidated live-prefix receipts never escape.
Partial streaming still uses committed frame receipts until canonical replacement.

The existing mailbox publication mutex fences inbox selection through commit and
terminal/adoption notification. Tool calls still need a later Tool Plane intent
before external effects, and preserve unknown-outcome/replay policies. Workflow
cross-owner preparation and rejected noncanonical output retain separate P/U/audit
transitions; those cuts never authorize an unaccepted tool proposal. This is an
intentional reduction in ordinary final crash cuts, authorized by the Pi Durable
cost-model change. No exactly-once external execution or power-loss guarantee is
introduced. Development schema 75 refuses older stores without conversion.

The store re-proves the exact chain at U and C. It decodes the named Request
Snapshot and its durable `ModelRequestStarted` envelope, checks the stream's
exact request/attempt/turn/provisional-message identity, and verifies that P
is the successful completion event for that same snapshot. C additionally
requires an Assistant message whose ID equals the frozen provisional ID and an
`AssistantMessageCommitted` event with the stream's exact conversation,
attempt, and turn envelope. These checks precede every Ledger, Surface,
Journal, staging, lifecycle, proposal, or settlement mutation.

`ModelRequestCompleted` and `ModelRequestFailed` name the exact request they
report, and a request outcome may be recorded at most once for a request that
actually started.

The store validates both outcome envelopes against the Request Snapshot's
conversation, attempt, and turn, and rejects malformed, foreign, duplicate,
or contradictory outcomes atomically. A successful completion is the only
outcome that can establish P.

### The U transaction

The final publication frame and the publication terminal marker commit in one
transaction. Ordinary accepted output publishes the complete canonical receipt
after that compound commit; consumed final staging references are not released.
Prepared Workflow/rejected output releases its committed staging receipts. When
no visible payload remains, a terminal-only frame carries the terminal transition. There is no "write the final frame, publish, then mark
complete" sequence to crash inside.

### Bounded publication writes

Provider chunk size is not the publication unit. The bounded coalescer flushes
on 64 KiB of conservative payload weight, 128 nonmergeable frames, the 100 ms
oldest-payload deadline, or the stream terminal. Tool proposal start/completion
retain distinct ordered frames without forcing a transaction. Tool identities
and completed arguments count toward pressure; one incoming oversized payload
flushes immediately without truncation. These pressure exceptions differ from
Pi Durable's timer-only snapshot cadence. When the first payload enters an empty
buffer, it owns one absolute monotonic deadline `oldest_pending_time +
max_latency`; later canonical provider events do not reset or extend it. The coalescer
owns the deadline and the runtime monotonic clock owns the wake-up mechanism,
so a quiet provider is released at the deadline without a provider event and
no new full-duration debounce timer can postpone it. Nothing is released
before its staging transaction commits.

### Three mutually exclusive settlements

One publication stream settles exactly once:

```text
Canonical                   U reached, C reached
UnacceptedPublicationAudit  U reached, C never
IncompletePublicationAudit  U never reached
```

> Incomplete Publication means user-facing publication did not reach its own
> durable terminal boundary. It does not imply that the provider necessarily
> failed to reach transport termination.

A durably known provider outcome with no U is therefore Incomplete, and an
`assembler.finish()` rejection after frames were already released is
Incomplete with no P at all.

Once either audit commits, canonical acceptance of that stream is permanently
forbidden; once canonical acceptance commits, no audit may be created for it.
The canonical transition validates that the exact stream is
publication-complete, appends the Ledger fact, advances the Surface, records
`AssistantMessageCommitted`, and clears the stream's publication staging — all
in one transaction. The assembled Assistant body moves into the prepared
commit. Durable writing borrows it, and successful installation moves it into
the Ledger before observers or tools use the committed result.

The first stream open is itself a durable generation admission: the named
Request Snapshot must exist and decode, its start fact must be present, and
`RequestId`, `AttemptId`, `TurnId`, provisional Assistant `MessageId`, and
derived `PublicationStreamId` must all match. An identical reopen is
idempotent only after this validation succeeds.

### Staging versus immutable audit

In-flight frames are transient lifecycle staging. Canonical acceptance deletes
them; audit terminalization consolidates them into one bounded immutable
audit and removes them. No settled stream leaves O(number-of-frames)
permanent history. Appending a content suffix extends the latest revision for
that source, block and representation. The writer verifies its end against the
current physical tail before advancing the frontier. Historical reads still
verify their exact selected revision and stay within its end.

### Audit semantics

A publication audit records the semantic output rustX durably committed **for
release**. It is an upper bound on what may have been displayed, never proof
of perception; there is no Runtime Client ACK protocol.

### One-shot unresolved-output carryover (Issue #137)

The isolation rule has one narrow request-only exception. A terminally
unresolved audit may be selected as a bounded `UnresolvedOutputCarryover` for
exactly one later eligible primary model start. The audit remains the sole
body authority: durable state stores only its pending `PublicationStreamId`,
and the selected rendering is frozen by value in that later Request Snapshot.

The frozen carryover also preserves whether its source Publication Audit was
`Incomplete` or `Unaccepted`. That distinction remains visible and typed in
the Full, Reduced, and MetadataOnly representations and survives historical
Request Snapshot reconstruction; only the Omitted representation removes the
request-only item.

Carryover is never canonical Assistant content, never a Ledger or Surface
identity, never a `UserMessageBlock`, never a fabricated `MessageId`, and
never lineage meaning. It is untrusted runtime-authored context with a
separate request-only type. The provider-neutral order is:

```text
canonical history
→ unresolved output carryover
→ fresh inbound, if any
→ Agent Status / other admitted current canonical context
```

The shared selector receives the last durably started `RequestIdentity` of the
unresolved logical step and checks its request ordinals in descending order,
deriving each `RequestIdentity`, provisional `MessageId`, and
`PublicationStreamId` before one keyed audit load. It selects the highest
`Incomplete` or `Unaccepted` audit with meaningful renderable content, falling
back to an earlier ordinal when the latest audit is empty. It never scans or
concatenates publication history. Live terminal settlement and startup
recovery call this same selector.

The producer linearization point is one semantic durable transaction after
publication evidence is committed: attempt terminal state and the new pending
pointer are committed together, with `None` replacing/clearing the previous
pointer. If the transaction does not commit, neither half is visible. The
recovery path performs the same selector and transaction, so a crash before
that commit leaves a valid prefix and the next recovery derives the same
source from the same durable Request Snapshot facts.

The consumer is the first successfully started eligible primary model step,
including FreshInbound work and recovery `ContinueAdoptedTurn`. The start
transaction freezes the exact request-only value and its anchor in the
Request Snapshot, commits ordinary model-start semantics, and clears the
pending pointer atomically. Cancellation before that commit leaves the
pointer untouched; a committed start consumes it once. Transient retries
reuse the frozen value and never reread the pointer or audit. Overflow fit
pressure can only degrade it monotonically from full bounded detail to
reduced detail, metadata-only, or omission; carryover is best-effort and
cannot cause `CannotFit`, force compaction, evict fresh inbound, or increase
detail after degradation.

Text uses a UTF-8-safe tail excerpt and structured omission metadata. Tool
proposals retain complete/incomplete, unaccepted, and not-executed status;
oversized arguments are omitted whole. Runtime-authored framing escapes
untrusted payload data and uses non-closable records. Carryover never enters
`ModelBackedSummarizer`, whose input is structurally canonical-only, and it is
never placed in `LineageSeed`; every clone, fork, or tree destination starts
with no pending carryover. No carryover event, TUI row, Runtime Client field,
or provider continuation is introduced.

### Model proposals are not executions

A tool call in a publication frame or audit is a model **proposal**, never a
Tool Plane execution fact.

> No tool proposal from an Incomplete or Unaccepted publication may have a
> dependent `ToolExecutionStarted`, `ToolResult`, or side-effect
> authorization.

One store-layer dependency owner enforces this for `ToolExecutionStarted`,
progress, completion, failure, single and batch canonical ToolResult commits,
recovery repair commits, background authorization, and subagent ownership.
The proposal key is `(stream_id, ToolCallId)`: provider call IDs are scoped to
one publication generation, so reuse in another stream is a new exact owner
and never an `INSERT OR IGNORE` reassignment.

The store owns the complete staging state machine. `Started` creates one owner
and freezes block index, tool ID, and name. Arguments require that exact
stream-local owner in `Started`; completion requires the same owner and exact
frozen identity, then changes it once to `Completed`. Duplicate starts,
duplicate completions, completion without start, foreign stream lookup,
foreign block index/tool/name, and suffixes after completion are rejected
before the frame transaction can change rows or sequence. Ordinary staging and
U terminal staging share this preflight. Audit materialization proves every
proposal has the matching durable owner/state. C validates the complete set in
both directions: every canonical Assistant `ToolCall` must match a completed
owner on `call_id`, block index, tool ID, and name; every completed current
stream owner must occur exactly once in that Assistant; and no Started-only
owner may remain. Audited ownership remains permanently forbidden; canonical C
retains its completed owner so legitimate execution and recovery remain
resolvable.

### Request-pinned generation

A publication stream retains its exact admitted Attempt, request and provisional
message identity. Later configuration publication cannot alter provider requests,
Tool schemas, preflight authority or canonical settlement. Independent future
Attempts may capture new policy while this stream continues. Explicit Session
adoption returns Busy while execution owns the gate and never cancels the stream.

### Tail latency

Payload still buffered when provider completion is accepted waits for P and
then U before release. With nothing buffered, a terminal-only U frame commits
and no visible text is delayed. This tail latency is intentional.

## Recovery

Runtime process memory is disposable.

> **Durability says what happened. Recovery classification says what can
> safely happen next.**

Recovery evidence is based on the native M8 durable Message Ledger, immutable
Surface revisions, Request Snapshots, Pending Inbound, Event Journal facts, and
checkpoint metadata. The Runtime Client projection and its cache are never
recovery input.

M9a (Issue #12) freezes the startup recovery contract, M9b freezes the
model-turn cancellation-vs-start arbitration contract, and M9c freezes the
runtime supervision/quiescence contract.

- recovery reconstructs what durably happened; it never invents success, never
  silently replays an ambiguous external side effect, and never regenerates
  historical request/context from current configuration. Therefore
  `exact historical reconstruction != safe replay permission`,
  `started + outcome unknown != safe retry`, and
  `started + outcome known != never externally started`;

- the recovery evidence model keeps the **external execution lifecycle** and
  the **canonical structure lifecycle** on separate axes, with separate
  owners. Only an attempt with **zero** durable external-start evidence — no
  `ModelRequestStarted` and no `ToolExecutionStarted`, ever — may be
  classified as the safe Class-B continuation case. A `ToolMessageCommitted`
  releases that call's **detailed per-call repair evidence** (absence from
  the repair map means "no canonical repair needed"); the owning attempt's
  **bounded external summary** independently keeps proving the historical
  `ToolExecutionStarted` until the attempt terminalizes, so a
  crash/restart/recovery cycle never turns historical external-start
  evidence into a later claim that no external work started;

- **the recovery-prefix invariant**: every successfully committed prefix of
  recovery reconciliation is itself a valid, truth-preserving input to a
  subsequent recovery. Reconciliation commits publication settlement,
  tool-turn repair, the attempt recovery terminal, and background terminal
  publication as separate atomic transitions on purpose, so a crash between
  any two of them must leave a durable state that the next startup classifies
  exactly as truthfully as the first did;

- Each reconciliation transaction is a valid prefix boundary: if one fails,
  the next recovery re-reads the remaining durable evidence and never assumes
  later steps happened. Multiple unsettled streams from an older valid crash
  prefix are each classified from their own frozen stream evidence; live
  overflow control flow cannot create a second one because the old audit must
  commit before retry preparation or start. Recovery repair uses the same
  store-layer proposal dependency owner, so it cannot create a ToolResult for
  an audited proposal;

- **publication settlement is classified from durable evidence alone**
  (Issue #108): `staging + no U -> Incomplete`, `U + no C -> Unaccepted`, and
  a canonically accepted stream leaves no staging to classify. Recovery never
  consults the current provider, the current resource generation, the current
  Tool registry, or the workspace to decide a settlement, and it never
  produces a canonical Assistant message from an audit. For a terminally
  unresolved logical model step, recovery derives the last durably started
  Request Snapshot identity and invokes the same descending-ordinal keyed
  carryover selector as live settlement. It then commits the attempt terminal
  and replacement/clear of the pending carryover pointer in one transaction;
  a committed recovery prefix is therefore safe to present to the next
  recovery, including after a second crash;

- **process-death conformance (FND-06 / Issue #111)**: the durable contracts of
  FND-01 through FND-05 are proved against an actual `SIGKILL` of an actual
  process running the actual runtime stack, not against a dropped store handle.
  A conformance child is frozen at one named durable boundary while it holds
  the store's connection mutex — so "killed before P" means the durable
  authority provably contains no P — or in a control rendezvous where it
  executes nothing. No conformance assertion uses a sleep, a poll, or a log
  ordering: ordering claims are read from the Event Journal by sequence. The
  boundary matrix, its allowed/forbidden durable states, and its resource
  generations are `docs/process-death-conformance.md`;

- **the answer obligation of an adopted turn is durable, and is never inferred
  from canonical shape**: `RuntimeEvent::InboundTurnAdopted` is committed
  inside the canonical adoption transaction and names exactly the messages that
  transaction adopts, so an adopted `UserMessage` and the obligation to answer
  it can never disagree. The obligation is *consumed* by the first
  `ModelRequestStarted` that carries the turn to the provider, or by the first
  attempt terminal that **decides** the turn — whichever commits first — so
  recovery continues exactly the turns a live runtime would still owe an answer
  for: a turn adopted before its attempt started, a turn drained into a live
  attempt at a safe boundary, and a later turn of an ordinary multi-turn
  conversation are all continued; an answered turn and a cancelled turn are
  not. Every terminal a live runtime commits decides the turn;
  `RuntimeError::RestartInterrupted` — the one terminal only recovery writes —
  does not. The obligation survives it and transfers to the attempt that
  continues the turn, because the recovery that writes that terminal is the
  same recovery still permitting the continuation: consuming it there would
  durably erase recovery's own permission and strand the turn on the next death
  in the attempt-start window. Supplied
  bootstrap history (a fork or clone seed, a tree node, a persona lineage)
  enters through `initialize`, never through adoption, and therefore never
  acquires an obligation. Continuation follows from the obligation and the
  indeterminacy of the external plane alone — never from the attempt class,
  the trailing message's role, or a bootstrap-prefix probe — and indeterminacy
  dominates (FND-06 / Issue #111);

- recovery policy is owned by `ConversationRuntime` and consumes
  `ConversationStore` evidence. It is never located in the SQLite backend, the
  Runtime Client, a provider adapter, the mailbox, DSH/plugin layers, the TUI,
  or a background producer. A headless recovered runtime works with zero
  Runtime Client attachments, and client detach/reconnect stays non-semantic;

- the pipeline has four distinct phases —
  `RecoveryEvidence::reconstruct` (read only, commits nothing, invokes no
  provider/tool/process), `RecoveryPlan::classify` (pure: identical durable
  facts always yield an identical classification, independent of wall clock,
  provider availability, current config, and client attachment),
  `RecoveryPlan::reconcile` (atomic durable commits), and a typed
  `ResumeDisposition` permission;

- the recovered latest primary request and continuation task are frontier
  pointers, not a full Journal scan. `rustx_store.recovery_frontier` is the
  JSON fold through one Journal sequence, updated in that fact's append
  transaction. `primary` holds the exact request id and sequence of the latest
  Agent `ModelRequestStarted` row as `{id, at}`; the named row and its Agent
  owner must agree with that identity. `task` names the unresolved
  adoption winner as `{id, kind, at}`, where `kind` is `human` or `delegated`
  and `at` is the `InboundTurnAdopted` sequence. The latest Human wins; the
  first delegated input is kept only while no task is selected; a notice-only
  batch does not erase it; consumption of the obligation clears it. Recovery
  authenticates each pointer against its named row and, for `task`, against
  the canonical message provenance. Disagreement fails closed. Reopen folds
  only rows after `through`. Schema 117 rejects every other store; the frontier
  has no older-shape reader;

- recovery runs after the tool-runtime ownership transfer and before the
  runtime object exists, so a rejected construction reconciles nothing and
  activation/admission cannot race an unfinished reconciliation. No recovery
  SQLite work runs under the coordinator lock;

- the classification is exhaustive and typed:
  **A (not started)** — no durable attempt evidence exists at all; accepted
  Pending Inbound stays authoritative and is ordinary admissible work;
  **B (admitted, no external start)** — the interrupted attempt receives an
  explicit recovery terminal and the already-canonical turn may continue
  through a *new* attempt without re-adopting or duplicating the
  `UserMessage`. Class B requires durable proof that **zero** external-start
  commits ever occurred for this attempt;
  **C (external start committed, outcome unknown)** — the ambiguity is a
  first-class state, recovery starts nothing, and no request is resent and no
  tool re-executed;
  **D (durable terminal exists)** — absorbing;
  **E (external start committed, outcome durably known, settlement
  incomplete)** — the known outcome is preserved (exact durable tool results
  are repaired into the Surface), the dead attempt is terminalized honestly,
  and the attempt is **never** described as "no external start": no
  automatic continuation, no resend, and no replay;

- the model-request lifecycle is monotonic: `NeverStarted` →
  `StartedOutcomeUnknown` → `StartedOutcomeKnown`. `ModelRequestCompleted`
  or `ModelRequestFailed` never moves an attempt back to "no request
  started". A durably completed request whose Assistant message never
  committed never fabricates the response body and is never resent; a
  durably **failed** request is never converted into a silent generic retry
  (M9a has no retry engine), and the historical failure stays durable. A
  `ModelRequestStarted` with no durable outcome never produces a fabricated
  `ModelRequestFailed` or `ModelRequestCompleted`. The historical
  provider-neutral request reconstructs exactly from its frozen Request
  Snapshot, historical Surface revision, and Ledger bodies — for diagnosis,
  classification, and audit only. Request ambiguity and attempt settlement
  are distinct facts;

- an unresolved foreground tool call is never automatically replayed. A
  durably known outcome is committed verbatim; a started call with an unknown
  outcome becomes `ToolExecutionStatus::OutcomeUnknown`; a call with no durable
  start evidence becomes `ToolExecutionStatus::Cancelled { reason:
  ParentCancelled, phase: BeforeStart }`. The missing siblings
  of one Assistant tool turn commit as **one** atomic batch in canonical
  model-call order, so no durable prefix of a sibling batch is observable and
  the conversation is never left structurally unable to form a later model
  request. Per-call tool repair evidence is keyed by owning attempt **and**
  call id: the durable authority does not guarantee `ToolCallId` uniqueness
  across the conversation lifetime (providers mint call ids; only each provider response
  rejects duplicates), so historical attempts never alias the current
  unresolved call;

- **bounded tool-evidence ownership**: detailed per-tool recovery evidence
  exists only while that tool call may still require canonical repair; durable
  historical external-start knowledge needed for attempt classification is
  represented independently in bounded attempt-level state. A committed
  canonical `ToolResult` releases the detailed entry whatever the owning
  attempt's terminal state — a recovery `OutcomeUnknown` repair commits the
  canonical representation that the old external outcome remains unknowable,
  so the attempt summary keeps an unknown outcome until the attempt
  terminalizes, and a fully settled historical call never regresses the
  attempt to "never externally started". An attempt terminal alone never
  destroys a still-needed entry: the terminal-before-repair shape (Class D)
  keeps its per-call evidence until the canonical result commits. Recovery hot
  memory is therefore O(nonterminal attempt summaries) + O(canonical tool
  repairs still outstanding) + O(unpublished background executions) +
  O(active Surface attribution) — not O(settled tool calls of one long
  attempt);

- a committed background execution survives its starting *attempt*, not the
  *process*. Recovery never assumes the old task/process is alive and never
  relaunches a shell command or MCP call (a managed Python tool's call
  included). A durably owned,
  unpublished execution is terminalized as
  `BackgroundTerminalState::OutcomeUnknown` (never `Failed`), and its
  model-visible notification is published through the one Pending Inbound
  authority in the same atomic transition as its `BackgroundTerminalPublished`
  fact. `BackgroundExecutionCommitted` commits **before** the detached runner's
  start gate is released, so no external background side effect can begin
  without durable evidence of its `ToolExecutionId`, owning `ToolCall`, and
  tool;

- terminal uniqueness is owned by the durable lifecycle table, not by an
  in-memory flag: `attempt:{id}` and `background:{execution_id}` accept exactly
  one terminal fact and reject a second with `TerminalViolation`. After the
  first successful recovery, repeated restarts commit nothing and durable state
  stops changing;

- an identity that entered durable authority before a crash is never reused as
  a different logical operation after restart. `AttemptId` is an explicit
  bijection with a conversation-scoped ordinal and the allocator is reseeded
  past every durable ordinal; the Event Journal independently refuses a second
  `AttemptStarted` for one identity. The background `exec_N` ordinal is
  reseeded the same way, while the runtime is still inactive;

- still-pending inbound stays pending across a restart with its exact
  `InboundSequence`, `MessageId`, provenance, content, timestamp, and
  correlation; already-adopted inbound is canonical exactly once and is never
  re-adopted (identity, not content equality, is the idempotency key). There is
  no separate recovery queue, and an idle recovered runtime admits recovered
  pending work at activation with zero Runtime Client attachments;

- recovery reconciliation follows the same prepare → durable commit →
  infallible install ordering as live execution, and a reconciliation failure
  publishes no fabricated recovery/terminal event: construction returns typed
  and no runtime exists that could admit work as though recovery had completed;

- a durable authority that holds **two** concurrently non-terminal attempts
  contradicts the one-active-attempt admission invariant. Recovery reports it
  and fails closed rather than settling whichever attempt happens to sort
  first and silently leaving the other unresolved;

- a successful recovery starts a fresh admission cycle; an unresolved durable
  inconsistency is never silently converted into a healthy state, and a
  previous process's crash never permanently poisons a runtime whose
  reconciliation succeeded;

- the recovery fold is bounded: it pages the Event Journal and retains only
  non-terminal attempts, their in-flight request, uncommitted tool results, and
  unpublished background executions. Complete Event Journal, Request Snapshot,
  and Ledger history are never materialized;

- `ToolReplayPolicy::Idempotent` remains metadata. M9a adds no replay engine,
  no retry framework, no configurable recovery strategy, and no user-selectable
  replay mode.

## Model plane

The model plane converts between canonical `ModelRequest`/`ModelEvent`
contracts and provider protocols. These invariants are frozen by M2:

- One adapter invocation is exactly one provider request attempt. Runtime
  policy owns retries; adapters perform no automatic retry, no reconnect,
  and no failover, and return a normalized `ModelError` instead. The OpenAI
  adapters bypass `async-openai`'s retry layer by construction, and the
  Anthropic transport performs one HTTP request per invocation.

- Provider SDK and wire types terminate inside adapter modules
  (`src/model/adapter/openai`, `src/model/adapter/anthropic`). No provider
  type appears in a canonical contract or in the agent kernel.

- One `ModelStreamItem` stream has exactly one canonical terminal outcome
  (`Event(Completed)` or `Event(Failed)`), no item after the terminal event,
  and never both. Progress is accepted only before that terminal boundary and
  never creates a second terminal path.

- Canonical content block identity is assigned by rustX, not by providers.
  Provider block indexes, tool indexes, control markers, and content-part
  layers are adapter-local keys that never leak into `ContentBlockIndex`.

- Anthropic server-side fallback blocks are `Unsupported`. They carry
  provider positional/replay semantics that rustX cannot preserve losslessly
  with the current canonical continuation model, so the adapter fails
  explicitly (`ModelErrorKind::Unsupported`) rather than silently discarding
  them, and no canonical block or continuation state is fabricated for them.

- Provider content deltas stream as canonical deltas when received and
  canonically attributable: `text_delta` → `TextDelta`, `thinking_delta` →
  `ReasoningDelta`, and `input_json_delta` → `ToolCallArgumentsDelta` are not
  buffered until the terminal provider event. Chat Completions and Responses
  argument fragments that arrive before their provider identity is available
  are the deliberate exception: the adapter buffers them, reports each
  non-empty fragment as ephemeral `Progress(Generation)`, and replays the
  complete prefix exactly once when canonical identity becomes valid.
  `ModelEvent` is provisional adapter output; completed
  `AssistantMessageBlock` assembly (including any rollback of partial output
  after a refusal) is owned by the future Agent Loop, never by M2.

- When a provider emits both incremental deltas and a cumulative terminal
  snapshot for the same semantic content, the adapter compares the exact
  cumulative value with its accumulated deltas. Matching snapshots are
  deduplicated, snapshot-only values are recovered, and contradictory values
  fail as provider protocol errors; no suffix repair or last-value-wins rule
  exists.

- Provider content-block indexes are required for deterministic block
  association: a missing, negative, non-integer, or overflowing `index` on
  `content_block_start` / `content_block_delta` / `content_block_stop` is a
  normalized provider protocol error and is never reinterpreted as `0`.

- Partial tool JSON is never parsed. Argument fragments stream raw and the
  complete JSON is parsed exactly once at completion; malformed completed
  JSON is a normalized failure and is never executed.

- Provider continuation state must be emitted through the canonical
  `ProviderContinuationState` boundary, never retained only in hidden
  adapter memory. Anthropic `redacted_thinking.data` is preserved losslessly
  as its full provider object and replayed verbatim; canonical reasoning
  text alone is never sufficient to reconstruct provider reasoning state.

- Provider reasoning semantics map only when an exact semantic match
  exists. Anthropic effort maps to `output_config.effort`
  (`low`/`medium`/`high`), never to `thinking.display`; `Minimal` is
  `Unsupported`, never remapped. OpenAI Responses never fabricates reasoning
  items from canonical text without preserved provider-native state.

- Usage is normalized without inventing counts and without summing
  snapshots over time. Anthropic effective input tokens are
  `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`
  from the latest cumulative snapshot; reported `thinking_tokens` map to
  `UsageDetails::reasoning_tokens`; `cache_read_input_tokens` maps to
  `UsageDetails::cached_input_tokens` and is never double counted.

- A provider refusal is a successful stop condition: the finish reason is
  `Refusal`, never `Failed`, and a reported `stop_details.explanation`
  streams as `RefusalDelta` (never as `TextDelta`). Refusal text is never
  fabricated when the provider reports none.

- Cancellation propagates through the common adapter interface: the
  network-opening await is itself cancellation-aware (a cancellation while
  the provider connection is open but headers are delayed aborts the
  in-flight request), the underlying provider stream is dropped, no retry
  occurs, and the invocation terminates with `Failed(Cancelled)`.
  Cancellation before any network request creates no provider request and
  emits no `Started`.

- Context-window classification is identical at every provider boundary:
  typed overflow codes, recognized compatible-provider messages, top-level
  HTTP error objects, SSE error events, and explicit overflow stop reasons
  all normalize to `Failed(ContextWindowExceeded)`. Generic byte/string-size
  codes such as `request_too_large` and `string_too_long` require independent
  token/context evidence; otherwise they remain request/provider failures and
  cannot trigger compaction. Rate-limit and throttling diagnostics take
  precedence and never trigger compaction.

- Provider-hosted tools (OpenAI web/file search, computer use, code
  interpreter, MCP, image generation; Anthropic server tools, tool runner)
  are never exposed as rustX tools and never converted into canonical
  `ToolCall` values.

- The runtime resolves an effective output-token limit before invoking any
  adapter: `ModelRequest.max_output_tokens` is a required `u32` and no
  adapter-local default exists.

- Model adapters receive canonical User context facts and the frozen
  Effective System Prompt through the provider-neutral ModelRequest. They
  perform protocol translation only. They never sample Agent Status, discover
  Skills, invoke contributors, allocate MessageIds, mutate the Ledger or
  Surface, admit context, or repair missing semantic context. Provider
  wire-role merging is allowed only as a non-canonical encoding operation.

## Model selection and session model ownership (Issue #42)

- **No implicit endpoint.** A provider binding is constructible only with an
  explicit base URL, which always originates from the validated catalog.
  There is no path by which a provider *name* means an official network
  endpoint, and neither adapter configuration retains a default URL.

- **Bounded credential syntax.** A provider `apiKey` is exactly a literal
  string or a `$ENV_VAR` reference. No shell commands, OAuth, keychain,
  credential plugins, or auth profiles exist. A referenced environment
  variable that is unset or empty is a startup configuration failure.

- **Credentials are redacted by type, not by discipline.**
  `ResolvedCredential` has no `Serialize`, a redacted `Debug` and `Display`,
  and one intentional read boundary used only to construct a provider client.
  No credential value appears in a `Debug`, an error, a Runtime Client
  result, an event, a snapshot, a catalog view, or a panic message.
  Client-facing views carry at most the credential source *kind* and the
  environment variable *name*.

- **`requestParams` is opaque and never normalized.** Source TOML authors it
  as a JSON-encoded object string, parsed once at the source boundary with
  duplicate keys rejected at any depth; every later layer and every client
  projection carries the structured object. Its numbers are exactly those whose
  value survives a binary64 round trip (RFC 7493 §2.2), enforced on source
  parse, on the raw App Server request text before decoding (a decoder only
  ever sees the already-rounded value), on native write and in catalog and
  selection validation, so no hop — browser, native writer or provider —
  rounds one.
  Its diagnostics locate failures by field path and JSON line/column, never by
  authored key or value. Effective parameters have exactly
  one base — the Model's own object, or the selected Profile's complete object
  — and one **top-level shallow overlay** of explicit selection overrides:
  nested objects and arrays are replaced atomically, never deep-merged, and a
  JSON `null` is a value, never a deletion. Values are preserved exactly.
  Unknown, non-protected keys are valid. Semantic comparison is structural,
  never by JSON text.

- **A Model Profile is a complete, independent preset.** A Model with profiles
  declares a nonempty set and a `default_profile` and no model-level
  `requestParams` (presence is tracked, so not even `{}`); no profile inherits
  from the Model or from another profile. A selected profile owns every
  top-level key it declares: an override that also declares one of those keys
  is a deterministic configuration failure, never resolved by merge order. The
  failure keeps the contested key only as an opaque typed value; no Display,
  Debug or protocol payload renders it.

- **Model references are deterministic.** `provider/model-id` splits at the
  first slash only. Provider IDs and Model Profile IDs reject `/`; model
  IDs preserve the full remainder but reject empty slash-separated segments.
  Thus `a/b` and `a/b/c` are valid, while `a/`, `/b`, and `a//b` are not.

- **Profile names carry no semantics.** The runtime assigns no meaning to a
  profile name, synthesizes no `off`/`low`/`medium`/`high` profile, and
  injects no reasoning field of its own. A profile's wire behaviour is exactly
  its configured `requestParams`. No reasoning capability or enabled state
  is declared; returned reasoning blocks are parsed regardless of the preset. A profile's
  optional output budget is a default within the Model's hard maximum; an
  explicit selection limit replaces it and is bounded by the same maximum. An
  unknown or inapplicable explicit profile fails; nothing falls back.

- **Runtime-owned protected wire keys cannot be overwritten.** Each protocol
  declares its exact protected set. A collision fails at configuration time
  *and* again at final request construction, so an invalid internal state can
  never silently overwrite a runtime field. Provider-owned reasoning and
  sampling fields are deliberately not protected.

- **Effective capability is an intersection**, never a raw catalog claim:
  `model-declared ∩ adapter/protocol ∩ current runtime`. Content the
  effective capability cannot represent is rejected at the invocation
  boundary before any provider request. Tool definitions are never sent to a
  model without effective tool-call capability, which remains usable as a
  text model.

- **`compat` is bounded structural translation behaviour**, disjoint from
  `requestParams`. Chat Completions models must explicitly declare
  `chatReasoningReplay` as `reasoning`, `reasoning_content`, or `omit`; there
  is no universal dialect default. `chatToolProtocol` declares the model's
  in-band tool protocol and defaults to `native`, under which generated text
  is never inspected for tool markup; reserved-markup recognition is opt-in
  per model and is never inferred. `omit` is applied while translating
  canonical history, so unavailable or multiple historical reasoning blocks
  are ignored without inspecting provider continuation state. Nothing is
  inferred from a provider name or a base URL hostname.

- **One immutable attempt model snapshot.** The snapshot is taken at the same
  admission linearization boundary that publishes the attempt. Every model
  turn of the attempt — the first request, every tool→model continuation,
  every transient retry, every context-overflow retry, every
  proactive-compaction continuation, and
  every compaction summary — uses it and never reads live mutable session
  model state again.

- **Update linearization.** A session model update that linearizes before
  attempt admission is observed by that attempt; one that linearizes after
  admission affects only future attempts. Both share the one coordinator
  lock, so there is no third possibility and no timing assumption. Selection
  commits immediately while execution is active; it has no idle requirement,
  pending-model queue or deferred application worker. General context/capability
  adoption retains its existing readiness and idle-safety requirements.

- **Selection preparation preserves published authority.** A complete proposed
  selection resolves against the Session's published catalog and retained
  binding, outside the final commit fence. Source/application identity, durable
  settings revision, retained binding, runtime allocation and resource snapshot
  are revalidated before publication. A stale candidate cannot overwrite a newer
  selection, catalog or independent execution-policy publication. Selection
  imports no unrelated pending configuration.

- **Durability and publication agree.** Atomic catalog replacement is a changed selection's
  commit point; retained binding and runtime model publication complete before
  releasing the admission fence. A write
  failure before publication leaves all three unchanged. A committed replacement
  with uncertain durability publishes coherent native authority but returns a
  typed uncertain outcome, never a successful acknowledgement. Clients recover
  through an authoritative read and never replay the selection automatically.

- **Client confirmation follows the current native binding.** Model-selection
  acknowledgement alone does not confirm the configured Model/Profile. Inline
  and deferred model bodies use the same confirmation path, including choices
  made during attachment. If the native binding advances while a deferred read
  is pending, the client discards that read (or its expired-cut failure) and
  reads the new revision; it neither reports an unconfirmed selection merely
  because the binding advanced nor replays the model mutation. Actual selection
  mismatches and failures at the current revision remain explicit failures.
  Replacement attachments and connection generations retire confirmation.

- **No-op detection includes durable intent.** An already-explicit identical
  selection still validates lifecycle, revisions and resources, then the durable
  owner confirms the stored selection and retained revision before skipping its
  write. An inherited default resolving to the same invocation must still become
  durable explicit intent. An unchanged acknowledgement creates no event or
  binding revision and never bypasses runtime retirement.

- **Profile choices preserve whole-state intent.** A same-Model Profile change
  preserves explicit request/output overrides and the Summary and Title policies;
  invalid combinations fail without fallback. A different-Model choice resets
  primary request/output overrides, uses its default Profile unless explicitly
  chosen, and retains the independent Summary and Title policies. Every accepted
  mutation remains one complete `SessionModelConfig`.

- **Derived work keeps its parent's authority.** Child execution created after a
  Session model mutation still uses its parent Attempt's captured model registry,
  selection, resources and policy. Primary and explicit summary adapters, output
  limits and parameters remain immutable, and physical resources remain owned by
  the existing snapshots and leases through settlement.

- **`attempt_started` preserves the frozen model authority.** Its complete
  bounded display transition carries the Attempt model view or exact deferred
  read evidence at the same native cut. A client never infers the active
  attempt's model from event ordering or the Session's current selection.
  Deferred display content is loaded through bounded reads. The view is produced by the
  projection from runtime-owned state; a client can neither supply nor
  influence it. It is the *frozen* model, never the session's desired model:
  a `model_set` accepted while the attempt runs publishes
  `session_model_changed` and never re-announces the running attempt.

- **Transactional updates.** A rejected `model_set` changes nothing,
  allocates no cursor, and publishes no event. An explicitly reported committed
  durability uncertainty is distinct from a rejected pre-commit mutation.

- **Attempt-scoped context window.** The context window belongs to the
  selected model; the current runtime/project configuration supplies the
  composed context policy, while durable Session state owns no context
  policy. An attempt on model B never makes compaction decisions with model
  A's window, and canonical history is never cleared when the session model
  changes.

- **Two production summary modes only.** `session` uses the admitted
  attempt's frozen primary invocation; `explicit` uses a separately resolved
  catalog model, also frozen at admission. There is no production path that
  injects an arbitrary unrelated summarizer beside the attempt's model, and
  the derived Summary output allowance flows through the runtime-owned protected
  max-output field.

## Local runtime process (Issue #42, #428)

- App Server is the only external product control protocol. Each resident
  Session runtime owns one authoritative mutable session-model
  configuration, one `ConversationToolRuntime` identity, one
  `CapabilityCoordinator`, one context policy/Surface domain, and one
  `ConversationRuntime` (Issue #61), with one `RuntimeClientHost`
  projection/control adapter over it.
  Runtime Client attachments come and go without replacing those semantic
  owners, and the conversation executes identically with zero attachments.

- A client never assembles provider adapters, model parameters, context
  engines, tool registries, capability coordinators, or summary models. It
  owns the child-process lifecycle and nothing else.

- The initial capability candidate is prepared and committed before the
  runtime activates. A capability startup failure never leaves a partially
  composed runtime attached to any client.

- A bare `rustx`, `--help`, and every retired launch invocation (top-level
  `--session`, `--node`, `--name`, `--inspect-conversation`, `--model`,
  `--config`, `--workspace`, `--runtime-root`) are decided by argument parsing
  before host capture, configuration reads, storage, or composition: help exits
  0 and a rejected invocation exits 2 with a bounded usage diagnostic, both on
  stderr with zero bytes on stdout, and neither ever redirects to App Server.

- `rustx app-server` stdout carries App Server protocol records and nothing
  else. Every diagnostic goes to stderr, and `println!` is never used for
  diagnostics. A startup failure writes a bounded stderr diagnostic, exits
  non-zero, and leaves zero bytes on stdout. Stdio EOF is a detach, never a
  shutdown or an Agent Loop cancellation; the owning process ends the server
  with an explicit signal, whose drain proves or refuses runtime settlement.

- App Server host admission precedes request-scoped source-repair observation
  and its Session catalog lookup. A draining host refuses a new attachment
  without awaiting catalog publication or runtime settlement and without
  adding source observation interest. An admitted request retains its host
  operation while establishing that interest, before executing the request.

## TypeScript reference terminal client (Issue #39)

- **Pi TUI is presentation only.** `@earendil-works/pi-tui` supplies terminal
  mechanics and sits strictly below the rustX semantic boundary. It owns no
  conversation, model, tool, capability, background, mailbox, Agent Status,
  provider, context, or agent-loop semantics. A Pi component may hold enough
  local state to render itself; that state is disposable.

- **Reconstructable from bounded authoritative observation.** A fresh native
  checkpoint establishes the display heads, read cut, content references and
  advancing collection frontiers. Contiguous events update that state; bounded
  reads materialize deferred content without changing Applied. No hidden Pi
  state, local conversation log or client-side history inference is required.
  The presentation projection is an ephemeral render cache, never canonical
  conversation state.

- **One transport owner.** Exactly one object owns JSONL framing, request-id
  allocation, the pending RPC map, response correlation, and ordered writes.
  UI components never write protocol records and commands never allocate
  request ids. Every pending request settles exactly once: EOF, a framing or
  protocol error, and process exit all reject explicitly, and post-terminal
  requests fail immediately. Transport loss is never cancellation.

- **Checkpoint recovery.** `resync_required` enters CheckpointLoading, installs
  the exact bounded authoritative cut and requests a fresh subscription.
  Following starts after its receipt; the locally Applied Cursor never jumps
  over an unparsed record or an unfollowed gap. Observation recovery does not
  replay semantic mutations.

- **Runtime-provided identity only.** Streaming and tool state are keyed by
  `attempt_id`, `message_id`, `block_index`, `tool_call_id`, and
  `execution_id`. Identity is never inferred from visual position. Reasoning
  and refusal remain distinct presentation types and are never flattened into
  assistant text.

- **Tool identity chooses presentation; runtime facts choose semantics.** A
  stable tool identity or origin may select *presentation* — a label, a group
  heading, or a specialized renderer — and may never select or infer execution
  semantics. So
  Bash renders as `$ cargo test --all` rather than as argument JSON. A
  renderer formats already-authoritative facts and nothing else: running,
  success, failure, denial, cancellation, timeout, interruption, progress,
  duration, exit code, and truncation come exclusively from the Runtime
  Client, and no renderer receives the lifecycle it would need in order to
  contradict one. Status is never read out of output text, never inferred
  from an absent result, and never inferred from a missing output. Every
  tool — native, MCP (managed Python included), or unknown — has a generic
  fallback renderer,
  and a specialized renderer that does not recognise a shape degrades to it.

- **Tool lifecycle is an accent, not a content surface (Issue #267).** One
  neutral Tool surface holds arguments/output in all states. Native glyphs,
  status words, duration, exit and certainty belong to the common card;
  specialized result adapters receive content only. ANSI-stripped text still
  distinguishes every native outcome, including stdout that happens to say `ok`.

- **Global approval policy belongs to configuration.** User < Workspace authoring
  determines approval policy through typed semantic overlay. Saving source bytes
  automatically reconciles independent policy for future Attempts; an admitted
  Attempt retains its captured policy. Clients project effective policy and answer individual runtime-owned
  approval interactions. They do not persist a Session policy override or replay
  configuration mutations on reconnect.

- **Stable footer and transient work have distinct owners (Issue #267).** The
  footer projects model/policy/context and exceptional connection/read-only
  facts; workingStatus projects execution and human-input waits. Missing values
  are omitted. Raw IDs remain in focused diagnostics. Layout uses ANSI cell
  widths and whole-segment priority, never filesystem/Git/provider probes or
  transcript tokenization. Full model details remain in /settings when they
  cannot physically fit the bounded footer; no shortened model is invented.

- **One tool call is one visual entity.** The assistant `tool_call` block,
  the attempt's foreground execution lifecycle, and the committed canonical
  result message are three different runtime facts about one logical call.
  Their semantic ownership stays separate; presentation joins them into one
  card keyed by `ToolCallId`. Correlation never uses a tool name, argument
  equality, list position, timing, or textual adjacency, so two concurrent
  identical calls stay two entities.

- **A folded result never reorders canonical content.** rustX's canonical
  model constrains very little about where a tool result sits.
  `AssistantMessageBlock` is a plain block vector, so a `tool_call` need not
  be the last block of its message. Canonical presentation can retain intervening
  facts while the typed model compiler separately validates complete Tool batches. Both
  `text A, tool_call X, text B` before a result for `X`, and
  `Assistant(tool_call X), User(U), ToolResult(X)`, are shapes the client
  renders rather than assumes away. A committed tool result is folded into its
  call's card **only if every canonical fact it would be moved across belongs
  to the same foldable batch** — so fold eligibility is a property of the
  **complete canonical interval between the call anchor and the result
  position**, never of the owning assistant message's block tail alone. A
  batch (an assistant message's trailing unbroken run of `tool_call` blocks)
  folds only when nothing but `tool_call` blocks follow its first call *and*
  every transcript entry from the anchor through the batch's last committed
  result is a result of that same batch. Any `User`, `System`, or unrelated
  `Assistant` message in that interval unfolds the whole batch: the decision
  is per batch and all-or-nothing, because folding only the calls whose
  results happen to be adjacent would move results across their own siblings.
  A batch that does not fold is drawn as two fragments per call of one entity
  — the call at its `tool_call` block, its terminal continuation at the
  canonical result message. One identity, canonical order, and never the
  pre-#79 duplication of a raw call block, a running card, and a result block.
  The fold plan is a pure derivation of the ordered transcript, with no
  incremental render memory, so a fresh authoritative snapshot reaches the
  same decision.

- **Client visual collapse is not runtime truncation.** Every
  externally-derived display band of a collapsed tool card has a finite
  presentation budget in **both** dimensions — a line count *and* a content
  length. One dimension is not a bound: `{"payload": "<100 kB>"}` is three
  pretty-printed lines, a 50 kB path or Grep pattern is one line, and a 50 kB
  denial reason is one line, so a height-only preview shows all of them in
  full. The bound covers the subject, both detail bands, the failure/denial
  reason, and the runtime-published summary, and each detail band has its own
  budget so a verbose call never starves its result. The card shell owns the
  bound and no renderer receives the collapse context, so no present or future
  renderer can forget it or route arbitrary prose through `summary` to escape
  it. The status header names the settlement the runtime published — `failed`,
  `denied` — and never carries the runtime's prose explaining it: that lives
  once, in the bounded reason band, so an unbounded string can never reach an
  always-visible, never-collapsed header. Only the runtime's own
  `TruncationState` and the small typed `CancellationReason` are unbounded
  header facts. Expanding re-renders facts the client already holds; it never
  re-executes a tool, re-reads a file, fetches anything, or issues a runtime
  request, and it does not undo the runtime's own truncation, which is
  reported separately and unconditionally.

- **Client collapse is finite *and* reversible; runtime truncation is
  authoritative and irreversible.** Every band the client bounds is a band the
  client can restore, because restoring it spends nothing but
  `PresentationState`. This holds for foreground tool cards, for background
  execution settlements, and for pending interactions alike: one expansion
  state per entity governs *every* expandable band of that entity, so a card
  can never expand its body while leaving its failure or denial reason
  permanently clipped. The runtime's own `TruncationState` is the opposite kind
  of fact — those bytes never reached the client — and no preference undoes it.

- **A pending interaction's decision-relevant facts stay inspectable.** The
  runtime publishes an approval's reason and its validated arguments in full.
  The client may collapse both for default presentation, and must be able to
  reveal both, completely, from already-held state before the user responds —
  a reader must never have to answer allow or deny about arguments the client
  holds but will not show. Revealing them performs no runtime request, no
  re-execution, and no read, and it neither edits the arguments nor
  reconstructs a `ToolCall`: the runtime resumes the operation it already
  validated. This is disclosure, not a second approval gate; nothing requires
  a card to be expanded before it can be answered.

- **Presentation identity preserves runtime identity domains.** `ToolCallId`
  (a logical model-issued call), `ToolExecutionId` (a detached background
  execution), and `InteractionId` (one runtime-owned pending interaction) are
  distinct rustX identities that all happen to serialize as transparent
  strings. Client expansion state keeps them in three separate sets, so equal
  wire strings in different domains can never alias or cross-toggle. No naming
  convention (`call_*`, `exec_*`) is relied on anywhere. `/expand all` and
  `/expand none` mean all three domains; `latest` stays scoped to the
  `ToolCallId` domain, because "the latest" across three unrelated identity
  domains would name whichever entity a tie-break rule picked rather than the
  one on screen. A bare id addresses the `ToolCallId` domain, and a background
  execution or a pending interaction is addressed explicitly, so no parser
  searches one string across the namespaces.

- **A displayed duration never rolls past its own unit.** The unit is chosen
  from the rounded value, not the raw one, so a seconds component is always
  0–59 and a sub-minute rendering never reaches `60.0s`. Choosing the bucket
  first and rounding independently inside it printed 119,999 ms as `1m60s`.

- **Reasoning visibility is not reasoning configuration.** Whether reasoning
  content is drawn is a client display preference. What rustX asks a provider
  for is the effective provider `requestParams` selected by `SessionModelConfig.profile`, and it is
  changeable only through `model_set`. Hidden reasoning collapses to a marker;
  it never becomes assistant text and never disappears silently.

- **Display preferences stay out of runtime state.** Reasoning visibility,
  expanded cards in either identity domain, search text, selection, and focus
  live in the client and may reset on a full rebuild. None is written into
  `PresentationState`, and none changes a semantic fact.

- **Working status is proven, never timed.** A phase is shown only when a
  projection fact proves it — a pending interaction, a running or assembled
  foreground execution, the latest streamed block kind, the attempt phase.
  There is no timer, no inactivity threshold, and no state invented for a
  lifecycle rustX does not publish.

- **Background work is runtime-owned.** A background unit is alive because
  the runtime says it exists. Removing or collapsing a UI card cancels
  nothing and is never evidence of settlement. Cancellation is a request:
  acceptance and terminal settlement stay distinct.

- **Model presentation is runtime-published.** `/model` opens a searchable
  selector over `model_catalog_get` and applies a choice through `model_set`;
  `/model show` renders `model_get`'s projection. The selector filters and
  formats the published catalog and nothing more. The client never
  reads `rustx.toml`, instantiates a provider SDK, resolves an API key, or
  interprets provider protocol semantics. Only *effective* capability is
  advertised. Model Profiles are shown exactly as published, with their
  output default: a model with no profiles has no selectable profile, and
  no universal off/low/medium/high scale is invented. `requestParams` stays opaque provider-owned JSON — displayed and
  passed, never interpreted.

- **Configured, effective, and attempt-frozen models stay three facts.**
  `SessionModelView.configured` is what the session asks for,
  `SessionModelView.effective` is what the runtime would actually use, and
  `AttemptModelView.primary` is what an admitted attempt froze. All three can
  differ at once and none may be dropped, collapsed into a single "current",
  or truncated into a shorter identity naming a different model. When they
  coincide the presentation may compress; the moment any two differ every one
  is labelled. Nothing may imply that a running attempt already moved to the
  configured model.

- **Catalog metadata is not runtime model configuration.** A `CatalogModelView`
  describes what a model *offers*, including `defaultProfile`, which
  is the catalog's fallback. What the session asked for
  (`SessionModelConfig.profile`) and what the runtime resolved
  (`ModelInvocationView.profile` / `requestParams`) are separate
  facts, presented separately. A catalog default is never labelled as the
  current configuration, and an absent configured profile is reported as
  absent rather than borrowing the catalog's.

- **No bypass of rustX.** There is no client-side shell, no filesystem read
  that injects content into a prompt, no client-side Skill execution, no
  client-side MCP tool execution (managed Python packages included), no provider HTTP call, no
  credential resolution, no context compaction, no mailbox drain inference,
  and no Agent Status synthesis.

- **Shutdown is not exit, cancellation, or detach.** The controlling-client
  sequence is: stop accepting input, send `shutdown`, let the active attempt
  settle under runtime semantics, close stdin, wait, and only then apply a
  bounded process-level fallback termination. A terminating process is never
  reported as semantic completion of background work.

## Cancellation

Cancellation is hierarchical.

Attempt cancellation propagates to model requests, MCP calls (managed Python tool calls included), and foreground Bash processes owned by the attempt.

Conversation-owned background Bash processes are not cancelled merely because one attempt ends or is cancelled. They terminate when explicitly stopped or when the conversation runtime is stopped or removed.

## Security boundary

Full Bash executes inside the conversation runtime environment. Security is enforced at the runtime/container boundary, not by a command whitelist.

Child processes must receive an explicit environment. Runtime-private secrets must not be inherited by tool processes.

## Runtime persistence

A stopped runtime may retain a writable filesystem layer as a warm cache, but the writable layer is never the source of truth for durable conversation facts.

## Native durable Session lifecycle and branching

`SessionController` is the durable owner, independent of client focus and live
runtime residency. One root may have zero or many independently addressed
Sessions. No catalog-global active Session exists. Creation never replaces an
unused Session. Metadata reads never resolve configuration or compose resources.
The [durable Session contract](durable-sessions.md) defines explicit input fields,
schema refusal, settings CAS, allocation exclusion and catalog commit points.

### Lineage preserves canonical history and historical projection boundaries

A LineageSeed retains the canonical prefix in commit order, ordinary append
coordinates, historical projection activations and immutable dependencies, plus
bounded inherited completed-response/turn provenance. Canonical conversation state
such as Todo facts survives compaction because it remains a real Ledger fact.

Canonical Ledger cut L, execution read cut J and projection activation A are
separate. Two checkpoints activating at the same L retain distinct boundaries.
An explicit `(L, A)` fork selects those historical semantics; a canonical message
cut excludes checkpoints whose actual activation Ledger lies beyond that cut.
Later terminal facts cannot enter an earlier frozen execution read cut.

> Copy/fork/clone-again remains closed over the historical boundaries the copy
> exposes, including two activations at one canonical frontier.

Destination installation is distinct from source origin. Canonical message IDs,
checkpoint references, occurrence bindings and integrity digests are remapped into
the destination. Required bodies and authorized immutable Artifacts belong to the
destination and remain reconstructible after source deletion. Missing expected
closure fails explicitly; it does not select Identity Projection as a fallback.

initialize_lineage atomically persists the complete seed and its immutable bootstrap
identity. Inherited checkpoints do not create destination CompactionCompleted,
Attempt, Tool execution or actual-request facts. Execution totals come from retained
native origin evidence, independently of projection occupancy. Pending unresolved
output carryover is execution residue and is not inherited. Ordinary canonical
append membership remains one-for-one with committed identities; Derived messages
never enter that membership or invent a MessageId.

Historical eligibility is decided before checkpoint body hydration, at the exact
selected canonical and activation boundary under the native read transaction.
The Journal cut applies to local activation facts; inherited source Journal
coordinates are never compared with the destination Journal. Later ineligible
bodies consume no historical-read allowance. Eligible bodies and their ordered
immutable predecessor/provenance closure remain bounded and fail explicitly if
missing or corrupt. Installation validates monotone activation Ledger coordinates,
base <= activation <= destination Ledger, checkpoint identity and predecessor order.

Every new local checkpoint transaction validates the complete Resource Read Cut,
including dependency-free Derived candidates, against durable authority. The
declared activation and expected predecessor must equal the historical head selected
by that cut’s Journal authority; activation zero requires an empty historical head.
This source-observation check is separate from current-head CAS. Inherited source
Journal coordinates remain distinct from destination installation. The existing
journal-cut selector supplies bounded activation headers for validation. Historical
cuts permit ordinary append growth. Existing matching operation receipts are resolved
before revalidation, preserving uncertain-commit recovery. Trusted metadata sources
share one cumulative byte/item allowance across canonical reads and parent checkpoint
reads. Raw sizes are charged before decoding, and canonical bodies are reduced to
physical file-operation metadata immediately instead of retained together.

Request-local image/upload transformations settle before continuation reconciliation,
native replay preflight, snapshot freeze and request-start arbitration. A changed
covered prefix clears the active continuation pointer and compiles complete native
replay through the existing protocol adapters. Accepted Assistant output remains the
sole continuation authority; opaque canonical output is never edited or fabricated.
Unavailable complete replay is an explicit native-input compatibility failure,
not token exhaustion. Replay preflight completes before the Agent publishes
retirement of native state, accepted-output source and continuation compaction owner
together. Coverage invalidation also discards old provider measurement evidence,
even if a no-continuation invocation identity could otherwise match again. Fresh
Inbound, Context and carryover retention constraints are independent of retirement. Ordinary transient retries clone this newly frozen decision
and exact materialized content without repeating transformations or contributors.

### Bounded native projections

The native owner, not TypeScript rendering, enforces the projection bounds.
`session_list` pages and searches all durable Sessions, including unused ones.
Each row's display projection is persisted catalog metadata, not a list-time
derivation: the bounded line flows from the committed canonical root-lineage
user history, through the one-shot publication of the bounded derived display
projection, into the Session Catalog, and out to list, pagination, and
search. Listing, pagination, and search therefore open zero conversation
stores; the catalog is the only file read. A Session without a projection —
no ordinary user message yet, or a first message with no renderable text —
reads as `preview: None`, and listing never repairs the absence: derivation
happens only at the first canonical commit, at clone/fork seed publication,
or through the explicit repair seam at reopen/compose/recovery. The rendering
contract is exact: text blocks only, whitespace-normalized to a single line,
bounded at 120 *characters* including the ellipsis, counted in characters,
never bytes.

- **Canonical commitment and display-projection publication are separate
  commit points**, in that order. Observing a canonical User message is not
  proof that publication completed, so no client may infer projection
  settlement from canonical history. `preview: None` is either a legitimately
  empty projection (no ordinary user message yet, or a first one with no
  renderable text) or an unrepaired publication gap that can persist
  indefinitely; it is never presumed short-lived.
- **A successful publication has a defined live-client convergence path.**
  The Session metadata owner records a post-commit invalidation *after* the
  Catalog visibility point — including the visible-but-durability-uncertain
  outcome, which is a real visible change — and never before it. The App
  Server translates that into `session/summaryInvalidated { session_id, catalog_changed }`,
  with false for display metadata and true for native catalog membership changes.
  Coalescing metadata changes cannot erase an undelivered membership change.
  The notification is addressed by Session identity rather than by attachment target, so a branch
  view and an unattached listed row both converge without a new runtime
  attachment, another User turn, a manual refresh, a rename, or a reconnect.
  The invalidation requests authoritative rereading; it is not a value, not a
  cross-store atomicity claim, and not stronger durability than the commit
  established. Recording it never blocks on a client and never holds the
  Catalog mutex for delivery.

  The integrated App Server v35 contract preserves this catalog owner alongside
  finite Jobs, durable Agents and bounded client request lanes; see the
  [PR #416 integration audit](pr-416-main-integration.md).

- **Display-projection repair is Session-owned and root-lineage-based**,
  independent of which graph node is being composed: both App Server runtime
  composition and interactive startup repair a missing projection from the
  Session's root lineage even when the selected node is a branch. Only
  *arming the live one-shot publisher* is root-runtime-specific, and it
  additionally requires that the root lineage has no ordinary user boundary
  yet, with the observation subscription installed before activation. A null
  field alone never authorizes selecting a later message or arming a publisher
  on a branch. Interactive startup folds a derived repair into the existing
  planned startup transaction, so failed preparation or composition leaves no
  metadata write.
- **No-op repairs neither write nor notify.** An already-correct projection
  performs no Catalog commit, moves no generation, changes no `updated_at` or
  `settings_revision`, and produces no invalidation, so reopening a Session
  repeatedly cannot create a notification storm. Racing publications converge
  on exactly one commit and exactly one invalidation; a publication whose
  Session was deleted before its visibility point resurrects nothing and
  announces nothing. Proving that requires a second **cold composition**, not a
  detach/reattach: detaching releases an external claim while the runtime stays
  resident, so the reopen must unload the runtime through its owner and observe
  `ResidencyState::Unloaded` before recomposing.
- **Accepting a catalog list row never discharges a metadata invalidation
  observed after that list request's causal start cut.** A client's catalog
  reads and its invalidation observations share one monotonic ordering: a list
  request and an exact summary read each take a ticket when they start, and an
  invalidation takes one when it is observed. A row is authoritative only for
  invalidations older than the ticket of the observation that produced it, so an
  invalidation for a Session the client does not cache yet is still evidence: an
  older list request in flight can introduce that row, and accepting it must
  schedule the authoritative reread rather than lose the invalidation. The
  reread is exact metadata only — it never invents page membership, reorders a
  page, or admits a Session the selected query or page excluded — and the
  evidence is retired once the Session is uncached and no older observation
  remains outstanding, so the bookkeeping stays bounded by cached state and
  in-flight work. A legitimate `None` is still never polled.
Offsets and `next_offset` count matching rows, with no global active marker. The optional
case-insensitive query matches a visible row's
identity, its name, and the persisted first-message line an unnamed row shows,
plus a bounded `limit` and offset continuation. Rows are ordered by ascending
Session id. `session_tree_get` returns bounded
node and historical user-message pages, each with its own continuation offset;
nodes are deterministic `SessionNodeId` order and boundaries retain their
canonical first-appearance order. `SessionView` contains active metadata and a
node count, not the entire graph. Continuations make older Sessions and
history reachable without imposing a permanent global Session maximum.
The two tree continuations are independent: once either `next_*_offset` is
absent, that stream is exhausted for the selector snapshot and is never
restarted from an earlier offset. The TUI uses the loaded length as the
monotonic no-op offset for the exhausted side while the other side continues;
it does not duplicate rows or turn client-side search into a native unbounded
query.
## Shared-workspace Workflow invariants (Issue #462)

A Workflow owns no workspace resource and has no Candidate. Agent and Tool
nodes run in the shared Session binding under their existing native owners; a
successful run returns exactly the object its Return outputs build. A Human Input
continues through the exit of the action chosen, acquires no filesystem lease,
and never rolls back an earlier write. Stale responses, wrong node visits,
wrong subject digests and responses after terminal cancellation remain
rejected. Workflow children are finite: ordinary durable Agent controls cannot
resume them, and their results stay owned by the exact node/visit.

## CFG3 external sources

Discovery, identity, selection, finite demand, credential resolution,
materialization and exact model exposure are distinct stages. Unselected sources
perform no connection or preparation. Invalid unused resources yield bounded
ordered diagnostics. A selected invalid resource definition fails its typed
admission; lower resources never restore it. Initial credential or connection
failure of an optional Root MCP source reports Unavailable while the core runtime
starts. Required Workflow and child source contracts remain strict.
See [configuration](configuration.md).


### Session deletion durability

Session deletion atomically removes live catalog membership and records the frozen
owned scopes. No source-of-truth cleanup starts before confirmed durable metadata
publication. Rename visibility without a proven directory barrier returns typed
uncertainty and admits no cleanup. Frozen records alone authorize restart cleanup;
recovery never discovers a new ownership set or activates the deleted Conversation.
Cleanup holds neither the root ownership freeze nor supervisor catalog mutex.
Completed cleanup records are durably removed. Native allocator high-water marks
prevent generated identity reuse; catalog generation compare-and-publish prevents
stale writers from replacing newer state. Runtime Client receives bounded DTOs,
never the internal frozen workset. See [Session deletion lifecycle](session-deletion-lifecycle.md).


### Agent and source identity domains

MCP and Managed Python selections use typed `ToolSourceId` and all/exact/empty
semantics per source. Whole resources shadow by identity. Root Tool policy is not
child authority; independent named profiles freeze at child admission.


## Native Trace semantic cut and history continuity (#306)

- A SQLite commit receipt is staging, never Runtime Client publication. A
  Trace-affecting receipt cannot advance the represented Journal frontier until
  its native owner has installed state and published the exact receipt with its
  semantic observation. An unpublished earlier receipt blocks later prefixes.
- One host synchronization boundary folds each ready batch and captures native
  state, cursor, durable Trace frontier and lifecycle repair evidence. No Trace
  query samples a later durable maximum for that snapshot.
- Trace's browser history is one contiguous server-proven interval. No-overlap
  refresh rebases the interval and paging epoch. One separately retained selected
  entry may receive native lifecycle repairs without becoming a history segment.
- Trace is read-only. Removing Web Trajectory changes no execution, canonical
  history, cancellation, settlement or recovery semantics.

### CFG3 source writes and clients

Bound User and Workspace authored documents/resources have exact independent
revisions. Cooperating writers serialize with an OS file lock, compare revisions,
validate and stage complete canonical bytes, recheck bytes before atomic rename,
and fsync the parent directory. External edits invalidate stale revisions. An
uncertain result is reread, never blindly replayed. Normal projections redact
secrets. Native application follows Save. Clients never parse, overlay, derive
provenance or treat a draft as loaded effective state.


### Finite Session archive inspection (#365)

An archive is one finite historical cut, never another canonical or recovery
authority. Native ownership exclusion freezes lineage; overlapping SQLite read
barriers freeze immutable append prefixes and settled artifact inventory. All
barriers end before record serialization or compression. Later records and
children cannot enter the captured domain. Required missing descendants or
artifacts fail explicitly. Streaming is bounded and consumer cancellation stops
production. Session-authored content is preserved; infrastructure credentials and
provider-private continuation are excluded by typed ownership. TUI destinations
remain client-local and never appear in export RPC parameters. See
[Session archive export](session-archive.md) for the tested contract.


## Exact read-only Subagent history

Parent AttachmentTarget → addressed live parent runtime → native SubagentRegistry
→ exact AgentId → owned child Conversation is the only child transcript
lookup chain exposed by App Server. Conversation IDs alone confer no authority.
Existing-only read access cannot create a child Session or recover/start a child.
Canonical content and completed-response facts come from the child's durable
store through the shared transcript reader, never parent status/activity.
Selection and page generations plus attachment epochs fence all TUI child reads;
reconnect rereads authority and Esc mutates only presentation. Root-routed HITL
and existing lifecycle/control surfaces remain the sole control owners.

## Activation publication and child answer ownership

Activation identity consumption precedes executable authority. The storage owner's
namespace lock spans private allocation, durable ordinal consumption, complete
lease/receipt initialization, and atomic publication. Recovery acquires that same
lock before sealing private allocations; it cannot release a live initializer's
obligation. Private/abandoned identities remain consumed. Published names require
exact lease, receipt, identity and continuation proof even after an initializer
error. Proof locks remain held through existing durable/in-memory settlement.

An ordinary child result belongs to its concluding terminal AttemptId and that
attempt's final canonical Assistant MessageId. History supplies context only;
missing terminal Text fails explicitly. Neither earlier narration nor refusal-
discarded provisional text supplies a substitute. Workflow output-latch success
and late-cancellation ordering are independent of ordinary answer extraction.

Domain wait/admission/settlement lifetime is not transport failure. Typed
method policy leaves those responses pending within separate finite capacities;
ordinary RPCs stay bounded, controls and inspection remain available, real response
loss stays explicit, and abandoned waits never cancel or automatically replay.
The TUI owns one pending explicit Agent message submission per attachment;
retaining its draft never authorizes a second request. Late results cannot clear
new typing. Its request coordinator reserves finite, separate wait/admission/
control/RPC capacities totaling the server's connection bound.

## Recovered activation containment proof

A child acquires its mandatory incarnation lease before composition. Only native
runtime Quiescent may produce its exact activation/conversation receipt. Recovery
needs the receipt and exclusive lease acquisition; either alone is insufficient.
The registry owns explicit unresolved activation IDs, a bounded startup probe,
Goal-idle reconciliation and a shutdown-joined completion watch. Expiry leaves
unavailability and later-open reconciliation, never invented settlement.
`SubagentPhysicalSettlementProven` discharges the physical obligation without
rewriting Interrupted, canonical content, activation provenance or accepted input.
Receipt evidence is retained through the durable commit and until Session deletion.
A concurrent reconciliation pass cannot discharge another pass's exact claim.
Native lease release is necessary but idle requires the owning pass's durable
proof and in-memory settlement cut; shutdown joins that reconciliation owner.

Stopped-supervisor observation uses waitid's WSTOPPED with WNOWAIT, including on
Darwin where WUNTRACED is a different waitpid-only flag. The observer never reaps
terminal status owned by the dedicated result collector. Filesystem identities
remain valid platform paths; binary output and non-path argument payloads remain
opaque bytes through supervised collection.

Recovered reserved generations participate in the same proof owner. Unproven
rollback is an open resource obligation; only later exact native proof may commit
proven RolledBack with the original Agent, activation and origin. Physical proof
wakes the existing idle coordinator without enqueueing or replaying content.
Finite Workflow terminal facts persist physical proof too; recovery must neither
replace it with false nor infer it from terminal naming or workspace disposition.

## Image Tool and Bash presentation (#412)

See [the image and Bash contract](image-reading.md) for effective capability
intersection, Attempt-frozen publication, managed image ownership, provider
transport, text-only history projection, and presentation-only Bash descriptions.

### Image input capability across protocols

Effective Image input covers both canonical User and ToolResult image content.
Anthropic Messages, OpenAI Responses and Chat Completions advertise that same
capability. The frozen model declaration remains authoritative. Chat follows the
extended OpenAI-compatible/vLLM multimodal Tool message contract; endpoint
incompatibility is a provider error, never a capability downgrade or synthetic
User fallback. All adapters consume the same newest-16 request projection and
Conversation-owned immutable PNG snapshots. See [image reading](image-reading.md).

## Web authority retirement and Workspace display demand

- A selected cold Session draft may recover its executable route after explicit
  observation refresh on the same connection generation. Shell publication only
  observes the Lifecycle's existing recovery/control proof; it cannot issue an
  Open or replay a failed or uncertain Attach. A pending preparation, cancelled
  selection, newer target or changed authority cannot inherit that publication.
  Draft text and local files stay with the selected logical draft; observation
  recovery alone sends no submission intent or user input.
- `WorkspaceAuthority` owns Product Host authority scope — the Host process
  `authorityId` bound to the catalog's normalized endpoint — and its invalidation
  epoch; a change of either retires every observation and proof. Fresh Workspace
  admission observes that scope, reads native Session cwd and classifies the exact
  root with the captured Host ID. The admission linearization read is a fresh Host
  classification of that exact captured cwd under the current authority and
  normalized endpoint, made while holding the bounded native dispatch reservation:
  a root deleted (`unavailable`) or replaced by another physical directory
  (`denied`) under an unchanged Host process sends nothing. Send then requires that
  Host epoch, native generation and endpoint, navigation and injected admission
  callback all remain current. A late old-Host success or failed final validation
  cannot dispatch attach/fork/submission intent. The callback and Product Host identities are
  distinct. Native Session cwd is fixed at creation on every App Server path, so the
  captured cwd is the operation's cwd.
- Product Host validation is bounded and cannot starve native control: at most two
  validations hold their bounded dispatch-lane reservations at once, waiting ones
  hold nothing, and each
  retirement releases its reservation exactly once. Cancellation never waits for a
  Host read or its deadline.
- Session metadata has a separate two-position lane for session/read,
  session/settings and thread/start. Reads are inert catalog operations;
  creation authors durable identity without initializing MCP. Attachment lifecycle
  waits have their own 32-position lane, using the existing external attachment
  bound; a thirty-third local request is refused before ID allocation or send.
  Neither six nor 32 cold attachments can starve fresh node/cwd reads, first
  Session creation, ordinary RPCs or control submission intent. Web metadata
  shares the existing bounded 64-request queue and starts its 30-second response
  clock at actual send. TUI retains its existing response-clock policy.
  thread/resume has no generic Web response clock: pre-submission preparation
  remains unarmed, and the native absolute submission-readiness deadline governs
  its MCP wait. Actual response loss preserves correlation and mutation uncertainty.
  No cwd authorization cache is added: Host scope and exact-root classification
  remain fresh at final dispatch. The total connection bound is 50; native process
  admission uses max_connections times 50, with noncontrol limited to times 48.
  Outbound fairness bounds ready-input delay to 50 response completions plus 51
  observations.
- `WorkspaceAssociations` owns display projection only and consumes authority
  retirement. It never invalidates operation navigation. Selection changes bounded
  demand without catalog invalidation; only newly unsatisfied cwd identities need
  classification. Cached display evidence is neither authorization nor a prerequisite
  for operation correctness.

- Native process identity does not establish durable-store identity. Replacement
  fences active Session/attachment and continuation authority before reading reused
  IDs. Old uncertain deletion and committed cleanup/durability obligations remain
  attributable in bounded detached browser evidence, never replacement admission.
- Browser acknowledgement removes evidence only; it is neither native settlement
  nor a replay. Same-authority reconnect retains fresh deletion verification.
- Workspace registration invalidation does not complete Session classification.
  Explicit unregister cannot be undone by a stale success or failure; only a complete
  current Host classification establishes the new classification observation.
- The single bounded Workspace display owner projects current page, selected
  off-page Session and catalog/connection status separately from inactive cached
  evidence. Retained evidence grants no operation authority. See
  [Workspace ownership](../web-console/WORKSPACES.md) and
  [connection ownership](../web-console/CONNECTION.md) for bounds and precedence.

### Exact message reading positions

A message-positioned conversation window is resolved from the attached native
store, under its read cut, by canonical MessageId. It returns the exact native
transcript cursor and no invented Turn identity. Read failures cannot substitute
a nearby message. Client attachment and navigation fences must survive through
window publication and the viewport anchor commit.

### Attachment input admission

An over-limit attachment input is rejected before guidance tickets, mailbox
writes, activation identity/reservations, preparation or accepted/delivered facts.
The shared message-domain limit is eight attachments per input; attachment-only
input remains valid. Session receipt ownership and upload storage checks precede
conversion into trusted references and remain separate from Runtime admission.

## PR #477 bounded planning and historical provenance review

Historical Checkpoint Derived content requires nonempty canonical or Checkpoint
provenance. Core compilation rejects source-free bodies even with a Summary label;
durable commit validates the immutable closure before any content/head/activation,
completion or receipt insert. Parent-only provenance remains valid and prior matching
receipts retain their existing recovery ordering. Request-only synthetic input is
outside this historical rule.

Default Summary planning renders history once. Exact monotone whole-request prices
from `DefaultTokenEstimator` support complete binary interval selection without
per-message rounded token sums: deleting a prefix with fixed core inputs cannot
increase primary/recent prices. Summary chunks are priced separately. Primary
image/upload capture freezes validated resources for the logical generation;
Compaction capture freezes its own resources for the operation lifetime. Shared upload-then-image
materialization preserves surviving message bytes under prefix deletion: newest-16
cannot promote an older omitted occurrence whose sixteen newer occurrences survive.
Historical-only and complete-primary image unions are frozen separately for slot
coverage. Nonnegative immutable PNG occurrence charges preserve monotonicity.
Candidate prices perform no resource reads; final request staging uses the same
capture and still validates complete frozen input before request-start admission.
Unknown, corrupt, unauthorized or excessive required resources fail explicitly.
Arbitrary estimators retain their independent, unpromised search contract. Choose the largest feasible boundary retaining the
keep-recent target, otherwise the earliest feasible fallback.

Arbitrary estimators receive at most 64 descending complete-boundary queries. A
preferred validated fit is conclusive; without it, only an exhaustive search can
select the fallback or prove `CannotFit`. Unexamined candidates yield the distinct
`SearchIncomplete` outcome, never inferred infeasibility. It admits no Summary or
Checkpoint. It can be deferred only for eligible proactive work whose complete
frozen request fits H; otherwise it settles as runtime compaction failure, even
after actual provider overflow. Production planning bounds materialization to O(B log N), generic
planning to O(64 B), with one O(N log N + B) preparation pass and O(N + B) retained
memory. Cooperative yields observe existing Agent cancellation between full estimates
and before Summary admission. Canonical facts, request starts, commit grants and
SQLite COMMIT remain owned by their existing authorities.

Projection History pagination retains prior activation/item pages. Stable identities
prevent overlap duplication; Session lifetime and current selection tokens prevent
obsolete asynchronous responses or errors from changing current inspection. Later-page
errors preserve valid history and allow retry at the unchanged cursor.

## PR #477 final request and historical-read contracts

- Every newly prepared semantic primary request passes complete adapter-owned translation
  and native replay preflight before exact input freeze and durable request-start arbitration.
  Ordinary transient retries reuse the validated current frozen version. Continuation retirement
  requires successful replay preflight; no native signatures/encrypted units are manufactured.
- Frozen Tool wire associations use the same request-local labels as adapter encoding. Physical,
  projected and request occurrences remain distinct. Covered stored-continuation input is not
  retransmitted; the transmitted suffix retains its actual native correlation. Unsafe opaque
  native relabeling fails explicitly before request start.
- Published Projection history is selected in durable SQL by destination installation or local
  completion Journal eligibility before candidate JSON admission/decoding. Page records and
  continuation existence share one short native read snapshot. Detail admission applies the same
  cut before hydration. Future candidate bytes/corruption cannot affect an independently valid
  historical page; corrupt eligible content fails explicitly. Runtime Client only presents results.
- Default input cost counts the bounded neutral Tool semantic projection and excludes execution
  duration/exit metadata, Workflow/delivery/Artifact metadata and discarded content/diagnostics.
  Visible status, managed continuation and ordered media remain priced. This message-local
  normalization preserves whole-request monotonicity over frozen media; generic estimators retain
  conservative `SearchIncomplete` semantics. Canonical bodies and dependency digests stay intact.

Fully native-covered Tool associations have no current wire field and therefore no
invented wire ID. Nullable `wire_id` distinguishes absence from explicit correlation;
transmitted stored results use actual accepted native IDs. Stateless/full replay IDs
match the adapter's relevant wire segment, independent of covered historical occurrences.
Ambiguous duplicate unresolved wire IDs are rejected before detached wire mutation.
This required observation change is carried by App Server v50 and Runtime Client v80.

## PR #477 bounded activation header integrity

Historical eligibility never parses activation JSON. SQLite schema 60 normalizes publication
coordinates with bounded scalar reads and an independent checksum. Existing committed Journal
completion facts anchor local activation selection; immutable installation prefix metadata
anchors destination J0 visibility. Source Journal positions remain origin metadata.

Page IDs form a contiguous prefix through the eligible frontier. Exact-ID reads, immediate
predecessor checks, indexed frontier/boundary checks and immutable payload cross-checks reject
hidden or missing required records without scanning the whole timeline. A later malformed or
oversized activation JSON, or a damaged payload digest, is not read/hashed/decoded by an earlier
historical observation. Page content and continuation share one short native SQLite snapshot.

Integrity is scoped: accidental selector changes, selected content/digest mismatches, missing
requested predecessors and independently inconsistent completion/installation facts fail
closed. Checksums do not prove authenticity against coordinated modification/rechecksumming
of authoritative metadata. Untouched out-of-page ancestors are validated when requested or
when required by lineage/dependency closure; no stronger global audit is implied by one page.

### Current projection publication and page admission

- `projection_head` is a selection pointer. Current reads and new request-start
  transactions require exact agreement with the latest committed completion Journal
  authority and immutable inherited installation prefix, using bounded indexed reads.
  A stale, missing, future or corrupt pointer fails; the store never repairs it or
  substitutes another checkpoint. Historical eligibility remains independent of it.
- Timeline admission and cumulative deduction count the same complete compact stored
  record encoding, including its envelope and fingerprint. A later record that cannot
  fit is deferred without body decoding; a first record that cannot fit fails. A streaming
  length cross-check rejects inconsistent stored encodings without a second JSON copy.
- Checkpoint fingerprints are fixed 64-byte lowercase hexadecimal text. SQL gates
  their length and encoding before allocating owned metadata in candidate, parent
  provenance and receipt readers. Other adjacent digest fields retain fixed-length
  preallocation gates and content-integrity comparison. These checks detect independent
  corruption, not coordinated forgery of authoritative facts and checksums.

## Model request ownership

- Every physical request has one authoritative owner in its Started fact.
  Completed/Failed repeat that owner and must agree with the original fact and
  mandatory transactional indexes.
- Agent starts retain their exact Snapshot/native selected-input/Context
  transaction and P/U/C rules. Auxiliary starts require an active Call and
  sequential request ordinal; they cannot fabricate Agent execution or primary
  publication authority.
- Final physical request and Call outcomes commit atomically. Zero-request
  cancellation settles only the Call. Generic Journal append cannot bypass
  these specialized transitions.
- Exact confirmation compares committed facts and required indexes. Missing
  optional observation material is independent. Ordinary absence remains
  Unknown; definite rollback evidence must come from an actually closed write.
- Owner filtering precedes recovery mutation, native query limits, aggregation,
  occupancy, predecessors and subagent activity. Auxiliary facts never consume
  an adopted Agent answer obligation.
- Purpose, activation cause and opaque consumer business references are bounded
  attribution, not a closed list of products or execution permissions. Native
  Compaction/Human references retain independent integrity checks at admission.
  A business source may postdate frozen input; selected input references may not.
- Full native input cuts remain distinct from Journal-only audit cuts.
  Fingerprints do not reconstruct missing prompts or generated output.
- Complete archive validation selects dependencies at its captured native cut and
  releases each bounded local audit closure before reading the next. A live
  materialization budget is not a limit on retained lifetime history.
- Local audit survives for the Conversation lifetime. Inherited source audit is
  separate from local execution, admission, quota and correlation. History
  overlap alone does not create a Summary generation dependency.
- A new local checkpoint's Summary generation dependency requires successful
  physical generation and a completed local Call at its declared Journal cut.
  Historical inspection and inherited source audit retain their captured open
  or failed outcomes without authorizing a new checkpoint commit.
- See [Auxiliary request facts and inspection](auxiliary-execution.md) for bounds,
  uncertainty, source ownership and validation.

## Scheduler temporal ownership

- An occurrence fires only when its trigger receipt, revision advancement and
  ordinary durable inbound or pinned Workflow Accepted request commit together.
  A timer observation is not admission.
- Scheduler never calls ModelAdapter or appends canonical history. Runtime-origin
  scheduled messages confer no Human mutation grant.
- Cold StorageOnly and runtime writers share one registry slot per conversation.
  Runtime residency remains a separate per-Session constraint. Writer absence
  requires explicit connection closure and allocation release; an uncertain
  retirement cannot be replaced or treated as absent during deletion.
- Native pending correlation owns outstanding-target capacity across schedule
  updates, deletion and display pruning. One outstanding target per schedule and
  at most 256 per conversation are checked inside the admission transaction.
- Stable command receipts preserve the first successful relative-time decision.
  IDs are never reused and no-op mutations do not consume a revision. Human
  request scopes share at most eight committed mutations; retries, deletion and
  retention cannot reset or transfer the persisted budget. A backend authority
  value is not proof of a live root Human request.
- Discovery reads are bounded, cancellable and physically counted through actual
  release. Unavailable sources retain last-success facts; live catalog authority
  alone removes membership. Per-conversation hints and periodic finite passes
  preserve progress even when notifications are lost. Cron uses pinned calendar
  policy and preserves committed UTC candidates across timezone-data changes.
- Workflow Claim is a unique native execution capability. Required node receipts
  precede effects. Reopen/reconcile never replays a Claimed graph; missing native
  physical proof retains its capacity, resource ownership and deletion blocker.
  A recovered result is OutcomeUnknown, never a fabricated successful Return.
- Tool effects consume explicit invocation-owner physical certainty. Ordinary
  OutcomeUnknown completions and settlement-control guard failures remain
  unproven. Semantic cancellation/timeout/unknown status survives Tool, Model,
  Agent and Parallel wrappers and remains independent from physical proof.
- Name/timing-only Workflow mutations preserve the full pinned target and inputs
  through the native metadata command, including cold control without composing
  execution. Target replacement requires explicit native Workflow preparation.
- An uncertain client command keeps its original ID/payload across discarded
  drafts and view remounts. Explicit recovery remains available independently of
  the editor; an unchanged read cannot release an admitted unknown operation.
- Scheduled Workflow/interaction origins name the durable start directly and
  contain no synthetic Attempt, ToolCall or turn. Human model mutation authority
  is borrowed only from fresh native root request scope; Runtime input preserves
  that scope without replenishing its lifetime eight-mutation budget.
- Enabled schedules and nonterminal Workflow starts block Session deletion, and
  schedule generation participates in delete-preview authority. Fork/clone do
  not copy definitions, starts, receipts or temporal control authority.
- Drain closes the final Scheduler commit gate and joins driver/read/storage/load
  ownership before reporting quiescence. See [Scheduler](scheduler.md).

## Classification and BTW delivery invariants

Original admission scope, current controller and result reservation precede native transfer. Closure and registration share a fence. Exact local correlation never authorizes replay; negative confirmation requires closed original admission, joined physical writes and authoritative absence. Read/discard/expiry cannot release an executing Call permit or a response copy before physical disposition. Observation loss is independent of native cancellation. Domain acceptance, durable settlement and displayed completion are separate facts. [All enforced component limits and ownership points](auxiliary-consumers.md) are part of this contract.

A failed preparation returns its public admission error only after the native
owner has released its result reservation, active generation entry, physical
Call capacity and lifecycle admission. Successful admission still returns at
confirmed `CallStarted`, without waiting for inference or retirement.

## Workflow Model invariants (Issue #496)

- Each concrete Model visit owns one logical, tool-free Auxiliary Call through
  the ConversationRuntime's existing Executor. Technical retries remain inside
  that identity and reuse the frozen model, prompt, bindings and output contract.
- The invoking Attempt supplies model/registry/Profile authority. Later source,
  Session or capability updates cannot change pending node selection. Offline
  checks do not resolve credentials or fabricate Session-follow readiness.
- Text commits the exact final string; JSON Schema commits only a locally
  validated object. There is one declared output union and derived reference
  schema. Refusal, no text, tool proposal, truncation, schema mismatch and byte
  overflow produce no local node value or successor execution.
- Cancellation before Call admission prevents model dispatch. After admission,
  cancellation requests the existing owner's physical settlement; dropping a
  graph waiter cannot release its descendant lease or Call permit early. The
  final local commit is fenced against cancellation. Unknown settlement remains
  OutcomeUnknown and cannot become a successful or proven-cancelled node.
- Capacity waits subscribe before reservation, are bounded by the Workflow
  deadline and propagate cancellation. Model nodes use ordinary general
  Auxiliary permits, never Agent slots or Compaction-protected capacity.
- Worst-case expanded Model demand is at most 256 independently of Agent and
  step limits. The 64 KiB value and 4 MiB aggregate retained-byte limits remain
  authoritative. Parallel joins every keyed settlement before its parent settles.
- Prompts and generated outputs never enter incidental diagnostics or a second
  transcript. Node observation exposes only a bounded Auxiliary CallId link.
  The outer Workflow Tool publishes its ordinary single canonical ToolResult.


## Selected-Workspace draft MCP ownership (Issue #504)

- Before the first Send, one native connection owns at most one transferable
  unsent draft. Selection starts only its effective configured Root/enabled-Workflow
  MCP demand. No Session/catalog row, canonical input, upload receipt, provider
  request, Agent execution, or Python build is created.
- A scope supervisor coalesces replacement intent. Superseded pending and ready
  resources are cancelled and physically settled before unsent replacement work
  starts. Global source reservations include live ready and retiring generations;
  unknown settlement retains capacity and truthful failure evidence.
- Preparation has no owner elapsed-time deadline while the draft remains owned.
  Synchronous native receipt of actual `thread/start.submission` captures the
  original monotonic Send timestamp, before any configuration, capacity or
  MCP-dependent wait. One effective positive `mcp_startup_policy.wait_timeout_ms`
  (default 15000, CFG3 whole-object precedence) covers the complete initial batch.
  Handoff, fallback, waiters and reconnection cannot restart or extend it.
- Sealing a submission reservation, committing durable creation, validating and
  transferring resources, attaching, committing a capability candidate and
  accepting input are distinct boundaries. Unknown creation or first-message
  outcomes are never replayed. Creation acknowledgements survive later failures.
- Submitted loading ownership and creation capacity conversion register under the
  catalog publication lock before list/attach visibility. Creation never overwrites
  another runtime owner or deletion fence. Terminal initialization failure remains
  a retained result until explicit recovery; automatic attach cannot retry it with
  an unarmed or renewed clock. Proven WriterAbsent failure receipts consume no
  physical residency slot or per-Session node claim. They are held separately from
  the Loading/Loaded/Unloading registry, keyed by exact Conversation. A cold branch
  may load its selected node; default retry resolves the current catalog node
  rather than a previous failed node's claim. An explicit selector recovers that
  exact node without publishing catalog focus. Every failed-to-Loading recovery reserves capacity under
  the same registry lock; loading, loaded and unproven retirement owners stay counted.
  A WriterAbsent failure receipt permits cold committed history and trace-detail
  reads without clearing its error, loading a runtime or replaying input. Loading,
  unloading and invalid live read cuts retain their existing fences.
- Actual admitted Workspace identity and selected effective bindings, including
  captured credentials, are compared after capacity queueing and after readiness
  waiting, immediately before transfer. Model-only changes that
  preserve those inputs reuse the physical work. Mismatches settle and use normal
  initialization under the original clock without importing pending authoring.
- Cancellation, scope close and one-shot validated transfer serialize under the
  same scope mutex. Cancel wins: resources cannot be consumed. Transfer wins:
  stale draft cancellation or disposal cannot reach Conversation-owned resources.
  A still-pending discovery keeps its already-armed deadline after transfer.
- Transfer carries physical connection/discovery ownership, invalidation epochs,
  lifecycle counts and retirement obligations. It grants no execution authority.
  Existing complete candidate validation and commit retain their exact meaning;
  optional Root outcomes are isolated, affected Workflows are disabled with diagnostics,
  and frozen child contracts remain strict.
- Dropping an RPC waiter is not settlement. Native creation/loading jobs and
  physical preparation tasks retain their owners. Source reservation release
  requires either a validated ownership transfer or proven physical settlement.
  App Server drain joins ephemeral preparation and resident runtime settlement.
  Repeated close or Drop after settlement cannot restart supervision or invalidate
  the server's proven drain completion.
- Web application-lifetime intent follows XState draft navigation and fresh
  Product Host authorization. Component remounts do not supervise resources.
  The exact first-submission Session/binding remains owned through creation ACK,
  Settings and same-Session selection while validated transfer is pending.
  Workspace changes retain text, ordered File objects and valid model intent;
  unresolved first-submission ownership cannot silently retarget them. Definite
  rejection or explicit discard without a known Session releases the seal for a
  new native generation. Discard for a known Session only retires its preparation.
  If Settings retired route publication before creation ACK, admitted input permits
  a later New Conversation. The next draft after admission or known-Session discard
  always gets a fresh binding through both draft and Workspace-picker entry points.
  Background
  preparation introduces no visible label, banner, spinner, notice or timer.


## Workflow file and authoring invariants (Issue #510)

- Complete source revision/CAS includes editor metadata. Lost-response recognition
  compares the exact complete canonical candidate, never an executable digest.
- Program identity includes model-visible schema descriptions and excludes editor
  titles, notes, layout and order. Admitted programs never change with later files.
- Optional bounded presentation does not consume executable budgets or enter model
  context, history or journals. Malformed metadata and retained orphan warnings
  have presentation-specific diagnostics; no authored content is silently erased.
- Candidate analysis exposes declarations independently of successful compilation.
  Compiler-owned scope intersections, required-field resolution and type proof
  remain authoritative; unknown/pending facts are never execution admission.
- Compiler and analysis joins intersect unique Block-local producer identities.
  Every predecessor must contain a producer; schema self-assignability is not a
  presence requirement. Consumer checks separately prove destination compatibility.
- Consumer identity includes Block and authored field. Parent projections, child
  `args`, Loop `result` and downstream aggregates retain their native scopes.
- Result adoption requires the exact target, authority, document, edit generation,
  consumer and query. Controlled deferred completions prove stale-result refusal.
- One file owns authored positions; completed drags are atomic document history
  edits. Browser coordinates are removed. Viewports remain personal preferences.


## Workflow visual authoring invariants (Issue #511)

- XState owns one complete native editing document and history. The renderer,
  inspector and ELK are projections or commands, never competing authorities.
- A structured Block path, view kind and local identity uniquely address each
  view. Synthetic Starts, lanes and notes never consume executable node capacity.
- Connection and insertion commands enforce owning Block and native ports.
  Moving a frame preserves children-relative coordinates and lexical ownership.
- Schema field rename changes only provably corresponding structured paths,
  required fields, constructed keys and owned display order; task/literal text
  and whole-value references retain their meaning.
- Copy/paste admits bounded closed transport shapes; owned subtrees, notes,
  metadata and internal references are remapped atomically. Unapplied fields
  refuse export; cross-scope external references refuse paste.
- Completed geometry/layout is one metadata transaction. Layout never changes
  executable values/edges, moves manual notes or overwrites a newer generation.
- Every deferred field retains exact text through selection, disclosure,
  container navigation, rename and history; deletion detaches rather than loses
  it. Save/Check cannot submit while unapplied input remains.
- Editing and analysis start no Tools, provider calls or child execution. Native
  execution of the shared authored fixture proves keyed joins, both Loop exits,
  private arguments and absence of author-only note text from runtime snapshots.

## Disposable managed output ownership (Issue #520)

- The actual returned filesystem locator is a short absolute path beneath the
  OS temporary root. Foreground spills and background streams use the same
  storage owner, with distinct allocation/acceptance lifecycles. No provider or
  client synthesizes paths.
- Exclusive directory/file creation, bounded collision retries, private POSIX
  modes and descriptor-relative operations prevent overwrite and symlink
  redirection. Issued names stay consumed within an allocator; restart or
  external namespace removal or lost ownership proof lazily starts a fresh namespace,
  never repairs or aliases old output. A temp root inside the workspace is an
  explicit configuration conflict.
- Trusted Conversation-local bindings, rather than canonical history strings,
  establish cleanup authority. They retain original roots across restart and
  participate in the deletion ownership revision. Active stores and writers
  retain ConversationAccess even if the OS unlinks their paths.
- Published output survives turn completion, Session switching, runtime drop and
  normal exit. Later OS removal is honest unavailability, not corruption of
  canonical history. Complete records capture-time retention; later cleanup does
  not change that record. Current allocation/write failures still fail explicitly.
- Session cleanup runs under committed deletion and Conversation exclusion,
  before private metadata is removed. Missing namespaces are idempotent; other
  errors remain cleanup-pending. Cleanup durably records and confirms a no-replace
  move into a product-owned private retirement arena before deleting content.
  Unconfirmed entries share live/restart validation and no-replace restoration
  for every validation error; a later public occupant keeps both entries pending.
  The arena retains its marker; confirmed private slots can finish after marker
  unlink and process death. Final removal never re-resolves the public locator.
  Shared arena bindings contain no output index and remain outside the Session
  cascade. Fork/clone history grants no source deletion authority and archives
  omit auxiliary files. No global sweep, spill registry,
  reference counting, compatibility path, or full-output reconstruction exists.

See [the storage and lifecycle contract](issue-520/README.md).


## Large local resources (Issue #527)

- Skill bodies and assets have no discovery byte ceiling because discovery never
  reads them. The YAML frontmatter prefix is bounded to 2 MiB to bound malformed
  input, with cancellable 4 KiB read-ahead. Only a normalized validated definition
  affects SkillVersionId; source/location facts are compared separately. File and
  directory symlinks may point outside either collection; broken links and cycles
  are skipped. Body and resource access belongs to ordinary Tools under their
  existing authorization rules.
- Managed Python authorization freezes disk-backed bytes, declarations and
  identity together. Later path edits cannot alter that source object. Capture
  and installation use fixed byte buffers, with no eager whole-package vector.
- Non-Skill source capture uses complete content revisions. A length/mtime marker is never
  proof that accepted large resources are unchanged. Incomplete inspection is
  explicit and cannot certify equality or publish a silently unverified capture.
- Workflow serialized source and normalized expanded document must each fit
  16,777,216 bytes, inclusive. Either dimension can independently reject a
  document. Graph/node/depth, editor, value, context and decoder safeguards
  remain independent; source admission does not promise arbitrary execution
  payload or model-context capacity.
- Workflow file data crosses v80 control records through native-owned document
  scratch and 65,536-byte chunks. A ready scratch document is neither a partial
  source file nor a source commit. Only the existing revision-fenced source
  transaction publishes the complete canonical file with one atomic replacement.
- Full Workflow check reports use read-only native content references and bounded
  chunks, preserving complete schemas and Explain without a source/candidate byte
  cap. Report and candidate capabilities are distinct; they share connection
  capacity/expiry and close ownership, never source-write authority.
- Queued analysis rechecks generation/query ownership before encoding and scratch
  admission, including before Workspace Host dispatch. Superseded waiters perform
  no upload; started work settles before admission returns. Tool catalog cache
  verification retains request ownership and listing capacity until physical exit.
- Missing required Python package members reject before backing-file capture or
  asset reads, while preserving invalid winning-candidate identity and shadowing.
- Package hashing/copying observes cancellation between bounded chunks. Async
  owners await blocking I/O and subprocess settlement. A cancelled preparation
  cannot become a usable Ready candidate. Pre-publication failures clean private
  staging; cleanup failure is reported with the existing storage owner retaining
  responsibility. No dropped waiter is a physical completion proof.
- File-byte admission is independent of model projection, preview, complete-read,
  archive expansion and transport budgets. The retained policies are enumerated
  in [the resource-limit inventory](resource-limits.md).

## Shared App Server control and Host callbacks

One native Conversation coordinator remains the writer for all ordinary clients.
Thread IDs name exact native Conversation lineages; Turn IDs name native Attempts.
Input admission, native configuration CAS and capability freeze retain their
existing linearization points. Steer and interrupt name an exact active Turn;
explicit queue entries remain in the native mailbox for the next Attempt.
Disconnect fences only connection-owned resources and never cancels accepted work.

The bounded callback broker owns ephemeral correlation, not execution or history.
One first valid eligible response/error claims a pending request under its native
liveness/cancellation fence. Domain-invalid answers cannot reopen arbitration.
Multiple Host handlers may perform external effects; only one canonical result and
continuation are authoritative. Remote cancellation does not prove external work
stopped. Native recovery preserves OutcomeUnknown and never replays a Host effect.
See the [identity/method/owner/test matrix](app-server/shared-control.md).

Thread runtime status never grants execution, settlement or residency authority.
Native activity includes physical task tails and unresolved execution owners;
callback claim/cancellation acknowledgement cannot clear them. Human flags fold
logical native Interactions, independently of subscriber count. Native fault
visibility cannot prove owner release. Revision/incarnation fences prevent old
reads or delayed notifications from replacing newer status, and transport loss or
observation gaps display unavailability rather than fabricated idle. Bounded
read repair never loads a cold runtime or repeats semantic work. See the
[status ownership matrix](app-server/shared-control.md#thread-runtime-status-v85-amendment).

## Workflow run snapshot identity, publication, and read authorization (Issue #552)

- **Admission-bound immutable snapshot.** `WorkflowProgram` captures
  `WorkflowRunDefinitionSnapshot` from the exact parsed bytes at resource admission
  and compile time. Executable `program_digest` remains strictly independent of
  `source_revision`, `has_source_presentation`, and `editor` layout coordinates.
- **Single-transaction run start.** `JournalStore::publish_workflow_start` commits
  `WorkflowStarted`, content-addressed `(workflow_id, program_digest, source_revision)`
  definition chunks (<= 65,536 bytes per chunk, 16 MiB document bound), and
  `workflow_run_snapshots` (`ON DELETE CASCADE` on `events(sequence)`) atomically;
  ordinary `append_event` refuses `RuntimeEvent::WorkflowStarted` so starts cannot
  bypass snapshot capture, any write failure rolls back all four tables cleanly, and
  optional observability failures never alter execution outcomes.
- **Cut- and conversation-authorized reads.** Live (`conversation/workflowRunSnapshot*`)
  and cold (`session/workflowRunSnapshot*`) snapshot reads enforce
  `run_id.conversation_id` equality, `ObservationReadCut` (`committed_sequence <=
  cut.read.journal`), chunk bounds (`1 <= limit <= 65_536`, `offset <= byte_length`),
  and SHA-256 verification before decoding. Missing or pre-cut runs return `null`
  with no fallback to mutable `.agents/workflows/<id>.yaml` files.

- **Observation remains observation.** Run lookup, snapshot reads, trace paging,
  exact selected-visit lookups (`conversation/workflowTraceNode`, cold
  `session/workflowTraceNode`), `TraceInspectionContent::Workflow` root identity,
  selected I/O and child navigation reuse native inspection authority without
  scanning runs, reading eager I/O bodies, preparing or replaying a tool/model call,
  or appending a second status journal. Historical unsettled states need an exact
  current run and instance to claim a live owner; absent/malformed identities remain
  incomplete, `WorkflowStarted`-only roots never fall back to `nodes[0]` or disk
  source, and old-cut selected headers never leak across cut advancements.
- **View and authoring ownership are separate.** Run Canvas has no editor actor or
  save port. Conversation, attachment, activation, cut, visit and reader
  replacement retire callbacks and fence held successes, held errors and lazy reads.
  Status/paging updates preserve camera and focus;
  explicit current-owner closure alone may restore the opener.

## Execution boundary invariants (Issue #576)

Per the [execution-protocol ADR](execution-protocol.md), for the isolated
local Execution Protocol over Unix sockets:

- **Uniqueness is per `Binding`, not per `Session`.** One binding admits at
  most one `Live` connection; arbitration is barrier-provable, and a
  `Detached` binding answers an otherwise valid further Hello with `RecoveryRequired`
  until #577's live-instance recovery proof exists.
- **The handshake is one absolute deadline.** `LOCAL_HANDSHAKE_TIMEOUT` (5 s)
  is armed once at accept entry (server) and once on the established socket
  (client), covers the Hello read/write, arbitration, admission delivery and
  verification, and `finish()` restoring blocking mode — never re-armed
  per byte, per record, or per operation. The server re-checks the deadline
  inside the binding mutex immediately before `Reserved → Live`: expiry
  before the commit leaves the binding `Reserved`; a committed connection
  whose admission delivery fails or expires is disconnected and shut down,
  leaving the binding `Detached`.
- **Authentication precedes identity.** The credential verifier runs before
  any field probe; wrong-field Hellos never consume `Reserved`, and a clean
  EOF after a successful handshake never permits credential replay.
- **Requests never bypass the gate.** Only typed exchanges exist (`Ping`,
  `ReadRange`); the request is encoded before the binding mutex confirms the
  connection is still live, so an unencodable request touches neither binding
  nor wire, and a revoke that wins the mutex first denies the exchange. Any
  transport failure, truncation, malformed or unexpected reply retires the
  stream (disconnect + shutdown) — it is never reused with untrusted reply
  accounting.
- **Confinement is descriptor-relative.** The client opens the workspace root
  once through `PackageDirectory::open` and serves only normal-component
  bounded reads and queries; `..`, absolute paths, and special files have
  no addressable path, intermediate symlink components are refused while a
  leaf symlink's own metadata is reported never followed, and a path
  replaced between the two open/verify calls is
  an `AlreadyExists` conflict, never silently followed.
- **Session claims are process-owned, once, and fenced by residency.** The
  manager admits an execution claim only under the catalog visibility cut
  and the residency mutex together — never on endpoint status — prepares at
  most one endpoint per Session (a concurrent claimant fails explicitly), and
  returns the identical endpoint to every later claim. Deletion and drain
  fence the claim and revoke the binding; a closed claim is never recovered,
  and endpoint teardown never runs under a registry or residency mutex. An
  endpoint admits at most one Client connection — stored once, never
  replaced — and serializes each synchronous typed exchange: a concurrent
  dispatch is refused as busy rather than queued, and only the binding's
  live-connection gate, evaluated at send time, authorizes bytes on the
  wire. When the App Server composes it explicitly
  (`--local-execution-session`/`--local-execution-workspace`), the Client
  is a Server-owned child — spawned only as the trusted sibling
  executable with an empty environment, admitted before transport
  readiness, and killed-and-reaped on launch failure and inside the
  drain deadline; no retry or replacement ever occurs.

## ConversationRuntime boundary ownership (Issue #606)

- **One foreground source of truth.** The coordinator owns a single typed
  `ForegroundSlot` (`Idle`, `Attempt`, `ManualCompaction`, `Scheduled`,
  `Poisoned`) inside `CoordinatorState.foreground`. Every ownership question —
  who holds the lent `ConversationState`, whether an idle claim may proceed,
  whether the slot is fenced — reads that one variant; there is no second
  foreground fact, no implicit inference from task liveness, and no
  `ConversationState` ownership outside the slot. `ManualTailState`
  (`None`/`Pending`/`Joining`) lives in the same `foreground` group under the
  same coordinator lock, so a claimed-but-unjoined manual compaction can never
  be misread as reaped, and reclamation is installed before the lock releases.
- **Panic is an absorbing failure, never a silent re-admission.** A lending
  task that dies without returning `ConversationState` leaves the slot
  `Poisoned` via `AttemptTaskPoisonGuard`; every subsequent foreground
  admission, idle claim and staged commit fails against the recorded evidence
  while drain still completes. No path recreates a slot out of thin air.
- **Coordinator-lock recovery preserves the live owner.** When a panic
  inside a critical section poisons the coordinator state lock, `lock_state`
  recovers the guard, commits an explicit `DurabilityFailed` fact and clears
  the poison mark so readers converge on the same recorded failure — but it
  never poisons the foreground slot: a poisoned mutex proves only that the
  critical section panicked, not that the task holding the slot exited. The
  task's own cancellation and settlement ownership stays intact until it can
  be proven the task exited or was joined; generic lock recovery commits the
  irreversible health-failure fact and nothing more.
- **The admitted scheduled task owns the runtime until settlement.** The
  long-lived `ScheduledExecutor` keeps only a `Weak` link for admission
  decisions, but every admitted scheduled task moves a strong
  `RuntimeInner` reference into its spawn and holds it until execution, the
  physical proof, the durable settlement, the exact slot release and the
  admission release are all complete — so a settlement owner cannot lose its
  runtime while a Claim it started is still open.
- **Auxiliary admission is one atomic bundle.** `RuntimeInner::admit_auxiliary_work`
  — not the extracted `ExternalAuxiliary` — is the authority that runs the
  bundle inside a single coordinator critical section: it freezes the model
  invocation, resource snapshot, timeout policy and revision, reserves
  executor capacity (which itself acquires the Call's
  `LifecycleAdmission`), and optionally takes the business admission that
  outlives Call settlement. `ExternalAuxiliary` — the extracted owner of
  classification, BTW and title auxiliary work — only invokes that
  interface. The returned `AdmittedAuxiliaryWork` is the only way auxiliary
  execution obtains these facts; no snapshot can be newer or older than the
  capacity it was acquired with, and failure paths release everything
  together.
- **Scheduled claim is one atomic bundle.** `ScheduledExecutor` owns scheduled
  workflow execution outside `RuntimeInner`. `claim_scheduled_start` validates
  configuration freshness (resources Arc identity, model config, approval
  mode) and freezes the permission-reviewer invocation inside the same
  coordinator critical section as the durable Claim, so a concurrent
  configuration commit cannot slide between preparation and claim. A stale
  start is deferred through `scheduled_retries` backoff and a durable wait
  receipt, never silently claimed. `finish_scheduled` requires
  `ForegroundSlot::Scheduled` with the matching start identity — nothing else
  may release the foreground right or retire the durable run.
- **Roles are explicit.** `ConversationRole` (`Root` vs `SubagentChild`) is
  chosen at construction, never inferred from configuration contents. Child
  physical settlement moves behind `ChildControl`, reachable only through
  `runtime.child_control()` on a child-role runtime; a `subagents` registry
  configured on a `WorkflowAgentRun` role fails validation instead of
  silently re-interpreting intent, while a `SubagentChild` keeps its
  registry as the parent plane of deeper children (nested delegation).
  Root runtimes observe the same physical drain
  through `shutdown_outcome`/`rollback_preparation_outcome`.
- **Session title publication owns its lifecycle boundary.** Title refresh
  is a local-runtime owner (`SessionTitle`) driving auxiliary invocation
  through the same `admit_auxiliary_work` path with its business admission
  held across Call settlement; no title state machine lives inside
  `ConversationRuntime`.
- **No second linearization domain.** The regrouped `foreground` state and
  the extracted owners still synchronize on the one coordinator lock: the
  refactor narrows ownership surfaces without adding locks, parallel commit
  paths, compatibility shims or retained duplicates of the moved logic.

### Root lifecycle hook ownership

Each external dispatch has a frozen rule, a finite remaining phase budget, a live
native decision boundary and a durable claim. Fenced outcome writes and native
application receipts make a recovered claim single-use. Recovery preserves
confirmed results, records ambiguous dispatches as OutcomeUnknown and retires
unstarted tool gates and observers when native repair abandons their Attempt.
The result transaction owns all sibling ToolMessages, gate application receipts
and newly runnable post-result observers. Session startup and Human submission
can veto before any input is accepted. The Stop continuation allowance belongs
to the original Attempt and remains spent after a queued continuation is displaced.
