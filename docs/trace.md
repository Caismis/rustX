# Native Trace and Web Trajectory

Compaction lifecycle ownership is keyed by exact OperationId. A concurrent
operation cannot inherit another operation's terminal or status fact. Native
mode, status and outcome are read at the captured Journal cut; Ready is separate
from the actual atomic checkpoint completion. Inspection pages that operation's
Calls and physical requests through bounded native indexes, retaining frozen
Provider/model/Profile identity, format strategy, usage and uncertainty. A newer
cut refreshes an open Compaction inspection even when its visible row is unchanged.
See [asynchronous compaction](asynchronous-compaction.md).

Request detail carries `contributions`: producer-bound typed metadata from the
exact committed RequestSnapshot subset. Context additions also carry their
stable producer identity. Agent Status presentation is historical; live Todo,
Goal, and Background UI continues to use current domain projections. Trace
never parses rendered status text. See [native lifecycle](native-context-contributions.md).

Trace is a read-only presentation projection. It is never canonical history,
execution authority, cancellation/settlement authority, recovery input, or a raw
Event Journal API. Deleting every Trajectory component changes none of those
native semantics.

## Ownership

`runtime_client::trace::TraceProjection` owns the typed interpretation. App Server
only validates/routes reads and serializes its allowlisted DTOs. It does not fold
execution events. There is no Trace table, cache on disk, duplicated snapshot,
duplicated message body, recovery hook, or second subscription.

| Native authority | Trace facts |
| --- | --- |
| Event Journal | Exact identities, ordering, starts and proven terminal boundaries |
| Immutable Request Snapshots | Owning Attempt/logical Step, actual request ordinal, historical model name and request limits |
| Message Ledger | Accepted Assistant text/reasoning, canonical ToolCall proposals, Tool result artifact references |
| Typed projection checkpoints/timeline | Separately inspect historical model context; projected tools are not execution records |
| Current runtime projections | Positive evidence for current Attempt/request/foreground Tool activity, detached execution, Subagent, Workflow and interaction lifecycle labels |
| Existing artifact carrier | Bounded `artifact/read` for legitimate canonical artifact IDs; no new binary endpoint |

Journal message commits carry IDs; Trace retrieves content from the Ledger. A
provider request completing does **not** prove Assistant acceptance. Interrupted
publication is not promoted into a completed Assistant record. Chat continues to
own the existing publication audit presentation. Canonical ToolCall proposals
prove assembly, not execution: a separate started Tool record proves execution.

Native `TurnId` is the logical model Step inside an Attempt. The Web projects each
native Attempt as one visible Turn and each native TurnId as one visible Step. `RequestIdentity`
places request #0 and retries/recovery #1, #2, etc. beneath the **same** logical
Step. The exact preceding request's failure class distinguishes transient,
context-overflow and corrective cases when recorded. Neither timestamps nor
repeated output are retry evidence. Tool joins include Attempt, logical Step,
ToolCall ID and Tool ID; parallel physical completion never changes start order.
Detached executions, Subagents and Workflows retain their own native identities.

Native Runtime Client version 52 and App Server version 26 retain this mandatory
summary/detail vocabulary, including the shared predecessor and frozen Tool
catalog classification added by #394. Required fields change the strict vocabulary;
both negotiated versions advance, with no aliases or alternate decoder. The store
persists the request terminal vocabulary including generation evidence. This is
request terminal event data, not a new Trace store.

## Selected finite inspection

A selected Request uses its indexed request-detail page and original field
readers. Other Trace kinds return a `TraceInspectionHead`, with the exact
returned read cut, a finite durable record and a closed content family: Tool,
canonical messages, or lifecycle. Its page item is deferred and
`body_complete: false`; the head is not a partial `TraceDetail` or a complete
original body. An Inspector keeps current live lifecycle evidence separate
from this durable content head.

Tool Payload and Result expose their original advertised Value/Content fields.
Raw arguments retain their original encoding. Reads are explicit bounded
windows under the selected head's cut; opening a head never materializes the
whole Tool result, request, or schema. Its exact Tool name and typed artifact
references remain usable even if an optional field is unavailable. Artifact
preview and download retain the existing protected artifact authorization.

Tool Schema names the exact frozen request that produced the accepted
Assistant proposal. Optional read evidence is captured from the original
request's provisional identity and native owner, then paired with the accepted
canonical Ledger position, Tool block and original catalog ordinal. It never
uses the latest request, a repeated wire call ID, or the current Tool registry.
The selected Definition Value source reads the original request's
`tools[ordinal]`, including its name, description and opaque input schema.
Proved absence of a matching original definition and unavailable relationship
or field evidence remain distinct. A missing or corrupt optional relationship
cannot refuse original J/C commits or suppress their own lifecycle facts.

User/Context adoptions expose advancing original ordinal-to-Ledger pages with
an exact total and continuation; their first eight previews do not claim the
entire batch is loaded. Each selected page validates its bounded native members
at the captured J/C cut. Assistant and Compaction message views use their own
original canonical relationship. These private optional SQLite read indexes
are derived evidence, never another canonical history or execution authority.

## Server-resolved presentation relationships

Some facts a reader needs are relationships *between* records, not facts about
one record. Trace resolves them from native authority and ships them as
explicit bounded presentation facts. The browser renders these relationships;
it never discovers them from adjacency, names, timestamps, DOM state or the
currently loaded history window. None of them introduces a RuntimeEvent, a
Trace table, or a second history or cache authority.

### System Prompt state is a request-relative native fact

`TraceRequestSummary.system_prompt` carries a closed state — `initial`,
`changed`, `unchanged`, `previous_unavailable` — plus a bounded preview of the
prompt the request introduced. `unchanged` carries no duplicate preview. The Request Summary always links
directly to its own System Prompt, even when no change row is in the loaded page.

