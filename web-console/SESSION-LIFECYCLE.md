# Session lifecycle ownership

Design checkpoint for PR #457. This contract precedes the actor implementation.

## Authorities

One client-owned XState v5 actor owns each demanded Session in one App Server
process authority lifetime. React owns presentation only. The actor owns desired
Node, intent revision, operation ordering, retained claim, admitted observation,
selected Node evidence, deletion/recovery obligations and lifecycle outcome.
`SessionView` is a projection, never an input that can restore actor authority.

The lifecycle port performs finite native/Host operations. AppServerClient owns
WebSocket correlation, capacity, final admission validation and transport outcome
classification. Native owns Route validity, runtime incarnation, selected Node,
resident Conversation and durable deletion. A retained target is cleanup identity,
not control permission. Detach releases the Route; it does not unload Residency.

## State and transaction shape

The actor has detached, opening, attached, switching, releasing, deleting,
recovering, unresolved and retired phases. Identity, generation, monotonic intent
revision, exact native claim and observation proof are context facts. A bounded
FIFO of explicitly admitted gestures and one active correlated transaction are
owned by this actor. There is no client-side parallel queue or lifecycle reducer.
The registry supplies a client-wide work bound, not operation scheduling.

Intent and transaction settlement are distinct. RELEASE can revoke intent while
the active transaction remains opening or switching. An accepted later Open can
wait behind Release, but cannot replace the immutable identity of an older Open.
Completion events carry the original operation token and generation. The actor
accepts each terminal event once. Async port work sends events to the stable
actor; changing intent never cancels its completion listener or restarts work.
No state-scoped promise invocation may discard a transmitted result.

## Gesture matrix

| Phase / obligation | OPEN | RELEASE | SWITCH_NODE | DELETE |
| --- | --- | --- | --- | --- |
| Detached, no unresolved native work | Admit fixed Node | Local released settlement | Reject: no admitted claim | Admit reviewed native revision |
| Opening | Equivalent Node joins/queues; conflicting Node rejects unless cleanup already precedes it | Revoke now; queue cleanup | Reject | Revoke Open admission; serialize deletion after its settlement |
| Attached with exact proof | Same Node refresh; other Node rejects | Revoke now; detach exact claim | Revoke now; submit exact old claim and new Node | Revoke now; submit reviewed revision |
| Releasing | Queue explicit Open; native residency still decides whether Node is compatible | Join cleanup | Reject | Serialize behind cleanup |
| Switching, including queued Release | Reject every Open | Revoke now; queue cleanup | Reject | Reject synchronously with no state/RPC side effects |
| Deleting / deletion uncertainty | Reject | Revoke local interest; cleanup only when evidence permits | Reject | Reject until authoritative deletion inspection |
| Unresolved retained claim | Reject acquisition until explicit cleanup/inspection | Exact cleanup if available; never invent absence | Reject | Only explicit reviewed native deletion, after active switch settlement |
| Disconnected / retired authority | No native dispatch | Revoke locally | Reject | No native dispatch |

Delete requires a connected authority before admission and releases prior Open
interest. A proven unsent Delete retires locally without automatic reopening;
transmitted uncertainty still requires native inspection.

The exclusion follows the outstanding switch transaction, not the last queued
gesture and not the presence of a browser target. Deletion admitted first removes
the proof needed for Switch. Different Sessions remain independent.

## Native events and settlement