The predecessor is resolved by **native durable actual-request ordering**: one
bounded, indexed, `limit = 1` seek for the nearest preceding
`ModelRequestStarted` before this request's own anchor, constrained to the same
captured read cut. It is never a Journal scan. The predecessor may belong to
the previous retry, a recovery request, a previous logical Step or a previous
Attempt; `retry_number == 0` is **not** evidence that no previous actual
request exists.

The comparison is exact historical value equality between the two requests'
frozen `RequestSnapshot.effective_system_prompt` values. Current
configuration, the current System Prompt assembly, current Agent state and
`system_sections` names are never consulted, so reconfiguring a Session cannot
rewrite an older row's classification.

`initial` therefore means native authority proved there is no earlier actual
request in this conversation. **Page boundaries cannot change the
classification**: a page that begins in the middle of history reports exactly
what a page containing the predecessor reports. `previous_unavailable` is the
honest third answer for a predecessor whose frozen state the projection cannot
establish at the captured cut; it never hides a durable read failure, which is
propagated as an error under the existing durable contract.

One shared `PreviousRequest` resolution loads that exact predecessor once for
**both** full effective-prompt equality and full frozen `tool_definitions`
equality (including schemas and policies). `TraceRequestSummary.predecessor`
records `not_applicable`, `available { request_id }`, or `unavailable { request_id? }`;
`tool_catalog` carries `initial`, `changed`, `unchanged`, or `previous_unavailable`.
No predecessor, an unavailable predecessor, a genuinely empty value, bounded
truncation, and a durable read error remain distinct. Only `RequestNotFound` is
unavailability; corruption/I/O errors propagate. No all-history snapshot reads
are introduced. Summary resolution performs one indexed predecessor seek per
Request, detail performs one, and lifecycle refresh performs **zero** predecessor,
Context relationship, or Tool relationship resolutions (instrumented tests).

Detail includes bounded `previous_system_prompt` from that same predecessor.
`diff@9.0.0` computes text lines only after native classification and only when
both complete bounded strings exist. Either-side truncation/unavailability is
explicit; equal displayed prefixes never prove equality. A diff edit bound may
also decline to render a complete diff. Settings/configuration cannot rewrite
historical Request inputs; only a later Request freezes an adopted configuration.

The complete prompt stays in `TraceRequestDetail.effective_system_prompt`
under the existing bounded detail contract. A pageable summary carries only
state and a preview, so a page of 32 requests never carries 32 prompts.

### Context introduction comes from immutable request identity

Canonical Context additions are a request-relative presentation relationship,
not a new execution event. There is no `TraceKind::Context`, no `ContextAdded`
RuntimeEvent and no fake Journal anchor.

`TraceRequestSummary.context_additions` is projected from
`RequestSnapshot.request_context_ids` — the exact ordered request-scoped
canonical context facts committed atomically with that request's start — joined
to the Message Ledger by keyed reads. Each referenced message is validated as a
canonical `InboundKind::Context` User fact; an identity the Ledger does not hold
as one is an invariant violation reported through the repository's ordinary
reconstruction error model, never silently dropped or downgraded into an
ordinary User message. The durable start transition checks structural Context
identity/order, but does not prove Context Assembly provenance/family semantics.
Trace therefore validates that semantic relationship independently.

`TraceContextKind` is a closed presentation family — `native_environment`, `goal_status`,
`runtime_tool_observation`, `extension_environment`, `agent_status`. The
internal `ContextKind` payload does not cross: a complete `GoalSnapshot` or
Agent Status generation metadata never enters a summary.

`TraceContextPresentation.source` is a closed typed provenance —
`runtime`, or `certified_extension` carrying the **exact**
`CertifiedExtensionIdentity` the canonical message froze. The family alone
cannot name a producer: every certified extension publishes
`extension_environment`, so two extensions would otherwise collapse into one
indistinguishable provenance. Provenance is copied from the canonical
message's own `UserSource` and from nothing else — not the assembly
generation, the contributor list, the context family, message order, text or
the current extension registry.

Trace projects source and family jointly from the canonical `UserSource` and
`ContextKind`. The complete Context Assembly matrix is:

| Canonical source | Canonical kind | Trace source | Trace kind |
| --- | --- | --- | --- |
| Runtime | NativeEnvironment | Runtime | NativeEnvironment |
| Runtime | GoalStatus | Runtime | GoalStatus |
| Runtime | RuntimeToolObservation | Runtime | RuntimeToolObservation |
| Runtime | AgentStatus | Runtime | AgentStatus |
| Extension { contributor } | ExtensionEnvironment | CertifiedExtension { exact contributor } | ExtensionEnvironment |

Every other pair is `ConversationStoreError::InvalidReference`, including runtime
ExtensionEnvironment and extension GoalStatus, RuntimeToolObservation or
AgentStatus. A contradictory hidden canonical Context can be committed by a
low-level composition; it must never become a contradictory presentation claim.
There is no coercion, new wire variant, or Web-side semantic validation.

The extension identity is bounded by its own contract (128 bytes),
strictly below the Trace identity bound, so exact provenance always fits a
summary row whole and is never shortened into a different identity.

Order is exactly the frozen `request_context_ids` order. Nothing reorders by
timestamp, family, contributor, display name or client preference.

Because the Context Engine admits request context once, at the first successful
request start, and retries and recovery reuse admitted context rather than
admitting duplicates, the request that committed the identities is the one that
exposes them and later requests of the same Step expose none. Trace keeps no
"already displayed Context IDs" state machine; the immutable snapshot
identities are the authority.

`ModelInputMessage::RequestOnly`, including unresolved-output carryover, has no
canonical `MessageId`. It stays request detail with the `request_only` role and
is never labelled canonical Context presentation.

### Tool-owned domains keep their exact originating ToolCall

`TraceRecord.originating_tool_call_id` carries the exact `ToolCallId` copied
from `BackgroundExecutionCommitted`, `SubagentOwnershipCommitted` and
`WorkflowStarted`. One typed field serves all three; other record kinds carry
none.

The relation is never resolved from a Tool name, Agent name, Workflow name,
`native_id`, timestamp, row adjacency, Attempt/Step proximity or browser order,
so reused names cannot cross-correlate records. It remains present and exact
when the parent Tool row is outside the loaded page. It is presentation and
navigation correlation only: it changes no Tool lifecycle, ownership,
settlement or cancellation, and no Background, Subagent or Workflow lifecycle.

rustX has no native nested Tool-call execution path with parent/child call
identities, so there is no `TraceKind::Subtool`, no nested-Tool trait and no
generic Subtool framework. Subagent and Workflow are not Subtool.

### What stays out of lifecycle, and what the browser may not do

`TraceLifecycle` carries mutable lifecycle facts only. It never repeats or
mutates the immutable System Prompt or Context presentation payloads, and it
never carries `originating_tool_call_id`: these cannot have changed.

The projection owns that separation, not just the wire shape. Trace has two
read responsibilities, and neither is allowed to depend on the other:

```text
anchor      native identity, own grouping, own durable terminal    shared
  summary     + bounded preview + the relationships above          session/trace
  lifecycle   + current runtime evidence                           refresh
```

A lifecycle refresh resolves only the facts a `TraceLifecycle` transmits. It
performs no System Prompt predecessor lookup, reads no predecessor
`RequestSnapshot`, joins no canonical Context out of the Message Ledger, and
resolves no recorded Tool name. One internal enrichment batch covers up to eight records, so
this is a correctness rule and not only a cost one: an error reached solely
while resolving a request's immutable Context presentation must not be able
to make that record's lifecycle repair unavailable, and a path that is never
entered cannot fail. Deterministic regressions assert this as an
implementation property — counters around both relationship paths, zero after
a refresh — rather than inferring it from timing.

Web renders these relationships and owns none of them. It must not compare
request details to decide whether the System Prompt changed, must not diff
request messages to decide Context introduction, and must not use adjacency or
names to correlate a domain record with a Tool call. Loaded-window search may
index the bounded semantic labels and identities these DTOs carry, but search
is never relationship authority.

## Summary and detail

`session/trace` returns `TraceRecord` summaries: stable identity, resolved native
hierarchy, lifecycle, preview, usage/timing and safe attachment references.
`session/traceDetail { target, record_id }` returns one `TraceDetail` at an exact
historical read cut. It uses the same represented-prefix rule as historical
paging and never drains observations or advances a subscription cursor.

Adopted User batches expose every retained canonical message, with each message's
identity, role and content preserved in native order.

Request detail reconstructs the provider-neutral ModelRequest through the exact
immutable RequestSnapshot and its historical Surface revision. It includes the
effective system prompt, context, frozen Tool definitions, model and limits,
reasoning configuration and explicitly allowlisted request options. Current
configuration is never a substitute for a missing historical value.

Tool detail joins the canonical Assistant ToolCall, the separate execution-start
fact, the owning request's frozen Tool schema, and the canonical ToolMessage.
Proposal assembly is not execution. Provider completion is not Assistant
acceptance. Result JSON/text, status, exit code, measured duration and artifacts
remain owned by their canonical result; Trace only projects them.

Every bound-driven omission of inspectable content marks its containing
projection partial, including oversized artifact, ToolCall, message, and frozen
Tool-definition identities. Identities are omitted whole, never shortened into
another identity. Semantics outside Trace's vocabulary, such as opaque provider
continuation state, remain intentionally unprojected.

Trace may expose filesystem paths and managed-output locators as recorded
execution facts. These values are presentation only and confer no filesystem,
execution, or recovery authority. Native storage diagnostics retain their
underlying I/O failures and paths; presentation policy does not rewrite them.
Credentials and opaque provider continuation internals remain excluded.

## Durable paging and live lifetime

`session/trace { target, before?, limit }` returns a `TracePage`. Limits are
1–32. Entries are ordered oldest to newest by server-owned durable anchor order.
`next_cursor` is an exclusive boundary for the next older page; null means the
end. The `TraceCursor` string belongs to the selected conversation's Trace and remains
valid across reopen while that conversation exists. Clients pass `next_cursor`
back unchanged, including when it leads into an ancestor segment.
Pages can begin/end inside an Attempt or Step; every row carries its resolved
native grouping. Pagination ends even when encoded-byte bounds reduce page size.

A fork or retry can include the immutable prefix of each ancestor. The server
numbers segments from the oldest ancestor (slot 1) to the selected node. A
composed position is `trace:N`, where `N = slot * 2^48 + local journal sequence`.
Records from the selected segment keep their local IDs. Ancestor record IDs use
the composed position so identical sequences from two stores remain distinct.

The page's `read_cut` names the selected conversation. For ancestor rows,
`record_cuts[record.id]` supplies the exact cut for the detail request. Its outer
conversation is the selected conversation and `source_cut` identifies the
ancestor's retained prefix. The Web Console validates returned detail identities
against the low 48 bits of an ancestor record ID. Older pages and detail views
therefore keep the history that existed at the fork even if the source advances.

The SQLite seam performs bounded indexed seeks on existing Journal rows, then
exact immutable snapshot/Ledger joins. Each historical page captures its own fixed durable frontier;
all event joins exclude later facts. No page scans the entire Journal, Ledger or
snapshot collection. Expression indexes accelerate existing rows and introduce
no semantic authority. Reads do not advance the Runtime Client subscription
cursor, change revisions, consume inbound work or settle/cancel anything.