| Event | Required transition |
| --- | --- |
| ATTACH_SENT | Record actual transport dispatch for this exact operation; no claim or observation is invented. |
| ATTACH_ACK | Retain exact native target even if intent was revoked. Verify Session/Node-to-Conversation and Snapshot identity. Publish observation only for current generation and unchanged Open admission. |
| ATTACH_REJECTED (unsent) | No native claim. Retire obsolete Open without error publication; final Release becomes detached. |
| ATTACH_REJECTED (known native failure) | Surface current failure; native refusal proves this request acquired no target. |
| ATTACH_REJECTED (unknown) | Retain uncertainty; absence of a target is not proof of absence. No replay. |
| DETACH_ACK / exact stale-Route evidence | Retire only the correlated claim. Queued Open may then be admitted, subject to native Residency. |
| DETACH_REJECTED / unknown | Retain cleanup/uncertainty. Never claim successful detachment. |
| SWITCH_ACK | Record committed native Node/Conversation and old Route retirement even after Release or NATIVE_ROUTE_CLOSED. Never restore released control. No successor Attachment is implied. |
| SWITCH_REJECTED (unsent) | Retain old cleanup claim, revoke execution, no residency transition inferred. |
| SWITCH_REJECTED (native failure) | May follow unload/selection. Clear unproven selection, retain exact cleanup evidence, fail closed. Explicit inspection/recovery only. |
| SWITCH_REJECTED (unknown) | Keep unresolved outcome, no replay or stale-node automatic Open. |
| DELETE_ACK | Native deleted/not-found retires actor claim; committed-cleanup/durability outcomes retain explicit recovery obligation; stale/blocked keeps live Session but never restores old control. |
| DELETE_REJECTED (unsent) | Clear deleting; no native deletion or uncertainty is invented, and the old Open interest stays released. |
| DELETE_REJECTED / unknown | Preserve native outcome classification and existing deletion inspection requirement. |
| NATIVE_ROUTE_CLOSED | Revoke matching claim observation. It cannot settle an outstanding switch transaction or erase its committed result. |
| TRANSPORT_LOST | Revoke all old-generation proofs synchronously; discard unsent queued gestures, let transport classify active work. Transfer unknown diagnostics, never invent cancellation. |
| TRANSPORT_RESTORED | Update generation; no replay of unresolved mutations. Native inspection is read-only; renewed attachment requires authorized Open intent and a fresh exact admission. |
| AUTHORITY_REPLACED | Revoke and retire old lifetime; old results never publish into replacement. Preserve diagnostics before stopping actors with outstanding obligations. |
| RECOVER | Explicit native inspection/recovery, fenced to authority and generation; no speculative mutation or hidden retry. |

## Linearization and publication

OPEN admission fixes its selector and revision before native work. An omitted
selector is resolved once by authoritative Session inspection before attach
submission. RELEASE/SWITCH/DELETE revoke the exact control proof synchronously in
the accepted actor transition. Rejected Open/Switch/Delete gestures do not mutate actor or projection. Release
always revokes local interest, even if capacity prevents enqueueing native cleanup.
The transport rechecks the actor-provided proof immediately before WebSocket send,
including after Host validation and bounded RPC waiting. Sent operations are not
retroactively classified as unsent. Navigation freshness authorizes dispatch and
navigation callbacks; it does not erase a correlated native result for an unchanged
Session/Node intent lifetime. Equivalent newer navigation can observe that exact
claim without another attach. Release changes the intent revision, so this rule
cannot revive a released proof. An unrevoked observation can be refreshed during
resynchronization, while execution controls remain disabled until refresh settles.

Native Switch commits selection after old-runtime unload and before successor
composition. A composition error therefore does not prove A survived. Native
Delete fences/settles writers before confirming its revision and durable deletion.
Only correlated native evidence settles these facts. Generation and exact claim
identity fence publication; presentation flags do not authorize native settlement.

The actor projects lifecycle facts synchronously after each accepted transition.
Presentation payloads (Snapshot, history, model intent and statistics) remain with
their existing owners, but can publish only under actor-issued identity proofs.
Generic target-bound control RPCs capture this same proof, so direct request calls
cannot bypass lifecycle admission. Native cancellation and cleanup keep their
existing lanes and already-transmitted settlement semantics.

## Lifetime and bounds

The registry belongs to AppServerClient, not React. Actors are created only by
explicit lifecycle demand. Closing a tab cannot drop active transactions. A settled
released or definitively failed actor with no claim, pending command or recovery obligation can retire;
its non-authoritative display data may remain in the existing bounded view cache.
An unresolved obligation remains bounded by existing client diagnostics/work
limits. Connection loss invalidates generation; authority replacement retires the
whole old namespace only after transport has classified outstanding requests.
The client admits at most 64 lifecycle operations and 64 live/retiring actors.
Idle actors without native obligations are pruned toward a 32-entry cache;
existing bounded Session diagnostics retain their non-authoritative errors.
Even capacity-refused Release revokes local control synchronously; it reports
failure to enqueue cleanup rather than fabricating native settlement.
Transport disconnect can retire a preparing, provably unsent Host wait immediately.
A submitted request retains its actor until transport classifies the outcome.
Explicit disconnected diagnostic acknowledgement may retire its diagnostic actor.
Known retained Open intent may acquire fresh authority after reconnect; unknown
transmitted outcomes never trigger that acquisition. Native deletion inspection
is read-only and does not retry a mutation.