Attachment returns an identity receipt. The checkpoint advertises the Trace
collection size. Clients request the newest window through `session/trace`. Its cut capture is under the
host projection mutex, after draining pending observations. The structured cut
captures the snapshot, Runtime Client cursor and represented Journal prefix.
Trace queries run **after releasing that mutex**, bounded by that captured prefix.
They never obtain an independent latest SQLite frontier.

The store's serialized connection guard stages commit receipts under the SQLite
serialization lock. Staging never publishes a Runtime Client cursor. For every
Trace-affecting semantic fact, the queue retains only its unacknowledged sequence.
The native owner installs hot state, then publishes its existing observation with
that exact receipt: Agent events, canonical messages/Tool commits, Background and
Subagent snapshots, manual compaction, interaction audit observations, and native
Workflow cuts. Workflow delivery carries the retained native revision chain,
not just its latest replacement, so ordinary progress does not manufacture a
revision gap/resync. No owner samples a later durable maximum.

The queue releases one semantic observation batch only after every staged
Trace-affecting receipt has been acknowledged. Thus a later owner's publication
cannot advance the durable prefix past an earlier uninstalled transition. Under
the host mutex the batch folds native state, advances the represented prefix and
publishes one `TraceChanged` even when Session events were also published. Cursor
movement is never a proxy for Trace invalidation; `read_domains_updated` does not
invalidate Trace. `snapshot_cut()` then copies all four: native
state, cursor, Trace frontier, and the lifecycle evidence used by `trace_updates`.
Materialization runs outside that mutex. Runtime owners never wait for Trace.
The semantic projection worker owns read-model state, the pending queue and the native
Workflow read model. It cannot retain the host or runtime. A bounded in-flight durable
read owns its cancellable Store scope outside projection synchronization. Closing
delivery cancels connection waits/SQLite queries and joins the read, proving terminal
behavior before normal residency release. Late installation is forbidden; the global
Tokio Runtime shutdown policy is unchanged.

The closed classification in `runtime::observation` gates Attempt/Turn/request,
Assistant/Tool message and execution, compaction, Background, Subagent terminal
and ownership, Workflow run lifecycle, and interaction facts. Other Journal facts
(Goal, execution control/progress, workspace and Workflow node/block
and value audits) are not consumed by Trace and never independently advance its
frontier or allocate a cursor. There is no generic `JournalCommitted` publication
and no separate audit-only Trace stream. A later represented Trace prefix may
include those ignored rows, but Trace cannot expose them.

Bootstrap remains under inactive runtime ownership: the coordinator freezes the
semantic seed, installs the store staging observer and captures the initial prefix,
then installs the native observers before activation. Only Runtime Client
composition installs receipt staging; native/headless observation consumers retain
their ordinary semantic delivery and never consume Trace batches. No live transition can enter
between the seed and its first observation. Store errors fence the read model;
Trace remains irrelevant to execution, settlement and recovery.

Historical `session/trace` is an independent read: on a live host it captures
one represented semantic prefix and its native lifecycle projection without
draining observations or moving the live cursor. Thus historical pages cannot
expose an unpublished terminal that the next snapshot repair would retract.
Inactive durable inspection instead captures its own SQLite frontier; it has no
live publication boundary and receives no live lifecycle overlay: a durable start
alone remains incomplete. Paging cursors remain Trace-specific in both cases.
Exact positive lifecycle evidence applies regardless of anchor age. For loaded
records outside the newest tail, `session/trace` accepts at most 128 opaque
`records` positions and returns a complete bounded prefix in `page.updates`, resolved at the same represented
read cut. The mandatory `refreshed` count acknowledges examined input positions,
including missing anchors and duplicates. The client validates positive bounded
progress and submits the remainder. Packing retains the existing frame ceiling;
lookup failures stay visible even after an earlier batch would have fitted.
Checkpoint and Agent enrichment retain their eight-interest bound.
Recovery acquires a bounded `session/checkpoint` and independently
reloads the Trace window at its native read cut. `trace_changed` schedules a
coalesced bounded Trace read. These typed patches carry lifecycle/timing, safe
request usage/failure details and original source references. Each update is
bounded to 64 KiB, retaining its complete own lifecycle source and outcome facts;
original payload bytes remain behind their advertised selected-field or Content
readers. Optional inline attachment/detail previews may be omitted with
`truncated`; a lifecycle that still cannot fit fails explicitly. Background execution ID, Subagent ID, structured
Workflow run ID, and the existing exact Attempt/request/Tool/interaction identities
are the only correlations. Durable terminal facts win; absent native evidence
stays incomplete. No in-flight duration is synthesized.

Workflow node visit headers use the separate `WorkflowNodeTraceState` contract.
A durable `WorkflowNodeStarted` or `WorkflowNodeWaiting` without a recorded node
terminal is `incomplete`, including after store reopen; a historic wait does not
prove a surviving process. Recorded node terminals always win. The live host may
refine only incomplete visits at its exact current published checkpoint, using
the complete run origin, conversation, invocation, block definition/iteration,
node and visit identity from the resident native Workflow owner. Finished native
runs or instances do not establish a missing durable outcome. The query uses
the complete immutable source captured by that publication; count and byte
limits on display headers never establish the absence of an active visit. Older selected
cuts and inactive durable hosts receive no live overlay, even when a retained
projection contains an earlier running or waiting label. Lifecycle labels never
invent an end time or duration, and the UI renders incomplete visits as inactive.