Presentation availability is computed by the same actor admission guards. The
transport accepts lifecycle RPCs only through an ephemeral actor port capability;
it does not interpret machine state names. Published targets and proofs are frozen.

No background recovery actor, polling, automatic mutation retry or durable browser
queue is introduced.

Initialized transport readiness is independent from Session restoration. On
same-authority reconnect, the registry enqueues eligible retained Opens for each
bounded actor without waiting for another actor's attachment. An empty or
completed-history cold runtime may wait for MCP before any submission deadline is
armed; it cannot hold global transport readiness. The selected Session can send
its freshly authorized submission intent while its own attachment is pending.
Existing generation, intent, exact-target and observation checks still gate every
result. A caller needing a live target waits for that actor's attachment rather
than treating `connect()` as a restoration barrier.

Attachment RPC waits have their own 32-position lane, matching Native's existing
external attachment bound. They retain correlation until response disposition and
have no generic RPC response timer. The 33rd pending attachment is refused before
dispatch, leaving ordinary, metadata and control positions independent. Transport
loss still makes a transmitted unacknowledged Attach uncertain exactly once.

## Required evidence

Machine tests drive the real graph with deferred port results and exact SENT/ACK
boundaries. Existing client tests prove final transport fencing and UI projection.
Real App Server tests prove A Unloaded/B Loading at the composition gate, selected
B, B Loaded after success/lost ACK or Unloaded after composition failure, original
Route retirement, incompatible A acquisition refusal, and explicit recovery with
one claim and no provider execution. Browser fixtures are not Residency authority.

### Executable evidence and superseded assertions

| Test surface | Deterministic boundary | Native effects / authority |
| --- | --- | --- |
| `session-lifecycle.test.ts` | Held Host admission, then final Release | 0 attach, 0 detach, detached, 0 claims |
| Same | Sent Attach, Release, held ACK, held Detach | 1 attach + 1 detach; obsolete ACK retains one cleanup claim, never observation |
| Same | Equivalent Opens behind one held ACK | 1 attach, 1 claim; conflicting Node rejected |
| Same | Switch ACK after Release and/or old Route closure | 1 switch; committed B, 0 claims, no restored control |
| Same and `attachment-node.test.ts` | Switch active, Release queued, Delete attempted | 0 delete requests; B settles independently of released interest |
| `attachment-node.test.ts` | Eight occupied RPC slots or deferred final validation | Revoked work never sent; reservations released |
| Same | ACK decoded before lifecycle continuation | Delete still refused; native B identity retained |
| Same | Direct generic lifecycle RPC | All five mutation methods refused without an actor capability |
| `session-surface.test.tsx` | Held Switch ACK followed by Release | Delete button follows actor admission; 1 attach + 1 switch, 0 detach/delete |
| `subagents.test.tsx` | Native T1 Release/T2 Open, held old meter result | Exactly 2 meter reads; late T1 cannot overwrite T2 |
| `session-lifecycle.test.ts` | 64 admitted gestures, then Release | Immediate proof revocation despite full queue; no invented cancellation |
| Same | Authority replacement with sent Switch/Delete | Old actor retained until one terminal result, then stopped; no replacement publication |
| Same | 100 clean released Sessions | At most 32 idle actors; 0 pending operations |
| Native `switch_residency_settlement_survives_failure_and_lost_acknowledgement` | Runtime Manager before-compose gate | Native selected B and A Unloaded; exact Route/Residency assertions for success, failed composition and lost ACK |

Tests no longer manufacture attachment authority by writing a mock SessionView.
The meter fencing regression now performs real client Attach/Release operations.
A lost deletion followed by read-only inspection no longer implicitly reattaches.
An omitted Open selector is resolved through `session/read`, rather than stale
catalog metadata. A rejected Open on a retained failed-detach claim reports its
failure without calling that claim authoritatively attached. These changed
assertions remove accidental behavior; they do not relax native request counts.

## Live observation admission

The actor issues one immutable `Observation` object for a committed Attachment.
Capturing that exact object admits live reads; publication and pre-send validation
must ask the actor whether the same object still owns the same generation, Node,
Conversation and native claim. Retained cleanup targets never satisfy this proof.
Control additionally requires the `attached` phase. Observation remains valid
through `resynchronizing` (and explicit repair of an unrevoked failed read), while
controls stay disabled. Only a newer view on the accepted registration
can advance the display. Versions may skip intermediate publications.

Release, Switch, Delete, Route closure and authority retirement revoke the proof.
Revocation also retires local read workers and their loading markers, preserving
already observed content until the existing lifecycle projection replaces it.
Late read completions cannot publish data or errors, restore attached status,
reconcile interactions/submissions, or clear a newer worker's reservation.
`OBSERVATION` status events carry the proof, not merely a matching target.
`ROUTE_CLOSED` remains a separate exact-claim settlement event even after revocation.

Snapshot/subscribe, Trace latest/page/detail, Turn outline/navigation and History
pages share actor observation admission; their cursor, read-cut, cache epoch and
request identity checks remain additional fences. Session catalog/configuration
reads retain their independent native scope. Cold reads retain the existing
Session/Node/Conversation/intent/generation scope before Attachment commitment.
Correlated mutation acknowledgements continue settling their own transactions;
only reconciliation against current Runtime observations requires this proof.

[Observation tests](test/observation-authority.test.ts) delay attachment
and release replies, Trace reads, history and navigation across a switch
or deletion. They exercise revocation while a read waits for capacity,
subscription admission and late replies after a new generation starts.
Assertions cover exact requests and targets, unchanged content/cursors, retired
loading markers, and native claim counts. Six stale-publication regressions fail
at their intended assertions on `71ba45c5` and pass with actor observation admission.
Machine tests additionally reject forged/copied and revoked `OBSERVATION` proofs.

Child Agent transcript refresh and pagination capture the same actor proof; a new
Attachment starts a fresh child page scope. Held-response component regressions
verify revoked publication, retained historical display during cleanup, and fresh
read admission after explicit reopening. Both child regressions also fail on
`71ba45c5` for actual obsolete publication, bringing the negative controls to eight.

## Synchronous dispatch and publication boundaries

The transport rechecks the captured admission and exact Pending/socket ownership
immediately before starting a synchronous `send`. `sent` denotes attempted
transmission, not native acceptance; a synchronous send failure remains uncertain
for mutations. Serialization cannot bypass the final check. ProtocolLog records
ordered, bounded frames synchronously but coalesces subscriber notification into
one microtask after the current stack. Diagnostic subscribers therefore cannot
intervene between admission and dispatch or interrupt response correlation, and
subscriber exceptions do not block other observers or semantic settlement.

Child activity continuations capture the original actor Observation. Wait,
interrupt, message and Job request presentation use that proof and an exact local
request identity; old completions cannot publish status/errors, clear a new
request's pending marker or draft, or start a current Snapshot refresh. Separate
request owners keep wait and interrupt independent. This presentation ownership
never cancels or reclassifies a transmitted native operation.

Rechecking the current proof after navigation invalidation prevents a
retired read from installing history or an outline for the new selection.
The subscription receipt enables delivery for its own registration.

`dispatch-linearization.test.ts` asserts socket invocation before diagnostic
Release, proven-unsent capacity/validation revocation, single uncertain send
failure/close settlement, and synchronous response correlation despite failing
diagnostic observers. Activity and observation tests hold native results across
Release/Switch, isolate fresh-proof pending state, keep wait/interrupt independent,
and exercise subscriber-triggered Release inside pending-inbound invalidation.
Seven negative controls fail at their intended assertions on `66417757`; the
repair adds fifteen deterministic cases without timing sleeps.


Caller freshness is not actor authority. Transport retains the captured pure
control proof separately from caller admission, runs caller predicates first,
and then checks that exact actor proof plus Pending/socket ownership. Final
validation repeats this ordering immediately before synchronous send. A callback
that releases its Session and returns true cannot confer authority on itself.
Dispatch observer failures are diagnostics, not a second RPC settlement.