Expanded Workflow visits are published as one complete, validated page collection
per read cut. A refresh retains the previous complete collection with its original
field reader and cut until all replacement pages pass validation. Intermediate
page prefixes cannot remove a selected visit or migrate its Inspector to a sibling.
Selection retains the full native visit identity across reader replacement in the
same cache epoch, including cold Load Earlier reads. Until the new reader admits
that visit, the Inspector remains busy without exposing retired content or
falling back to the run or another visit. Explicit close or collapse clears it.
A failed replacement retains that visit's Inspector with the native read error
and a retry action. Retrying preserves the visit and facet, revalidates the full
collection, and keeps the same reader/cut ownership fences.

The browser has a separate Trace cache (512 history entries / 4 MiB estimated
encoded UTF-16 size), independent from transcript and live cursors. Its flat list
represents one contiguous server-proven interval. An overlapping newest tail
updates that interval by stable identity. A tail without overlap rebases to its
own interval, cursor and a new epoch; it never concatenates disconnected ranges.
Connection generation, full attachment target and Trace epoch fence older replies.
Paging after rebase starts from the new tail's cursor. Details are independently
bounded to eight entries and 16 MiB of aggregate encoded UTF-8, with selection
priority. Deferred source content loads through 65,536-byte reads into a 4 MiB
byte cache; evicting either cache does not change Applied Cursor.

At most one selected entry is retained separately from history. It stays
inspector-visible after a no-overlap rebase and receives server lifecycle patches
through the existing bounded interests request. It is not inserted into the
historical list. Selection receives first priority in the bounded interest list;
subsequent prefix replies cover the other retained records at their returned cuts.
Paging completion requests another repair so settlement while an older read was
pending cannot leave newly loaded entries stale. Reconnect/reattach/resync and
explicit latest replace the domain, including retained selection. Notifications
remain invalidation signals; the browser never folds Journal facts.

Canonical Tool attachments merge Image/File content and result artifact references,
deduplicated by ArtifactId. Canonical typing, never filename or extension, selects
the renderer. Managed-output inspection exposes completeness/availability and
bounded diagnostics, plus the exact recorded continuation locator when present.

## Durable schema contract

The store retains the indexed Trace presentation seeks and carries no format
version. Reads use existing indexed Journal rows and immutable native joins, with
no Trace persistence table.

## Truthful timing and bounds

Durations use two authoritative timestamps, never receipt/render/reconnect time.
An in-flight or incomplete record has no duration. Request usage comes only from
the exact request's terminal fact; missing usage stays unavailable. Historical
model metadata comes from its immutable snapshot, never current configuration.

The typed inspection allowlist exposes authorized Session/model-visible content:
system prompt, context, Tool schemas/arguments/results, canonical user/assistant
content and reasoning. It excludes credentials, authorization headers, process
or executor secret environment, provider continuation state, internal storage
objects, synchronization objects and arbitrary Debug
dumps. Request options use a closed list of sampling/decoding keys; omitted
options are counted. This is a field contract, not heuristic secret scanning.

Bounds are explicit: previews 512 UTF-8 bytes; detail text 16 KiB; 32 content
blocks per message; 64 request messages and 64 definitions; JSON depth 12,
1,024 visited nodes and 4 KiB string leaves. One request summary carries at
most 16 Context presentation facts, 4 artifact references each, and 4 KiB
encoded for the whole list. Trace owns that encoded bound: an upstream Context
Assembly limit constrains how much context a request may carry and says nothing
about the bytes that context becomes once identities, previews and artifact
references are projected. Truncation retains a deterministic prefix in frozen
order, surfaces `context_truncated`, and releases an entry's content before its
identity, so an adversarial fact can never erase the identity it names. Oversized object keys are omitted
rather than aliased by shortening. Identities over 512 bytes are omitted whole.
Summary records are at most 64 KiB, page records 128 KiB and one detail 512 KiB
encoded JSON. Every omitted or shortened value carries a truncation indication.

### Generation clock contract

Every phase boundary drawn in Trajectory must have native evidence in the same
request timeline domain. The Agent Loop owns that evidence; Trace only projects
it and the browser only renders it.

| Boundary or metric | Exact meaning |
| --- | --- |
| Durable request start | The UTC timestamp supplied to `commit_model_turn_start`, recorded atomically with the immutable Request Snapshot and `ModelRequestStarted` |
| Dispatch frontier | Monotonic reading immediately before entering the actual adapter dispatch, after durable commit and request reconstruction/verification |
| First / last output | First / last non-empty provider-independent normalized text, reasoning, refusal or Tool-call output observed by the execution owner |
| Provider terminal | Observed normalized completion/failure; runtime failures without a provider terminal use the native failure-settlement boundary |
| Canonical Assistant acceptance | Separate later canonical message commit; provider completion never proves acceptance |
| Request duration | Paired durable-start origin → provider terminal, including preparation, measured monotonically |
| TTFT | Adapter dispatch → first output, excluding preparation |
| Generation duration | First output → provider terminal |
| Throughput | Reported output tokens / generation seconds; requires usage, first output, terminal and a positive interval |

Inside cancellation/start arbitration, immediately before the start transaction,
the Agent Loop samples monotonic time and UTC as one deliberate origin pair at
millisecond precision. That exact UTC value is passed to the transaction. The
successful commit linearizes the start fact's existence; its supplied timestamp
is its timing coordinate (not a later transaction-return timestamp). The paired
monotonic origin is retained only for a fresh successful commit, never for an
idempotent historical receipt. No provider dispatch moves before that commit;
cancellation arbitration, snapshot/start identity and atomicity are unchanged.

At dispatch, execution measures `dispatch_after_start_ms` from that retained
origin. `GenerationEvidence` settles this bridge plus first/last/terminal offsets
from dispatch in the exact request terminal event. The provider terminal offset
is captured on observation, so EOF, publication and Journal append delays cannot
extend generation. Each retry owns a new accumulator. There are no per-delta
Journal events, absolute timestamp streams, Trace tables or recovery inputs.