Lifecycle freshness executes only in the finite I/O continuation, outside actor
transitions. After navigation or Host callbacks, admission reads the actor's
latest context and verifies the original token, generation and intent revision.
NODE and SETTLED actions use pure actor facts; error completion may carry sampled
navigation obsolescence to retire an unsent presentation without publishing an
obsolete error. Correlated native results still settle regardless of freshness.
ACK presentation callbacks are followed by another observation check.

The predicate regressions hold final validation and instrument the exact final
send entry. A caller Release returning true sends zero Turns; a navigation Release
returning true sends zero Attachments, with zero claims and no uncertainty. These
three assertions (direct, validated, lifecycle) fail on `e9e2ad5b`. Additional
cases cover reentrant Host proof, ACK freshness, obsolete failure settlement,
Session isolation and throwing dispatch observers. Upload carrier and Turn
outline/navigation freshness also recheck the original actor proof after caller
callbacks; they cannot publish or begin transfer under a revoked scope. Existing transmitted-response,
synchronous transport failure and diagnostic-isolation tests remain unchanged.

## Opening a saved Session

The same Open transaction resolves `session/read` under Host admission.
Native can report `idle_history_generation` for an initialized, nonempty Conversation
with an authenticated, current recovery frontier. It also checks for
unsettled work and the manager's current activity. Unknown, active or
interrupted work follows ordinary attachment and recovery.

The native Goal and Todo controls depend on the configured Agent Extensions.
The Store checks for their source records by index. The manager also checks
for a resident Workflow, child Agent or Job. These views use the ordinary
subscription. An Agent Status annotation alone can travel with the initial
history window at its published cut. Only the issuing runtime owns that
annotation. The browser discards it when the cut changes.

When the Session is quiet, the actor publishes the selected Node and
Conversation without a runtime claim. The editor stays on its current
binding. The client requests a bounded history window, then reads older
pages or Trace on demand. Connection generation, actor epoch, intent
revision, Node and Conversation fence the results. A reconnect reads the
active Node again, even if the connection failed during preparation for
a command. If the Conversation changed, the editor switches to that
branch's own text and local files. A refreshed history cut invalidates
an older Trace head. The same cut can keep a selected record and its
loaded details with fresh read authority.

When returning to a known branch, the editor can show its last window
from the existing 1 MiB history budget while the two reads finish. That
copy carries no read cut. A different Node or Conversation discards it.
The first confirmed page also starts a statistics read for local history.
For inherited history, the Session statistics button requests the exact
totals on demand. Both paths work without an attachment.
Local Turn navigation uses the same read boundary. A jump keeps the native
IDs from the tail directory so a scroll back to a recent Turn can select
the right marker. Inherited outlines are requested on demand. Opening a
delivered file acquires the live target and rechecks the file authority.

The first active status, including a request for approval, can come from
a list, summary, notification or resync. These sources share one check
for joining execution. A capacity refusal still permits browsing, with
an explicit retry after capacity becomes available.

An execution gesture joins the current Open or asks the actor to attach.
Before sending, Native records the submission intent for that Node.
The client resolves the active Node again, verifies the Conversation,
and waits for the exact attachment, checkpoint and subscription. A
changed selection retires the gesture. A transition first resolves the
original message boundary and requires the new branch's own attachment
before submitting replacement content. Uncertain replies never authorize
a repeated operation.

Returning to an expanded file preview needs an attachment. A collapsed
tab retains its position without reading file bytes. If Home becomes
hidden or the tab collapses before dispatch, the same Session and Node
can keep their prior observation. A waiting Send then makes its own
admission check. Only an attachment to the same Conversation and
runtime incarnation can restore the preview's [file leases](test/session-files.test.tsx).

[Navigation tests](test/history-observation.test.ts) exercise reentry,
ownership changes and approval notifications. The [composer](test/cold-session-navigation.test.tsx)
and [command tests](test/commands.test.tsx) drive the actual controls
and count native calls. The [capacity tests](test/passive-history-capacity.test.tsx)
cover refusal, paging and Trace.