`TraceGeneration.timeline` projects dispatch, first/last output and terminal
as offsets from the paired request start. The duration timeline anchors these
coordinates at `TraceTiming.started_at`; it does **not** rescale them to the
independent Journal UTC start/end span. `TraceTiming.duration_ms` remains that
Journal wall duration, including terminal recording delay and any wall-clock
adjustment, and is labelled separately in Inspector. No current clock participates
in reopening or projection. Equal-width sequence mode does not paint duration
phase boundaries. Missing bridge evidence leaves a Request marker even if
numeric TTFT/generation metrics exist; its Journal duration stays separately labelled; missing output never acquires a boundary.

For example, preparation 400 ms + dispatch-origin TTFT 320 ms + generation
1280 ms yields request-relative dispatch 400 ms, first output 720 ms and terminal
2000 ms. Multiplying the Journal wall span by `320 / 1600` is prohibited.

**Deliberate Harness deviation:** the pinned Harness `TrajectoryTable.tsx`
derives TTFT as `firstTokenTime - stepStartTime`. rustX retains its native
**adapter dispatch → first provider-independent output** contract because its
durable request-start/reconstruction lifecycle precedes actual dispatch. These
metric definitions are not identical, even though the overview presentation is
adapted from Harness.

The browser retains at most eight detail responses. A server lifecycle repair
invalidates affected payloads and pending detail reads; the selected inspector
refetches against the new cut. Connection generation, attachment target, Trace
epoch and pending-read identity fence asynchronous completion. Reattach/resync
replaces the cache. Selection is presentation state, never native authority.

## Presentation and deliberate exclusions

The browser projects native `TraceRecord` summaries into a closed local
`TrajectoryProjection` of Turn models and outside records. Each Turn owns Message
and Step groups. Inspectable structural objects remain in the selection universe;
`ledgerRows` projects a separate measurable semantic ledger. Ordinary rows are
`RecordRow`, `SystemPromptCell`, `ContextRow` or a Calls summary. As in
DeepSeek Harness, the Turn label is the only structural chrome: inline, with an
exact native target, never a peer content row. A Step has no chrome or seat of
its own; its label is search context and Inspector location only, so a Step
with no visible content adds no row.
As in DeepSeek Harness, a Request marker is a gutter dot on the boundary above
the first output its own Step shows after the Request's own System/Context
cells; that row hosts the marker without owning the Request. A Request with no
such output (still running, or followed by a retry) keeps a 10px marker-only
seat; when that seat opens a Turn it grows to 20px for the Turn label, and its
dot leads the content column so it never covers the label. As in Harness,
consecutive Request dots step 8px right per preceding marker seat rather than
stacking. There are no Event/Content headings. Initial System Prompt cells precede
Turn chrome and its rail while retaining their exact Request and Step; a System
row names its change and leaves the prompt to the Inspector. Collapsed Turns keep System
cells, their first main semantic row, and a 20px Step/Tool-call count summary;
they show no Request markers.
Important lifecycle, uncertainty, missing history and truncation remain visible.

The closed display model separates inspectable items from structural headers.
Only `InspectableDisplayItem` retains a native `record` and `owner_record_id` for
the bounded detail cache. SYSTEM, CONTEXT and Request boundaries retain distinct
display keys/facets while sharing their exact Request owner.

A structural header instead has native `attempt_id` (and `step_id` for Step), a
browser-local `display_key`, an `anchor_record_id` that fixes its placement,
and exact loaded membership for scrolling/search. The anchor is the first
visible native record, **not** the structural or detail owner. A proven loaded
Attempt/Step record may supply `native_record` evidence by exact kind and native
structural IDs; no child can supply it. If the native start record is outside the
page, that evidence is absent. No header owns a detail read: no fake detail
domain and no owner-fetch paging. As in Harness, no structure is selectable: the
Turn label is a plain label hanging from the Turn's opening row, and a Step has no
chrome at all.

Keys are JSON tuples, never indexes: record + native ID, system/request-boundary
+ Record ID + Request ID, context + Record ID + Request ID + Message ID, group +
Attempt + native Step (or null for Message), turn + Attempt, collapsed-calls +
Assistant Record ID, and history-boundary + opaque cursor. One Trace
cache supplies Session/Conversation scope. The Trajectory component lifetime is
keyed by Session, Conversation and attachment so local state cannot leak across
authority replacement.

Selection resolution uses a display universe containing base projected items plus
current items produced by collapse/search policy, deduplicated by semantic display
key. Folded Tool calls render as a `CallsSummary` toggle row, as in Harness: it
names the folded calls and expands them, and is never a selection. Base
owner/facet targets remain available when search filters them out, without
causing reads or stealing search focus.

Detail selection stores display key, native owner and tab, plus the Context
Message ID for a Context cell. As in Harness, a newly selected item reopens the
most recently used tab it has, otherwise its own default tab. Double-clicking a
Turn's opening row folds the Turn when it has more than one content row (its
System cells and first content row stay above a `… N steps · M tool calls`
summary); clicking the summary, or Enter on it, expands it. Double-clicking an
Assistant with loaded Tool executions folds its calls. Arrow keys navigate Request
markers and semantic rows; entering one explicitly selects its owner. Escape and a
click on empty ledger space clear selection.

A late detail reply can populate its owner's cache but cannot replace a newer
selection or tab. Crossing the virtual mount threshold restores DOM focus to the
same display key. Inspectable selection retains its exact record and tab; neither
path falls back to a numeric position.

Turn numbers are loaded-window display ordinals. Prepending an older Attempt may
renumber every Turn; it cannot move collapse, selection, detail, search or focus.
One native Attempt owns exactly one Turn and one native Step owns exactly one Step
group even with interleaved records. The first loaded occurrence orders groups,
never assigns membership. Attempt-owned records with no Step form Message.
Unscoped records remain outside Turns. A configuration change committed while
idle (`TraceKind::Configuration`) carries no Attempt of its own; Trace resolves it to the first Attempt started after it,
the rule the turn outline reads its prompt by, so a Turn opens on its own input. Its Inspector shows the
change summary, the exact effective instructions the commit installed and the definitions of the Tools and Skills it
added, changed or removed (before and after), read through the record's detail cut from the content the fact retains, so a configuration no request used stays inspectable. Flattening can therefore bring interleaved
members of the same native structure together, without changing native history.
Retries stay request metadata inside the same Step. Native IDs remain in Inspector.
There is no Attempt-first renderer or compatibility hierarchy.

Calls collapse joins canonical Assistant proposals to **loaded** executions by
Session/Conversation, Attempt, Turn, ToolCall ID and Tool ID. Missing/ambiguous
scope remains uncollapsed. The summary names the folded executions as Harness
does: their count, then the distinct Tool names. Background,
Subagent, Workflow and Interaction never become Subtools. Search temporarily overrides Calls and Turn
collapse, searches only loaded labels/previews/native identities, and performs
no detail or history reads. Search returns only stable semantic cell keys. Turn,
Step and Message labels are searchable context on their member cells, so structural
queries expose actual cells, with native structural chrome carried as metadata. Turn/Step
ordinal phrases match the complete label, not unrelated numbers in cell content.
Ledger filtering and Timeline dimming share this membership: Timeline uses the
native owners of matching cells, without expanding matches to sibling semantic
cells on the same Request. History and structural headers are never search results. Matching cells retain their Turn/group headers; clearing
search restores the untouched collapse sets. History loading lives at the boundary;
as in Harness, scrolling back to the tail resumes following it, with no separate
latest control or toolbar load/count chrome.

SYSTEM mapping is initial prompt → Initial System Prompt; prompt change →
System Prompt Updated; Tools change only → Tools Updated; both → System Prompt
and Tools Updated; both unchanged → no duplicate; predecessor unavailable →
neutral uncertainty. Request-owned ordering is Step group, System Prompt, frozen ordered CONTEXT,
Request boundary. No Session-start SYSTEM is fabricated. CONTEXT retains exact
producer/source, native family, preview and truncation with Request/Message IDs.

TanStack Virtual owns ordinary virtualization with semantic keys. One display
seat + pixel-offset anchor transfers across prepend, boundary/header
insertion/removal and the 100-display-item threshold. The anchor is the first
fully visible seat, so a partly hidden seat above it that shrinks when its
Turn chrome moves to a prepended row cannot shift what the reader sees. There are no sticky full-width structural rows. Native structural focus can anchor
the inline control across a change in its semantic seat. Tail follow
runs only at the tail; content/lifecycle-only repair does not pull a reader down.

The details panel follows Harness `TrajectoryTable.tsx`: a role tag with the
record's Turn · group location (or `Request #N` with its Turn), Harness tab sets per
kind, and existing safe Markdown, Shiki, JSON and artifact primitives. System
Prompt cells show System Prompt and Tools, with Diff first for a native prompt
update; a Diff requires complete predecessor and current prompts, and missing or
truncated evidence is stated, never diffed. User and Context messages show
Summary, Preview, Raw and Source; Assistant messages Summary, Preview and Raw,
with recorded thinking expanded above the answer and their Tool calls linking to
the executions; Tools show Summary, Payload (or Code for a native program
source), Result, Schema and Timing; Requests show Summary, Options, Usage and
Timing. Summaries hold Harness's status, source/hierarchy links and token rows
above titled previews that open their full tab. Only the record's own native
facts fill these views: a detail still loading says so, a failed read shows its
native error, and an absent value uses Harness's own wording. Session-cumulative
usage is shown only when the loaded window starts at the conversation's first
record.
As in Harness, the panel's left edge is a resize handle: drag or the arrow keys
(16px) resize it within 320–720px while the ledger keeps 280px, and a
double-click restores the default clamp(320px, 38%, 440px). Below a 760px
viewport the panel overlays the ledger. A ledger container query at 620px
compacts the event column to role glyphs. No geometry is persisted.

The timeline consumes the exact same `TrajectoryProjection` as the ledger:
Turn boundaries, order and native identities are never reconstructed separately.
Each boundary is the minimum projected span start within its Turn, after the
mode’s timing transform (including duration idle compression). A Turn without
visible spans has no boundary. Structural Attempt/Step timestamps do not supply
presentation coordinates; they remain native Inspector evidence.
Drag focus persists as native record IDs, so prepending history or a lifecycle
refresh only relocates its visible coordinates. It is owned by the Trace cache
epoch that created it: any `replaceTrace` rebase (resynchronizing,
a disjoint or over-bound refresh) retires it, even when the new domain reuses those
record IDs, so no stale focus can dim rows without a visible interval. A drag
that covers no span sets no focus.

Trace epoch owns read-domain lifetime and committed native-ID focus validity.
Timeline coordinate revision separately owns in-flight coordinate-local
interactions. Pointer-down binds a drag, pan or span press to the currently
committed projection. It may commit only while that projection still owns the
interaction; publishing a different projection retires the old interaction
atomically, before it can release into the new projection. This applies to
same-epoch prepend, overlapping refresh and timing updates, including changes
with identical numeric domain endpoints. Record-to-coordinate assignments,
lanes, phase geometry, native Turn boundary positions and mode determine
coordinate meaning; display ordinals, labels and status alone do not.

Retirement discards the draft, viewport and hover along with the press/drag/pan.
New gestures use the new projection. Committed focus stays on native IDs across
same-epoch revisions and is relocated using the current model. An epoch rebase
retires both ownership layers, even with recurring IDs or identical geometry.
Timing lanes are Input / Model / Tools. Request generation is counted once,
never again for canonical Assistant acceptance; Attempt/Step/SYSTEM acquire no
durations. Parallel domain evidence retains overlap. Mode contracts:

| Mode | Coordinates | Width / idle gaps |
| --- | --- | --- |
| sequence | shared Turn/group presentation order | equal width; no clock claim |
| duration | recorded time with one cross-lane union-of-occupied-time transform | measured widths; idle gaps removed; overlap retained |

As in Harness, the toolbar's Duration toggle switches between the two; Harness's
hidden actual-time axis is not exposed. A block's tooltip retains the original
absolute timestamps; normalized duration positions do not replace native times. Missing timestamps
are omitted, zero is valid, single timestamps are markers, and no running end
is synthesized. No aggregate sums overlapping parent/child duration.

See [Web provenance](../web-console/PROVENANCE.md) and its existing source
inventory for inspected versus rewritten upstream paths and MIT notices.
Harness Session Controller, event assembly, Host/Remote, Cordis lifecycle,
provider/workspace authority and dynamic view ownership are excluded. There is
no TUI Trajectory, server search, telemetry platform, new recovery behavior or
compatibility mode. This view deliberately omits unaccepted publication bodies,
Harness-only semantics lacking native facts. Interaction settlement remains in the existing Chat controls.

See [Shared workspace uploads](session-uploads.md) for receipt admission, model paths, shared mutable batches and last-owner cleanup.

The inspector uses entity-specific Summary/Payload/Result/Schema/Usage/Timing and
attachment views, Markdown, the audited Harness JSON tree and code primitives.
Native Bash command content has a shell contract; Write content has source text
but no inferred language. Unknown third-party Tool contracts get structured JSON.
The timing overview supports linked selection, interval focus, zoom and pan.
A span requires two authoritative endpoints in the timing domain being rendered;
Request Model-lane spans use provider-domain `GenerationEvidence`, while Journal
duration remains separate native evidence.

For Tool, Background, Subagent, Workflow, Interaction and applicable Compaction
records, two authoritative endpoints in the record's rendered domain define a
measured span; one endpoint defines a marker. For a Model Request, the native
monotonic/UTC bridge and request-relative provider-terminal position authorize
the provider span. Request start without that usable generation timeline defines
a marker, even if `TraceTiming.ended_at` and `duration_ms` exist. Numeric TTFT
alone cannot authorize phase placement. Journal timing remains authoritative in
Inspector timing facts and can include persistence/settlement latency; it cannot
substitute for a provider endpoint. A silent provider can have a terminal span
without first-output evidence. Zero is a valid measurement, not missing evidence.
These rules govern timed spans; sequence mode uses equal units intentionally.


## Semantic ledger and bounded Tool input

`TraceToolSummary.arguments` is a nullable bounded `TracePreview` of the canonical
JSON arguments: at most 512 UTF-8 bytes, including JSON escapes. The serializer
stops at the byte ceiling instead of allocating an unbounded encoded string.
A cut JSON prefix is presentation text, not a complete structured JSON value.
`truncated` explicitly distinguishes it from complete small arguments; null means
the same-Step proposal is unavailable. `step_tool_call` resolves Attempt, Step,
ToolCallId and ToolId once for both name and arguments. Lifecycle refresh does not
repeat this immutable relationship. Full structured arguments retain the existing
bounded detail path. Results remain the canonical ToolMessage preview; a Tool
name never substitutes for an absent result.

Trajectory orchestration owns selection and cache access; `TrajectoryLedger` owns
virtual geometry and prepend anchoring; `TrajectoryRow` consumes pre-resolved
semantic content and structural actions; `TrajectoryCell` renders bounded content.
The Timeline follows Harness `TrajectoryTimeline.tsx`: a 44px lane-label column
beside a track that clips its own projected domain, so zooming or panning never
draws over the labels or past the edge. Drag focuses an interval (a narrower drag
widens to one block, centred); the wheel zooms about the pointer; a right-button
drag pans a zoomed domain and a right-button click, double-click or Escape clears
the focus. A whitespace click focuses one block-width and scrolls the nearest
record into view without selecting it. Each block shows a delayed tooltip naming
its role, recorded start → end and total, with TTFT and decoding for a Model
block. Its existing projection revision, pointer retirement, epoch and native
focus semantics remain unchanged. Native Request is the Model authority; no
accepted-Assistant duplicate span or Context duration is introduced.

See [Harness convergence and validation](trajectory-harness-convergence.md) for
pinned source mapping and deterministic evidence.

### Lifecycle hooks

A Hook record is rooted at the dispatch claim, or at its settlement when the
handler was never dispatched. The inspector identifies the phase, scoped rule,
native call and stable run ID. The known backend outcome and the applied or
displaced disposition are independent fields. A claimed command or MCP request
can have an unknown external outcome after a crash. Reopening Trace reads
committed evidence without executing handlers.

Match a `before_model_request` run to the request's `hook_context` entry by
`run_id`. `rendered_bytes` and `tokens` include the source label and framing.
`reason` distinguishes `included`, `no_context`, `contribution_limit`,
`step_limit`, `input_limit`, and `recovery_limit`. The request messages show
only the included text. Inspect the Hook outcome to distinguish an empty
reply from a handler failure. An `after_run` event identifies the completed
Attempt, final Assistant message, and normalized finish reason.

Command stdout and stderr and the MCP arguments and reply have separate
bounded field reads. A fork persists its immediate source's Journal ceiling.
List, detail and field reads use that source's Journal coordinates together
with the inherited Ledger prefix. This preserves a rejected submission between
two forks at the same message position.

A fork that creates an independent Session uses the same source
boundary as an in-Session branch. If a separately owned source is deleted,
its composed cursors expire. The destination can still read its own records.
