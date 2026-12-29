# App Server protocol v108

Version 108 removes model-authored approval metadata. Tool arguments retain every field declared by the tool. Approval identifies the prepared call and includes the runtime decision reason. Upgrade the Server, Web Console and TUI together.

Version 107 adds read-only cross-session message search with branch-aware navigation. Upgrade the server and both clients together.

Version 106 adds native peer input and the session inbox methods below. Upgrade the server and both clients together.

Session messages stay in the local catalog. Use `peer/status` with the current Session and up to 50 inbound addresses. It returns an opaque address for the active conversation and the available actions. Only a contact with `may: "start"` includes navigation IDs. An unavailable or Fleet-bound Session has null status.

Set `replies_only` with `peer/setInbox`. This closes new contact and recent-answer reads. Each earlier initiating message still permits one reply. Use `peer/reply` with the current address, the target address, a fresh request ID and the message. A receipt proves durable acceptance. If delivery is uncertain, keep the original request identity. Never issue a second send to learn its outcome.

Code Mode exposes `session__list`, `session__send` and `session__answer` to ordinary Roots. Their addresses expire on branch replacement, archive, retirement or Fleet binding. The answer window counts canonical entries and returns only committed final text. The preceding input identifies its author and does not establish which request the answer addressed.

Version 105 adds workspace instruction edits, scoped skill pauses and template previews. It also carries MCP selection, resource access, service pause and workflow run identity. It removes the main Agent skill list, instruction inheritance switch and Root tool route editors. Upgrade the server and both clients together.

Version 104 pages `fleet/list` with `after` and `next` and adds `fleet/resources` and `fleet/cleanupSession`. Upgrade the server, TUI and Web Console together. Version 103 lacks these methods.

Version 103 combines Fleet membership, Board, AgentCard and task commands with deferred Trace. Clients must upgrade together. A v101 Fleet client lacks deferred Trace and a v102 client lacks Fleet.

Version 102 defers checkpoint Trace records. Clients read the newest page on demand, including for completed Sessions and child Agents. Upgrade the App Server, TUI and Web Console together. Runtime Client v100 applies the same rule.

Version 101 adds MCP tool annotations, scope challenges and external questionnaire actions. Upgrade the App Server, TUI and Web Console together.

Version 100 adds the Python workbench. Update the Server, Execution Client,
Web Console and TUI together. App Server v99 and Execution Protocol v21
peers are rejected during negotiation.

Version 99 changes named agent exceptions for native tools, MCP servers,
MCP tools and plugins from booleans to exposure values. Upgrade the Server,
Web Console and TUI together. Version 98 peers are rejected during negotiation.
See [profile upgrade and rollback](agent-profiles.md#upgrading-agent-profiles)
before editing existing agents.

When rolling back further than v98, also restore compatible workflow files.
Older readers reject explicit workflow `exposure`. Removing `code_mode` would
permit direct calls, so keep those workflows disabled on older servers.

App Server v108 and Runtime Client v101 expose `workflow_delivery` transcript
entries. The `by_workflow_delivery` locator selects a committed journal sequence
within the owning Conversation. It is valid only for file delivery reads.
See [Workflow delivery](file-delivery.md#workflow-delivery) for ordering and replay.

App Server v108 replaces the Code Mode switch with tool mode and native exposure policies. Upgrade the server, TUI and Web Console together.

App Server v108 adds the committed filename to each upload receipt. The Server validates the name with the Session, batch and token. Clients use that name after reconciliation and editor restoration.

App Server v108 and Runtime Client v101 express timeout, wait and deadline durations
in seconds with millisecond precision. For example, `job/output` accepts
`"timeout_seconds": "0.5"` and `command/exec` accepts `"timeout_seconds": 0.5`.
Expiry releases the Job output waiter. A standalone command deadline stops the command.

App Server v108 and Runtime Client v101 add a decimal `handle` to Job observations.
Use it for supervised output and kill requests. The `job_id` on local observations
still correlates native execution events. The protocol retains the `code_mode` Agent Status section
and `code_mode_reset` projection provenance. Clients must negotiate the current
version before they can receive these observations.

App Server v108 and Runtime Client v101 carry both native model retry recovery and
Code Mode child observations. Retry recovery records the state of each retry and
which interrupted drafts were superseded at the same journal cut as the
transcript. A Code Mode tool occurrence carries its child call summary, and the
existing bounded checkpoint and history readers page the native child calls.

`session/traceSearch` searches committed trajectory content for a Session node
and its retained lineage. It accepts `session_id`, `node_id`, `query`, `before`
and `limit`. All whitespace-separated terms must match, ignoring case. The
result is a `session_trace_history` page with an exclusive cursor for older
matches. Search reads the stored bodies independently of the trajectory pages
already loaded by the client.

`session/traceLive` follows transient inspection data for an attached runtime.
Pass a `request_id` for first-output timing or a canonical `tool` occurrence for
raw result content. Pass the response revision as `after` to wait up to two
seconds for a change. A revision of zero means the attachment has no live
runtime. Each runtime retains the latest 32 available successful results up to
64 KiB each in memory.

Version 86 removes `session/projectionDetail`. Historical compaction is read
through `session/projections` alone: every page record carries its own bounded
summary, so the compaction history list and summary expansion no longer need an
itemized checkpoint read. Compaction presentation is unchanged for the history
list and summary expansion.

The Hooks editor uses `hooks/read` to load one rule and its revision.
`hooks/write` checks that revision for edits, activation changes, deletion,
and authorization. Use an empty revision to create a rule. The Server
rechecks the Workspace grant against the current execution target before saving it.

Version 84 added the read-only `hooks/list` method and typed lifecycle-hook
records in Conversation Trace. A Workspace catalog request can bind to the
selected Session's Execution Client. It returns rule identity, phase, handler
kind, tool selector, provenance and authorization status. Input submission
lookup also reports durable hook decisions by the original input ID.
Queued edits require a stable caller-provided `editId` in addition to the
expected pending sequence and revision.

App Server v108 / Runtime Client v101 exposes the exact committed Projection Head
in the finite Compaction inspection header. The native operation's completion
must exist through that header's frozen journal cut and match its checkpoint
and activation identity. Ready and future commits provide no checkpoint here.
The existing bounded Call and physical-request readers retain their frozen
source/cut authority. Normative compaction presentation rules: Web reads one
metadata page of 16 activations plus the active head and opens immutable
disclosures via Enter/Space/pointer across reconnect without borrowing across a
changed authority/node/checkpoint; TUI displays the boxed `[compaction]`
indicator, retains at most 32 visited heads plus one explicit
`/context history [after-activation]` page, and toggles via
`/expand compaction [<checkpoint-id>]`; `/compact [instructions]` enforces the
4,096-byte UTF-8 bound during idle maintenance, while detached background
generation has no client Escape cancellation. Historical reference map and
visual evidence are preserved in
[compaction presentation](https://github.com/Caismis/rustX/blob/archive/pre-pstack-cleanup-2026-12-11/docs/compaction-presentation/README.md).

Independent compaction status separates generating/retrying, ready, foreground waiting
and terminal outcomes by OperationId and admission generation. Ready is not a
committed checkpoint; operation-matched completion cannot clear another operation.
See [asynchronous compaction](asynchronous-compaction.md).

Version 79 integrates model-derived sequential compaction with shared writable
Thread clients and the current Provider, Agent and environment services.
Native `CompactionChunkAccepted` facts identify the operation, accepted count,
exact source ranges and a completed Summary generation. Only accepted chunks
with native generation evidence produce these facts. Live callbacks publish the
persisted facts; cold historical progress is not live execution. Manual
`context/compact` accepts an optional focus of at most 4096 UTF-8 bytes while
the Agent is idle. A skipped result is distinct from a completed checkpoint,
and cancellation remains typed.
The native `context_compaction_skipped` observation publishes the matching
manual receipt and current context without a completed-compaction marker.
Native Trace indexes `CompactionCancelled` and `CompactionSkipped` as distinct
terminal states (`cancelled` and `skipped`), matched to their Started fact by
operation ID. Both retain their actual end time after cold reads; neither
supplies a successful checkpoint or projected Summary detail.

Version 80 publishes cursor-relative typed projection edits. Runtime Client is
v80. Metadata, bounded transcript rows and checkpoint fields reuse the exact
previously published literals; unchanged fields are omitted. Earlier envelopes
are rejected without a compatibility reader.

Version 77 adds the optional LobeHub `icon` slug to Provider source views and
writes. It is saved in the authored Provider, redacted with its other public
fields, and excluded from the inference catalog. Selecting the default icon
omits that field. Native validation accepts only bounded lowercase slugs, never
asset URLs. Servers and clients upgrade together; no older envelope is retained.

Version 76 makes API format a Provider property in source settings: Provider
views and writes carry `protocol`, while authored Models inherit it and reject
a separate protocol field. Resolved invocation views still report the actual
protocol. The native runtime and catalog documents carry no format version;
clients and native servers must upgrade together.

App Server v108 / Runtime Client v101 provide shared writable clients of one native
Conversation, exact Thread and native Attempt identities, instance authentication,
start-or-steer admission, explicit Mailbox queueing, and bidirectional interaction
and Host Tool callbacks. See the [method/identity/owner/test matrix](app-server/shared-control.md)
for the pinned Codex reference, intentional differences, deployment contract and
one standalone client example.

Rust DTOs are the schema authority. All consumers upgrade together. First Send
owns MCP startup, replacing the draft preparation and cancellation RPCs.
Workflow authoring and tool source settings use the shared `tools/catalog` route.
Existing bounded reads, configuration auto-application, file delivery, Scheduler
and Auxiliary capabilities retain their native owners.

The combined release also carries independent Trace repair with bounded
refresh progress and retained read-cut ownership. Publication audits have
been removed from the transcript and checkpoint. An interrupted response with
committed output appears as an Assistant message with `aborted: true`. Its
uncommitted suffix is discarded, and the aborted entry is excluded from later
model requests.

## Agent Plugin management (v108)

| Method | Request and result |
| --- | --- |
| `plugin/list` | Read User, Workspace or Session inventory. Use `binding` and `section` (`references`, `skills`, `mcp`, `resources`, `diagnostics`) for details. Return `next_cursor` with the same query. Limits are 1–32. On `source_conflict`, restart the read. Listing never launches an MCP server. |
| `configuration/sourceWrite` | Use `document_revision` for scoped config mutations (`plugin_package`, `plugin_skill_selected`, `source_tools`, `plugin_mcp_policy`). Use `directory_revision` for `plugin_directory` import or removal, and `expected_installation` for removal. Import from an authorized Server directory or a path relative to the selected Client Workspace. An import receipt includes diagnostics for skipped links, when present. |
| `session/inputsWrite` | Send one `plugin_edit` with the durable Session ID and expected settings revision. `bind` takes the inventory reference’s source, name and release. `disabled` shadows inheritance, and a null value restores inheritance. |
| `plugin/refresh` | Send the target, binding, row refresh revision as `expected_revision`, and `force`. Check version with `false` or request a fresh generation with `true`. Force reload advances the installation’s live release generation for every Session using it. An explicit version check reloads an unversioned package. |

A Workspace request uses its directory and eligible Execution Client.
`last_observed` inventory is stale. Read the current scoped revision before
writing. After a receipt or `configuration/changed`, reread Session inventory
and `session/configuration` for pending, failed or adopted capabilities.
`applied_to_session` and `adopted_ref` report exact adoption evidence.
`skills/read` and `mcp/sourceRead` expose package provenance. Use `tools/catalog`
with the plugin registration for Tool declarations. Explicit `mcp/probe` or
`mcp/catalog` diagnostics use the registration and probe revision.
See the [v108 wire types](../protocol/app-server/v108.ts).

## Cursor-relative projection edits

`session/event` retains one native cursor for each atomic transition. A
`projection_delta` names `metadata.base_cursor`, the immediately preceding
cursor; `metadata.read_cut.revision` is the new cursor. Conversation and
activation remain explicit. Apply every edit against the immutable literals
held before the transition, then run the existing scope, source and cursor
validation and fold the reconstructed transition. Advance Applied only after
the entire transition succeeds. A missing base or invalid index requires the
existing checkpoint/subscription recovery.

The metadata `content` and `collections` edits are absent when unchanged.
`ListDelta` contains ordered `slots`, new `values` and optional `patches`.
An ordinary slot selects the base list followed by `values`; a slot with bit
`0x80000000` set selects `patches[slot & 0x7fffffff]`. Each patch names its base
row and carries only changed typed fields. Stable native identities select rows;
indices do not address loaded history or mutable presentation caches. Read-cut
maps carry removed keys and changed values. `Changed { value: null }` explicitly
clears a nullable field; an absent edit preserves it.

`read_domains_patched` edits the last transmitted transcript page, including its
entry, binding, frontier and deferred-item lists. `message_descriptor_patched`
edits the last transmitted descriptor head; its new descriptor also follows
the base head in the index space. `checkpoint_patched` edits the last complete
checkpoint snapshot, using the latest transmitted transcript and descriptor
head for those two fields. It reconstructs the same complete checkpoint and
retains the original replacement semantics. Tool facts may refine a rendered
row without changing any of these literal bases.

A subscription initializes its own domains. The first transition needing an
uninitialized domain carries the original complete carrier, then subsequent
records share the delta stream. Reconnect/replay and independent Child event
batches establish their own bases. Complete carriers and checkpoints belong to
the current v108/v101 vocabulary; no older protocol is decoded. When editing
overhead exceeds the finite frame budget, an admitted complete carrier is still
valid. Transcript and descriptor display limits remain 32 and 8 rows; native
display events remain bounded to 786432 encoded bytes. The native replay ring
retains its 4096-record/16-MiB limits, charging retained complete carrier evidence
as well as edit bytes. Subscribers retain cursors and initialization bits, with
no additional unbounded event queue or content dictionary.

## Bounded observation and acceptance

A native Replay gap and an unavailable observation source are distinct. Healthy
Replay eviction permits `session/resyncRequired` and a fresh checkpoint. A source
failure instead emits bounded `session/observationUnavailable { target,
registration_id, message }` without a cursor. Admission and checkpoint validation
reject the unavailable source; a retained historical cut is not evidence of live
serviceability. The exact registration fences its unaccepted events at the
transport acceptance boundary. Clients preserve their last Applied Cursor and
loaded state, enter SourceUnavailable, and stop automatic checkpoint recovery.
An explicit checkpoint request may wake one retry of the failed derived read on
the existing Projection worker. Concurrent requests at the same fence share that
physical read and retain the checkpoint deadline. Only its successful current-cut
installation restores serviceability; another failure stops with typed unavailable.
After source repair, explicit refresh can obtain a serviceable checkpoint and new
subscription. Neither transition repeats a mutation or settles execution.


App Server v108 and Runtime Client v101 implement separate attachment, observation
and execution lifetimes. `thread/resume` returns only `attached { target,
configuration_revision, attachment_kind, observation_source }`. The connection's
`session/attachmentStatus { session_id }` returns its current Target/revision or
an absent Target, without loading or attaching. Use it to reconcile an uncertain
Attach receipt on the same open connection. A client releasing a display may
retry detach only against its captured target. A missing or different target
ends that release. Navigation and drafts can persist without a display.
Background activity uses `thread/status/read` and status notifications.
[Shared control](app-server/shared-control.md) describes explicit tool providers
and the lifetime of callback deliveries.

Root observation startup is Attach → Checkpoint(C) → Subscribe(C) → Following.
A first local submission sends its native submission intent before waiting for
this sequence, as specified below.
Compaction display identifies the immutable context checkpoint and its activation.
Derived summaries belong to model-context projection and never become canonical
messages; bounded observation preserves that native ownership.
`session/projections { target, after, limit }` returns the bounded compaction
history: each page record is one immutable activation with its own bounded
`summary_preview`, recomputed from the compaction record at that activation. A
record's summary is the only expansion of that checkpoint; no itemized projected
messages or per-item provenance read exists.
`session/checkpoint { target, trace_records? }` returns `checkpoint { checkpoint }`:
a bounded display shell, exact cursor/read cut, content bindings and collection
frontiers. `conversation/checkpointPage { target, agent_id?, cut, domain, offset,
limit }` loads advancing finite collections at that cut. `conversation/contentRead
{ target, agent_id?, content_ref, offset, max_bytes }` returns at most 65,536 decoded
bytes as Base64, exact end/continuation and readable frontier. A valid reference
read beyond its authorized frontier returns the distinct `invalid_range` error;
the frontier itself is normal EOF. UTF-8 chunks may split code points;
concatenate bytes before decoding. References identify only
CanonicalMessageBlock, DurableTranscriptAudit or LivePublicationPrefix, and grant
no authorization. Runtime/registry and durable/publication owners validate all
source, identity, revision and readable-frontier evidence.

`session/subscribe` returns `subscribed { target, registration_id, after_cursor }`.
Its connection-local registration is PendingReceipt until the serialized receipt
is physically accepted, then Following. Events and Resync carry the exact
registration ID. RecoveryRequired fences every queued but unaccepted ordinary
event, permits its exact Resync, and requires a new checkpoint/subscription.
Resync includes a finite reason, `checkpoint_required` and optional
`failed_at_cursor`; it does not assert what the client applied. A predecessor's
Resync cannot invalidate a successor. Replay remains the native cursor history.

The final registration check, already encoded candidate selection, physical
acceptance attempt and acceptance-state commit hold the same registration mutex.
The acceptance lock order is carrier retirement fence → route table →
registration → native host/projection; native
subscription replacement and App Server installation occur in that boundary.
The WebSocket writer takes the Socket mutex, checks readiness/previous Flush,
then acquires registration only around tungstenite `start_send`. Replacement
acquires neither Socket nor the carrier fence. Teardown marks retirement under
the carrier fence and releases it before closing connection routes. Unaccepted
records are discarded without readiness; physically accepted Stdio records still
finish their remaining bytes and delimiter. Delivery Access retains its existing
revocation/publication boundary. There is no reverse native-to-route callback.
No readiness, Flush, file read or projection materialization awaits inside a
registration critical section.

Writer outcomes are Accepted, Pending, Discarded and Failed. Pending accepted
nothing and is revalidated. Retired notifications are Discarded before readiness;
replacement wakes a Pending writer so a stale queue head advances. Superseded
unaccepted receipts select a pre-encoded bounded `subscription_superseded` error
under the original RPC ID. After Stdio accepts the first positive write it finishes
that exact record and newline, even if registration is subsequently replaced.
WebSocket Flush is not a second semantic acceptance. The client's Applied Cursor
advances only after complete parsing and contiguous fold; TransportAccepted is
not an application ACK.

Request IDs are String or JavaScript-safe Integer, and their serialized JSON fits
256 bytes. Validation precedes method/domain/capacity admission; invalid envelope
IDs return Invalid Request with null ID, while invalid cancellation parameters
return correlated Invalid params. Duplicate in-flight IDs are rejected and exact
admission tokens fence cleanup. IDs remain associated through response disposition
and residual physical work; this is neither durable idempotency nor mutation replay.

Historical Trace detail uses `session/traceHistoryDetail` to capture a bounded
native `CheckpointPage` for the exact selected node. `session/tracePage` and
`session/traceValueRead` continue that immutable source cut; deferred canonical
body references use `session/traceContentRead`, with the same 65,536-byte decoded
limit and indexed source reads as live content. These methods validate the node,
Conversation and source cut on every read. A live node's native Projection bounds
the authorized frontier; an inactive node uses one durable native read cut.
Historical content reads reject LivePublicationPrefix references. They grant no
followable live cursor and cannot activate a node or run a model.

Mutation receipts carry bounded identity/revision outcomes. Configuration writes
return `sources_written { revision, configuration_revision }`; reconciliation
returns `configuration_receipt { scope, version }`; model selection returns
`model_set { settings_revision }`. Independently read current state afterwards.
`configuration/sourcesRead` returns a bounded source projection. A small view is
inline; a larger view has every native field as an inline value or a finite
`SourceFieldRef`, tied to a digest of the exact configuration-owner read cut.
`configuration/sourceValueRead { target, reference, offset, max_bytes }` returns
at most 65,536 decoded bytes of deterministic JSON without allocating the full
encoded field. `configuration/sourcePage { target, revision, field, offset, limit }`
pages native resource revisions, provenance, Agent definitions and MCP inventories
with at most 32 items and 16 KiB inline per item; larger individual items retain an
advancing byte reference. Whole-view, field and row inline values also reject
arrays or maps exceeding 32 entries, even when their encoded bytes are small.
Finite `collections` frontiers describe native totals. Source model selectors
`session_models`, `user_models`, `workspace_models` and `resolved_models` provide
advancing catalog/authoring pages. A changed native source cut returns `read_cut_expired`.
A source write receipt retains the exact candidate digest even when another writer
commits before its response; clients independently read the current source view.

`session/settings` also returns a bounded projection at its exact durable settings
revision. Deferred settings use `session/settingsValueRead { session_id, reference,
offset, max_bytes }`, with the same 65,536-byte chunk maximum, checked byte evidence,
and explicit read-cut expiry. The native Session catalog remains the settings owner.

`session/effectiveConfiguration` returns the native configuration/application
owner's bounded 18-field projection. Its application and process bindings share
the existing native publication fence with the runtime generation.
`session/effectiveConfigurationValueRead` reads exact deferred fields, and
`session/effectiveConfigurationPage` pages source revisions, provenance and
available tools with the same byte and item limits. Cut digests cover every native
field; changed evidence returns `read_cut_expired`.

Fork/Branch return an immutable `editor` locator instead of editor bytes.
`session/editorRead { locator, block_index, offset, max_bytes }` reads one bounded
source canonical block and remints destination-owned upload receipts. Destination
origin must exactly match the locator; source retention failure stays explicit.
Response loss never authorizes repeating a mutation. Serialization overflow becomes
a bounded correlated error, retaining Delivery Access publication ownership and
cancellation/revocation precedence; actual physical I/O failure closes the connection.


App Server v50 adds exact Message-positioned windows and the immutable inherited transcript boundary. Runtime Client v50 carries the boundary independently. App Server v50 also exposes `session/node { session_id, node_id } → node { node: SessionNode }`, an exact native metadata read. v45/v66 peers are rejected before initialization.

App Server v108 / Runtime Client v101 share one Session workspace across Agents
and Workflows (#462). `RuntimeClientAgent.workspace` is the frozen Session
binding path; the isolation, resource-state and handoff object is gone, and
`subagent/disposeWorkspace` with its `workspace_disposed` result is removed.
Workflow views carry no Candidate or handoff fields, Review subjects are Plan
only, the `review_invalidated` settlement is removed, and Session deletion
reports no `workspace` blocker. The five [Agent controls](tool-reference.md#agents)
require a live registry. `agent/answer` takes the attachment target, native
`agent_id` and native `activation_id`. The `agent_answer` result carries the
original receipt for that pair. It never consumes a pending notice.

The protocol includes complete child turn directories and cut-bound history positioning in
both the native RuntimeAttachment and App Server. WebUI parent/child views share
the Harness turn navigation surface, including distant unloaded turns, previews,
active marks and return to latest. Runtime Client's internal vocabulary also
exposes the child reads; its version advances independently.

App Server v108 / Runtime Client v101 distinguish adopted runtime, Agent and mixed
inputs with `TraceKind::Context`. Only wholly human message batches are `User`.
This classification is native and independent of preview text or adjacent records.
There is no old-vocabulary fallback.

The protocol also provides child-owned `agent/trace` and
`agent/traceDetail`. The parent AttachmentTarget grants access; `agent_id`
selects the registered child's own durable Conversation, never a client path.
`agent/trace { target, agent_id, before?, limit, records? }` returns the existing
bounded `trace { page }` vocabulary, with independent opaque child cursors and
lifecycle repairs for loaded interests. `agent/traceDetail { target, agent_id,
record_id }` returns `domain_page { page }` for that child only. Its finite
header names exact deferred fields; `conversation/checkpointPage` and
`conversation/checkpointValueRead` retain the returned cut and Agent identity. Page limits,
byte bounds, heavy-detail redaction and missing-record behavior match the root
Trace. These asynchronous read-only methods neither resume nor settle a child,
work after child process exit, and do not depend on its live inspection socket.
`SubagentObservation.attempt_id` is the exact current child Attempt, cleared at
settlement. Live repairs require that identity and exact request/tool identity;
durable terminal facts always win. Clients must upgrade together to v108/v101.


Child statistics remain available through `agent/statistics { target, agent_id }`.
The result is `agent_statistics { metrics }`: child-owned `ConversationStatistics`,
request-owned context occupancy, and cumulative working intervals (`settled_ms`
plus an optional active interval). The finite occupancy view preserves native
counts and breakdown; a large historical model is deferred under its immutable
request, Compaction Journal sequence, or inherited source. `model_source` is read
through checkpoint ValueRead with item offset zero and an empty path, retaining
the exact checkpoint cut across all chunks. It never selects the current model.
Usage, cache hit, request coverage, turns,
steps, model/tool time, TTFT and decode speed share the main conversation's
native definitions. Historical inherited execution is excluded from child usage.
The read uses only the parent's owned child store, never starts or resumes a
child, and is independent of transcript pagination. It reads one finite aggregate
attached to the original native Journal rows, together with the captured occupancy
header. No original event, request or canonical message body is hydrated for
statistics, and no per-Child read cache is retained. Missing required aggregate
evidence returns an observation-source error rather than an older total.
Active clocks carry native
`started_at`, `observed_at` and `running`; non-running clocks freeze at the last
observed fact. `running` is current driver execution evidence, not `AgentState ==
Active`: Stopping may still own work. A durable Attempt terminal ends its interval
before physical cleanup; missing terminal evidence alone never permits a clock
to advance. No wire shape or protocol version changes are required by this
semantic correction. Clients must upgrade together; previous versions are rejected.

The latest Turn clock preserves exact native timestamps even when a retained
Attempt ID is too large to inline. `attempt_id` is then null,
`attempt_id_deferred` is true, and `attempt_id_source` identifies the original
AttemptStarted Journal sequence and top-level `attempt_id` field. Read it through
`conversation/checkpointValueRead` with domain `journal.<sequence>`, item offset
zero and the advertised path. Continuation retains the first captured cut. The
server checks the original finite Journal kind and source ownership; a modified
locator cannot select another field or widen the cut. No substituted Attempt ID
is created.

App Server v50 introduced committed-delivery access (#454):
`delivery/read`, `delivery/locate`, the `session_file_location` result and the
per-connection `ServerCapabilities.delivery_access` report. In v108, successful
connection authentication grants common ordinary API eligibility. See
[Committed delivery access](#committed-delivery-access-v50).

App Server v108 / Runtime Client v101 refresh retained Trace input ownership at the
current read cut. See [Trace retained-input ownership](#trace-retained-input-ownership-v50).

App Server v108 / Runtime Client v101 remove manual Session configuration adoption:
`session/adoptConfiguration`, the `configuration_adoption` error, the available
candidate on `ConfigurationApplication` and the Runtime Client adoption
eligibility are gone. Native commits prepared configuration automatically and
records each commit as one `configuration_applied` fact. See
[Automatic Session configuration commit](#automatic-session-configuration-commit-v108).
Only the one current version is accepted.

The preceding v34 separated upload preparation/status from a bounded binary
carrier and added native upload operation correlation (#434).

App Server v33 / Runtime Client v57 added caller correlation to `context/compact`
and bounded native release/result evidence in the context projection (#435).

The preceding v32 generation removed the forgeable public Session-file read method introduced
in this PR's reviewed v31 state. Product Host file access now uses a separate
credential-authenticated native seam, outside the ordinary Method vocabulary.
Runtime Client v56 added typed canonical delivery facts. The preceding main's
App Server v30 introduced cut-bound native turn outlines and transcript windows.

The previous App Server v29 / Runtime Client v56 combined main's Harness semantic ledger with
required configured Tool inventory, capability-gated image admission, and Bash
presentation metadata. Every earlier version is rejected; there is one current
mandatory vocabulary and no compatibility decoder.

App Server is the only external product control protocol (#428): a bare
`rustx` prints help, and no process serves the Runtime Client envelopes to a
client. Runtime Client v56 removed its Session catalog requests, results and
views; App Server v30 replaced the root transcript paging vocabulary for Issue #430.

App Server v28 / Runtime Client v53 introduced bounded canonical Tool argument
previews in Trace summaries. Full structured arguments remain in the bounded
detail path. Current incremental read-domain and Session catalog ownership,
finite Jobs, and durable Agents retain their native authorities.
Agent send-message success acknowledges child canonical acceptance. A Delegate or Guidance
frame proven unwritten returns `agent_not_delivered`; acknowledgement
loss after a write attempt returns `agent_delivery_unknown` and
must never trigger automatic replay. Both identify the durable Agent.
Job wait/cancel returns a bounded native lifecycle receipt or the typed
`job_publication_abandoned { job_id }` failure when its owner has exhausted
publication and relinquished all remaining callbacks. This failure never
turns a retained publication candidate into a canonical terminal result.

`job/list { target, active_only?, cursor? }` returns `job_page { page }`. The page
contains `jobs` in reverse admission order, `returned`, `limit` (64), `matched`
(exact decimal string), `truncated`, and `next_cursor` (null on the final page).
Pass the opaque continuation to `job/list` with the same `active_only` (default
false). The first request fixes membership, including the activity filter.
Later admissions are excluded and each page reads current lifecycle states.
Oversized fields remain deferred. A different registry or filter invalidates
the cursor. Omit it to start a fresh listing.

Version 27 / Runtime Client 52 add `read_domains_updated`: native bounded decorated
transcript (including response/TurnProcess/statistics), occupancy and Todo facts.
Tool assembly carries exact native `arguments_json`; `session/trace` accepts bounded
loaded record identities and returns independent `page.updates` lifecycle repairs.
Ordinary publication suffixes remain deltas. Clients require contiguous exact
cursors; snapshots initialize, recover, or explicitly reconcile. The Web reducer
and Chat frame contract are documented in [CHAT.md](../web-console/CHAT.md).

`jobs`/`job_updated` carry
`job_id` and terminal lifecycle; `agents`/`agent_updated` carry stable `agent_id`,
parent lineage, child ConversationId, current/latest activation identity and explicit
Admitting/Active/Stopping/Inactive/Unavailable state. Controls route directly to each domain owner. A
resumed activation updates the same Agent row. Only current v108 generated artifacts are retained, following repository policy;
Older peers are rejected without a compatibility decoder. See
[Jobs and continuable Agents](jobs-and-agents.md).


The reviewed #406 contract introduced App Server v23 / Runtime Client v49. The
#409 follow-up replaces separate successful/terminal process DTOs with native
`TurnProcessView`: exact Attempt ownership on each committed process member,
whole-process message/tool counts, immutable `control_cursor`, native clock and
one semantic owner for running, completed, cancelled, failed, timed-out and
limit-exceeded outcomes. Native evidence seats the control; bounded pages resolve
ownership without browser adjacency inference. Failed/stopped processes remain
open across reconstruction and paging. `CompletedResponseView` retains finalized
answer/TurnTail provenance and actions. Lineage remains selective: finalized
completed-response provenance may cross into children; unsuccessful source
execution outcomes do not. See [the Web Chat boundary contract](../web-console/CHAT.md)
and [archived terminal-process ownership notes](https://github.com/Caismis/rustX/blob/archive/pre-pstack-cleanup-2026-12-11/docs/issue-406/terminal-process-ownership.md).
Only App Server v108 / Runtime Client v101 are supported. Earlier peers are rejected without compatibility paths.

The earlier v22/v49 revision introduced native whole-conversation Turn/Step
totals, measured request timing, the latest exact Attempt clock, and authored
`SessionModelsView::Available.default_model` from the same creation capture as
its catalog. The current v108/v101 pair retains these capabilities. A browser product preference can
seed new Session intent; it does not alter authored configuration or existing
Sessions.

The historical v21/v52 revision introduced `completed_process` on transcript
entries, using committed Assistant identities and exact Tool occurrence owners
to identify a successful Attempt and its final response. v27/v53 replaced that
field with `turn_process`, extending the semantic owner across outcomes. The store
retains exact completed-process members in lineage provenance, remapped by the
native copy owner; this selective lineage policy is unchanged.

The v20 Trace predecessor/catalog vocabulary from #394 is retained unchanged.

App Server v19 made resource-diagnostic attribution a native fact
(Issue #392). `ResourceDiagnostic.subject` is a required tagged member:
`{kind:"resource", family, name}` for a diagnostic of exactly one resource
identity, or `{kind:"collection", family}` for a failure of a family's source
document or collection as a whole. Native decides it where the identity is
known — the catalog entry keyed by that identity — and the former `identity`
member, which carried a loader field path such as `mcp_servers.<id>`, is now
`field` and locates the failure only. Before v19 a client had to infer
ownership from that path or from a source file several identities share, and
the second inference attached one MCP definition's failure to every sibling in
the same `mcp.toml`. The same `CapabilityInspection` travels in the Runtime
Client snapshot, which advanced to v45 for the same reason. v18 and every earlier
version are rejected; there is no dual handling and no compatibility shim.
Generated v18 artifacts are removed.

App Server v18 added `ConfigurationApplication.sources`: the ordered authored
source owners one configuration application composes (Issue #391). Its existing
`scope` is an application-scope key — a Session identity for a Session
application, `SourceTarget::application_scope` for a source application — and
carries no source ownership at all. Before v18 a client reading
`session/configuration` had no native fact naming which authored document owns a
failed Session configuration, so owner-specific Settings navigation had to parse
the scope string; that inference is wrong, because `configuration_application`
resolves a Session application by Session identity. `sources` is the native fact
instead: the User source always participates, and a Workspace-rooted capture also
names the exact canonical configuration directory it was taken from. It is a
required member of a type in a strict vocabulary, so v17 and every earlier
version are rejected; there is no dual handling and no compatibility shim.
Generated v17 artifacts are removed.

App Server v17 added `session/summaryInvalidated`: the Session-scoped
post-commit metadata invalidation that lets a live client reread authoritative
Catalog metadata after an asynchronous display-projection publication
(Issue #386). It is a new notification method in a strict vocabulary, so v16
and every earlier version are rejected; there is no dual handling and no
compatibility shim. Generated v16 artifacts are removed.

App Server v52 also carries v16's producer identity on Trace context additions
and typed accepted contributions on request detail. These are historical
RequestSnapshot facts, not live Todo/Goal authority. See
[native contribution lifecycle](native-context-contributions.md)
for atomic startup and same-step reuse. Generated v14 artifacts are removed.

App Server v108 identifies one complete mandatory vocabulary, including exact
`session/summary`, bounded historical Trace detail, and read-only Subagent
transcripts. Initialization and WebSocket admission reject v96 and all earlier
versions.

The App Server protocol is rustX's public client boundary for the TUI,
Developer Web Console, future Web UI, and SDKs. Rust DTOs in
`src/app_server/protocol.rs` are authoritative. `AppServerConnection` in
`src/app_server/connection.rs` is the transport-neutral semantic endpoint: it alone
admits requests, reserves and registers attachments and accepts final replies, then
routes each admitted request by an exhaustive request-family classification to the
catalog, history, configuration and runtime handlers under `src/app_server/connection/`.
`src/app_server/rpc_error.rs` is the one native-failure to JSON-RPC error mapping.

```text
one client connection → AppServerConnection (initialize once)
                           ├→ SessionController: durable Sessions and graph
                           └→ SessionRuntimeManager: live incarnations
                                 ├→ Session A: host → ConversationRuntime
                                 └→ Session B: host → ConversationRuntime
```

The host's projection, attachment admission, replay ring and native controls
are reused. Clients do not initialize or wrap an inner Runtime Client protocol.
The TUI consumes these generated DTOs through one typed App Server client, with
stdio and WebSocket adapters. See [TUI architecture](tui-app-server.md).

## One protocol, multiple transports

#284's topology unifies semantics, not transports. #288 owns the versioned
JSON-RPC DTOs, transport-neutral endpoint, generated client schemas and direct
semantic conformance. #36 binds the same `AppServerConnection` endpoint to
concrete stdio JSONL and WebSocket transports. Neither transport defines Session,
execution, interaction, cancellation, history, residency, or replay semantics.

Ordinary local TUI mode uses first-class App Server stdio JSONL to a
TUI-owned child; browser and existing/remote TUI clients use WebSocket to an
externally managed server. The ordinary local TUI does not need a loopback
WebSocket merely to consume the unified App Server protocol. This App Server stdio
binding and the remote WebSocket binding carry the same generated App Server DTOs.

### Connection lifetime versus process ownership

For either transport, connection EOF/close releases that connection's external
attachments. It does not fabricate turn cancellation, interaction settlement,
Session unload/delete, or server shutdown. Explicit detach has the same separation.

In local self-hosted mode, `rustx-tui` owns
`rustx app-server --listen stdio`. Normal TUI exit explicitly shuts down that child
through the process lifecycle seam. This is owner-driven process shutdown,
not transport EOF semantically cancelling work. Persistent execution across TUI
exit requires an externally managed App Server; WebSocket/existing-server TUI
disconnect never shuts down that process. SIGINT/SIGTERM enters the shared server
drain contract described below.

## Standalone startup

One process captures one User home and fixed configuration/resource/runtime
bindings. It creates one durable Session controller and residency manager; it
has no global active Session.

```sh
rustx app-server --config /private/user/rustx.toml \
  --runtime-root /private/user/runtime --listen stdio
rustx app-server --config /private/user/rustx.toml \
  --listen ws://127.0.0.1:8080 --token-file /private/user/socket-token
```

Defaults are `~/rustx/rustx.toml`, `~/rustx/.agents`, and `~/rustx/runtime`.
`--config` replaces only the User document. Both explicit path bindings must be
absolute. They are fixed process bindings. Each Session's explicit cwd selects
exactly its Workspace document and `.agents`; no ancestor accumulation or rustX
Workspace trust gate exists. Transport credentials remain a separate owner.

Exactly one transport is selected. Numeric IPv4/IPv6 WebSocket addresses may use
port zero. Bound readiness is reported on stderr; stdio emits no banner. A stdio
connection may use pipes or Unix socketpairs. The internal child process entry
point is separate from the public App Server protocol.


## Transport framing and admission

Stdio reads one UTF-8 JSON-RPC message per LF-terminated record and writes one response
or notification per LF-terminated record. LF is excluded from the payload limit;
a CR before LF counts toward that limit and is ordinary JSON whitespace. EOF at a
record boundary and broken pipe close the connection. Unterminated EOF, invalid UTF-8,
and oversized records fail the transport before dispatch. Malformed JSON and invalid
JSON-RPC instead receive the existing protocol error envelopes, and the connection
remains usable. All diagnostics go to stderr.

WebSocket uses `tokio-tungstenite` 0.30 without TLS or compression features. One
complete text message is one semantic request. The library reassembles fragments
before dispatch, validates UTF-8, enforces frame/message bounds, and handles control
frames. Binary messages, oversized messages and invalid framing terminate that client.
JSON/JSON-RPC errors behave exactly as on stdio. No binary protocol, multiplexed
subprotocol, REST API, or alternative Session API exists.

### Instance WebSocket credentials

All WebSocket listeners, including loopback, require one startup-loaded mode:
`--token-file` or `--token-sha256` for a capability bearer, or
`--shared-secret-file` for HS256 JWTs with required `exp`, optional `nbf`, and
configured `--issuer`, `--audience`, `--max-clock-skew-seconds` checks.
A native peer uses `Authorization: Bearer <credential>`; a browser offers
`rustx.app-server.v108` and `rustx-token.<base64url-no-pad(credential bytes)>`. Both use the same validator.
Ambiguous carriers, unknown credential offers and query strings fail closed.
Authentication grants every ordinary client equal instance-wide API eligibility.
Stdio trusts its OS owner and accepts no network credential flags. JWT expiry is
checked at upgrade and does not terminate existing connections or accepted work.
See [shared control and authentication](app-server/shared-control.md) for exact
bounds, startup rotation, browser Origin responsibilities and the pinned reference.

The trusted host supplies this token to authorized clients. It owns secure token
delivery/storage, redaction of handshake headers in proxy logs, browser origin/CSP
policy, TLS termination (`wss://` externally), network access, OS identity/isolation,
and process supervision. Use secure termination for non-loopback deployments. All
admitted clients act within the same user environment; rustX adds no accounts,
tenancy, workspace ACLs, or authentication inside `initialize`.

The [local Web launcher](../web-console/CONNECTION.md) implements delivery through
a separate browser launch-token exchange and a process-ephemeral browser proof in
origin-scoped sessionStorage (not a Cookie). A dedicated header authenticates
same-origin carrier APIs. Its bootstrap returns the exact native
endpoint/token; the browser then connects directly using the v108 subprotocols above.
The browser launch credential is never a valid substitute for the native credential.
Remote Web attachment is explicit Settings configuration. Neither browser login
nor remote attachment grants Product Host Workspace filesystem authority.

### Finite delivery policy

| Bound | Value | Terminal behavior |
| --- | --- | --- |
| Complete JSON-RPC record | 1,048,576 encoded UTF-8 bytes | Reject oversized input before dispatch; substitute a bounded correlated response error or exact-registration Resync for oversized output |
| Stdio read buffer | 8 KiB | Incremental bounded record assembly |
| In-flight request-ID associations per connection | 50 | Bounded request-capacity refusal; 32 attachment lifecycle waits, eight Child observations, six ordinary RPCs, two Session metadata operations and two reserved controls |
| Outbound queue per connection | 32 messages | Pause candidate production; a completed reply waits at most 10 seconds for capacity |
| Pending application/interaction callbacks | 128 instance-wide | Refuse new callback admission at capacity |
| Callback candidate queue per client | 256 typed messages | Close only the overloaded client; replay can hold the entire pending bound plus its resolutions |
| One outbound write including flush | 10 seconds | Drop writer future and close |
| WebSocket frame and assembled text message | 1,048,576 bytes each | Library rejects excess before dispatch |
| WebSocket read buffer | 128 KiB | Fixed library buffer |
| WebSocket write buffer | Flush immediately; maximum 1 MiB + 1 KiB | Fail on excess |
| WebSocket clients, including pending handshakes | Configured (default 32) | HTTP 503 where writable, then close |
| WebSocket handshake | 5 seconds | Drop incomplete socket |
| HTTP handshake parsing | Library bounds: 64 KiB / 512 reads / 124 headers | Reject excess; library also rejects pathological tiny reads |
| External Session attachments | 32 per connection; configured process total (default 64) | Typed attachment capacity rejection |

The outbound queue holds at most 32 MiB of encoded payload plus one message being
written. The separate callback candidate queues retain bounded typed requests and
resolution notices; encoded callbacks pass the same 1 MiB record ceiling before
physical handoff. Request futures, current decoding/serialization, and library framing buffers
are additional bounded transport work. Native runtime state and result construction
remain under their existing owners; these transport limits are independent from residency quotas.

Ready observations alternate with protocol progress (a completed response or
incoming-message admission), starting with protocol progress. At most one ready
notification precedes each progress step. Since there are at most 50 pending
requests and only input admission can add another, ready input cannot wait behind
more than 50 response completions plus 51 observations. Conversely, continuous
input/response traffic cannot starve a ready notification. No backlog drain,
sleep, queue expansion, or semantic bypass is needed.

Each physical connection has one serialized writer. Requests can overlap across
Sessions, and responses may finish out of order; clients correlate by JSON-RPC ID.
Transient saturation pauses native notification consumption before candidate
materialization. Each admitted request may wait for a queue slot under its existing
request association; it acquires the slot before encoding the reply. At most one
immediate, unadmitted-input reply may wait separately, after which input is
backpressured. The serving loop still polls the writer, shutdown and already
admitted requests and controls. No extra encoded queue or semaphore is introduced.
A completed reply has one absolute ten-second capacity deadline; the subsequent
physical write has its own unchanged ten-second deadline. Polling does not reset
either budget. Sustained inability to accept output retires the physical connection;
all attachments share that transport, but their native execution continues.
Teardown drops input/request-waiter futures and explicitly closes the attachment
connection. It retires unaccepted records and joins the physical writer; an accepted
Stdio record retains its remainder and delimiter within the write deadline.
Already admitted runtime operations continue under their existing server owners.
A mutation whose response is lost has an **unknown outcome**: no transport retries it.
Reconnect with initialize/attach/checkpoint/subscribe and inspect authoritative state.

The Web typed request layer gives `thread/resume`, `agent/wait`, `job/wait`,
`context/compact`, `mcp/sourceRead`, `mcp/probe` and `configuration/sourceWrite` no generic response deadline. Their native
initialization, admission or settlement owners govern the wait. In particular,
attachment preparation before submission remains unarmed even after 60 seconds;
first submission arms the native absolute MCP readiness deadline. Web cannot
retire that healthy attachment using its ordinary 30-second response clock.
Source writes retain their ordinary bounded RPC slot while the native owner
publishes the revision-fenced file and captures affected configuration consumers.
Accepted source size and consumer count do not imply a 30-second completion
bound. The client waits for that owner's receipt rather than abandoning a
healthy connection during publication; this neither acknowledges early nor
changes the file's durability. Real connection loss still reports an uncertain
mutation, and no write is replayed. Source reads and other ordinary RPCs retain
their response clocks.
`agent/sendMessage`, ordinary RPCs and Session metadata operations retain that
30-second deadline and existing response-loss disconnect behavior. A lost
`thread/start` response remains an uncertain mutation. `agent/interrupt`,
`job/cancel` and `turn/interrupt` return finite cancellation-intent receipts; they
never wait for physical settlement while occupying reserved control capacity.
Actual socket close/error settles each pending operation once; transmitted
mutations remain uncertain, waits are abandoned without cancellation, and no
request is replayed.

Web, TUI and Native admission reserve 32 attachment lifecycle, eight observation,
six ordinary RPC, two Session metadata and two control positions. The attachment
lane uses the existing 32-attachment connection bound; a thirty-third local
attachment request is refused before ID allocation or send. Its association stays
owned through response disposition. Six or even 32 cold attachments cannot
consume metadata, ordinary or control capacity.

The metadata lane admits only `session/read`, `session/settings` and
`thread/start`. Reads are inert native catalog operations; creation authors a
durable Session identity without initializing MCP. They keep fresh node/cwd
resolution and first-Conversation creation available before control submission
intent. No authorization cache replaces those fresh reads or final Product Host
exact-root validation. Web metadata has two dispatched requests and shares the
existing 64-request bounded pending queue. Its 30-second response clock starts at
actual send; queueing does not consume it. TUI uses the same finite positions and
retains its existing absence of a response clock.

Lifecycle controls (`agent/interrupt`, `job/cancel`, `turn/interrupt`) use the reserved
positions. Saturated ordinary, metadata, observation and attachment lanes cannot
delay an otherwise admissible exact cancellation. Full control and attachment
lanes reject new local admission before send; metadata and observation requests
retain bounded pending queuing. The existing 64-request queue/uncertainty bound
remains; cancellation has no browser queue, retry or replay. Socket loss after
transmission still leaves cancellation uncertain under the response-loss contract
above. Connection generations and attachment-target checks fence result adoption
after reconnect, detach or target replacement.

`AppServerConnection::close()` is permanent and idempotent. Its route-table lock
linearizes close against attachment reservation/claim/commit, including pending loads.
It releases exact external claims even if concurrent tasks retain an `Arc`; it never
cancels execution, settles an interaction, unloads a runtime or edits history. Transport
termination has one cleanup path. A stale attachment cannot control its replacement. Native operation authority is
captured under the close/admission lock and retained only in the manager-owned
operation task; subsequent detach cannot revoke an already-admitted mutation.
Connection-local subscription delivery still ends with the attachment.

SIGINT/SIGTERM commits server drain, supervises every resident runtime through
native settlement, and then terminates transport tasks. Stdio EOF only detaches;
the child awaits a signal while its owner lives. One WebSocket client closing never
shuts down the listener or any other client. A deadline or second signal forces
host termination without claiming semantic settlement.

See [final composition acceptance and dogfooding](app-server-acceptance.md) for
the reference product-host boundary, coverage map and two developer flows.

## Transport validation

`tests/support/app_server_conformance.rs` supplies one expectation set for direct,
real-process stdio and real-process WebSocket drivers. Boundary tests additionally
cover handshake admission, fragmented messages, exact size limits, JSON error recovery,
process bootstrap/readiness, correlation, listener survival and process ownership.
Native provider/interaction gates establish disconnect behavior. Controlled byte pipes
exercise transient and sustained queue saturation, request admission saturation and a paused-clock write
deadline; timeouts elsewhere are only outer liveness guards.

## JSON-RPC and initialization

Requests use JSON-RPC 2.0: `jsonrpc: "2.0"`, a string or integer `id`, a `method`,
and typed `params`. Responses contain the same ID and exactly one of `result`
or `error`. Notifications have no ID. IDs correlate requests only; repeating
an ID does not deduplicate a mutation. Integer correlation IDs must fit the
JavaScript safe integer range. String IDs are recommended for arbitrary IDs.

```json
{"jsonrpc":"2.0","id":"init-1","method":"initialize","params":{"protocol_version":108,"client":{"name":"example","version":"1"},"presentation":{"images":true,"questionnaires":true,"reviews":true}}}
```

`APP_SERVER_PROTOCOL_VERSION` is independent of crate, manifest, journal,
event, and local TUI stdio versions. Unsupported versions fail; there is no
downgrade. Initialization stores bounded client diagnostics and presentation
capabilities once per connection. Presentation capabilities do not change
authorization, canonical content, interaction admission, or execution.
Server capabilities advertise multiplexing, shared writable admission,
headless interactions and an explicit experimental-method list (currently empty).

Parse, envelope, method and parameter errors use JSON-RPC codes -32700,
-32600, -32601 and -32602. Domain failures use -32000 with closed typed data.
Internal storage/provider details are not reflected into arbitrary wire errors.
Errors with unknown correlation use a null ID. Client notifications receive
no response and cannot invoke request-only mutations. Batch requests are not
supported in the current protocol; pipeline individual requests instead. This limitation is
explicitly rejected as an invalid request before any action occurs.

## Submitted Session creation

`thread/start { settings, submission: true }` is the Web first Send. The
App Server captures its monotonic receipt at admission, before asynchronous
configuration resolution, capacity reservation or runtime loading. Under the
Session catalog publication lock, the creation reservation becomes one loading
flight. Its deadline is derived from the original receipt and the admitted
startup policy. Session-owned MCP discovery runs as part of that flight.

`session_transition` acknowledges the durable Session identity while runtime
loading may still be pending. Web attaches to that Session, uploads files and
sends input through the existing operations. It retains the exact Session and
input across the creation ACK, and preserves the outcome across navigation or
disconnect. Ordinary `thread/start` with `submission` omitted or `false` creates
the identity without starting the runtime or arming a readiness clock.

Workspace selection and catalog navigation can read configuration. A user can
request an MCP tool listing or probe explicitly before creating a Session.

## Submission-triggered MCP initialization

`session/submissionIntent { session_id, node_id }` returns
`submission_intent_accepted {}`. It is a side-effecting control operation in the
attachment family, available before an attachment exists. Native captures its
monotonic receipt before resolving the target or awaiting an MCP-dependent load,
attach, claim or readiness operation. Clients supply Session/node identity, never
a clock value. The method requires the exact node; there is no omitted-node
form. Clients resolve missing selection metadata through MCP-independent Session
reads before attachment, and use that same node for intent and attachment.

Because intent can initialize native resources, Web routes it through the same
existing `admitSessionOperation` proof and reserved-dispatch-slot validation as
attachment for existing Sessions. A missing or canonically replaced
Workspace root refuses dispatch before intent reaches Native. Removing a
registration does not revoke configured-root authorization; the existing
[exact-root policy](open-workspace.md) is unchanged.

At synchronous host Control admission, Native captures the semantic receipt and
registers its exact `(session_id, node_id, received_at)` before the request future
can be left unpolled. An existing matching Loading owner receives it immediately,
before asynchronous catalog lookup. A new loading flight consumes compatible
receipts under the same manager registry lock before publishing its entry or
starting source work. Host FIFO ordering covers finite intent registration, never
MCP readiness waits.

The accepted request owns the receipt through registration. Its RAII lifetime
removes a weak manager index when registration settles; that index is bounded by
existing admitted request owners and owns no Session, connection or draft lease.
Dropping the RPC waiter does not drop the counted native registration job. The
response acknowledges registered intent; it does not submit prompt blocks, create
canonical input, dispatch a provider request or prove MCP readiness.

An existing loading owner and its waiters share one initialization and physical
connections. The first receipt arms one absolute deadline after native policy
resolution: `submission_received_at + effective_wait_timeout`. If resolution or
other work took time, that time is already charged to the receipt. The effective
positive `mcp_startup_policy.wait_timeout_seconds` defaults to 15 seconds and
uses CFG3 User/Workspace complete-object replacement. Checked construction rejects
an unrepresentable deadline. Preparation may have run for an arbitrary period
before receipt without consuming this budget. Already-ready sources and no-MCP
Sessions add no artificial wait.

Durable Pending Inbox or a safe `ContinueAdoptedTurn` is already accepted
executable intent. Native load/headless entry captures a prospective monotonic
recovery receipt before metadata resolution or allocation claim. Read-only
existing `RecoveryEvidence`/`RecoveryPlan` recognition runs before source
preparation, including selected managed Python; only recognized executable work
arms that receipt. Empty/completed history alone leaves the clock unarmed.
Recognition changes no history and does not move native reconciliation or replay.
If an earlier receipt is recognized after a later Send, the shared deadline can
only tighten. For load receipt T0 and Send at T10, the provisional T25 deadline
becomes T15 with the default policy; no new budget is granted.

The preparation batch for Root, admitted Workflows and authorized hooks shares
that deadline
across queueing, negotiation, every discovery page and validation. A qualified
catalog hit can settle Direct declarations without connecting. MCP Code Mode
alone adds no discovery to this batch. Its catalog binds when a script first
searches, describes or calls a Tool. Concurrent intent calls,
reconnection, ownership handoff and phase changes cannot extend it. Later
ordinary messages within the same initialization do not rearm it. A cold
Conversation load after unload starts a new physical initialization, whose first
accepted submission needing preparation owns its wait; it creates no artificial
full-budget delay per message. Direct All and Exact require complete declarations,
and Exact requires every selected name from its source. Failure or expiry for any
Direct source rejects initialization before a model request. The durable creation
acknowledgement and any accepted submission intent remain authoritative. Affected
Workflows are disabled with diagnostics and MCP hooks apply their own admission
rules. Expiry cancels and retires pending preparation. Physical ownership remains
counted until settlement.

Unloading a Loading incarnation retires its shared generic `Initialization`
and joins its owner. A short control mutex orders retirement intent against
prepared native control installation before activation; it never covers SQL or
native retirement. If no native control exists, cancellation publishes before a
publisher can install it. Otherwise retirement invokes the existing native
`PreparationRollback`/drain lifecycle and admission cut before publishing the
cancellation token, after releasing host, registry and control locks. The native
activation CAS still shares the signal's short grant, released before recovery
SQL and Attempt admission. Retirement before CAS or after CAS/before first
admission prevents provider dispatch. A request dispatched first stays owned
through ordinary shutdown. `LoadingCancelled` follows settlement of owned
inactive preparation, not dropping its future.

Accepted receipts bind one exact non-retiring initialization, so a failed
initialization cannot lend a receipt to a retry or resurrect it after unload.
Host drain permanently fences new initialization before its first residency
inventory. Each `begin_drain` recollects owners and issues their native retirement
outside global locks before returning, closing recovered admission even if
activation won earlier. Accepted metadata jobs cannot introduce another runtime
between cleanup passes.

Web first submission records intent before awaiting attachment, including when
opening an existing Session. TUI preserves its early attachment and editable
surface; submitting while attachment is pending records intent independently of
that wait. Prompt content remains locally owned until ordinary inbound admission.
Withdrawing a queued prompt does not restart the native clock. Submission failure
uses existing status and error surfaces.

Successful later runtime catalog/recovery results use native capability validation
and the same lock as next-Attempt admission. When publication wins first, the next
Attempt includes the update. When admission wins, its entire snapshot stays
frozen and publication waits for a later safe boundary. No client call,
new user input, provider/auxiliary request or history mutation is required for
idle publication. Unrelated staged authored configuration remains staged and is
revalidated against the new baseline before its own commit. A failed refresh retains the last-good generation and does not schedule
endless retries. The native commit grant is nonblocking: Busy keeps the result and
defers existing admission while the worker awaits `commit_available` outside the
coordinator, so controls remain responsive. Per-source continuous authorization
rejects X→Y→X completion reuse, while pure rebase retains an eligible fresh retry
and current committed Todo/context/model/sibling state without discovery. A newer
explicit refresh failure keeps its source-scoped diagnostic across older pending
or unrelated sibling success; a newer successful explicit whole-batch refresh
clears it. Superseded source completions cannot publish stale tools or failures.

## Methods and native owners

See [Fleets](fleets.md) for `fleet/list`, `fleet/board`, `fleet/task`, `fleet/card`, `fleet/receipt`, `fleet/command`, and the native Session operations that membership restricts.

| Methods | Owner and semantics |
| --- | --- |
| `initialize`, `server/info` | Connection negotiation and server capabilities |
| `session/searchMessages` | Read-only cross-session search of visible, navigable originals in the local index |
| `session/list`, `session/read`, `session/summary`, `session/name`, `session/tree` | Durable controller; bounded pages / exact identity reads; no runtime composition |
| `thread/start` | Durable creation from explicit Session selections |
| `thread/fork`, `session/branch` | Selected SurfaceRevision R fixes structure; invocation-time native read cut C fixes temporal facts. A required message boundary narrows structure. `side: before` restores ordinary User input. `side: after` includes a durably completed Assistant response and leaves the editor empty. `thread/fork` creates an independent Session |
| `session/deletePreview`, `session/delete`, `session/recoverDeletion` | Native revision-confirmed deletion/recovery; no client-supplied cleanup workset |
| `session/submissionIntent` | Capture first native submission receipt for the Session/node before MCP-dependent attachment or loading; no inbound content or model request |
| `thread/resume`, `session/detach` | Load/reuse a runtime and acquire/release its external control attachment |
| `session/switchNode` | Switch to a selected branch; manager owns retirement and composition |
| `session/checkpoint`, `session/subscribe`, `session/boundaries` | Authoritative projection, bounded replay and lineage-specific user-message pages |
| `session/turns`, `session/history` | The selected node supplies Turn outlines and transcript windows at the same published boundary |
| `conversation/changes`, `conversation/changeDiff` | Read-only, attachment-bound completed-Attempt workspace summaries and immutable per-file comparison hunks |
| `turn/start`, `turn/steer`, `turn/interrupt` | Native inbound and attempt-cancellation owners; acceptance is not terminal execution |
| `item/interaction/valueRead` | Read the current request by its owning Conversation and Interaction ID, including a routed child |
| `item/interaction/request`, client result/error, `serverRequest/resolved` | Originating native coordinator; one broadcast response claim, including routed child interactions |
| `session/settings` | Durable resolved Session selection; model mutation uses `session/setModel` |
| `session/model`, `session/models`, `session/setModel`, `session/selectModel` | Bounded attached Session model/catalog reads and finite mutation receipts; complete authored selections or catalog defaults at exact native binding revision and ordinals |
| `configuration/sourcesRead`, `configuration/sourceWrite` | Native structured User/Workspace documents and exact revisions; bounded semantic-unit CAS writes |
| `session/effectiveConfiguration`, `configuration/reconcile` | Authoritative application state and native rescan/retry |
| `context/compact`, `goal/control` | Existing maintenance and Goal owners |
| `job/list`, `job/status`, `job/wait`, `job/cancel` | Local Jobs, exact waits and cancellation receipts |
| `job/supervised`, `job/output`, `job/kill` | [Supervised Jobs](#exact-job-and-agent-synchronization-v52), repeatable output and confirmed stops |
| `agent/statistics` | Parent `AttachmentTarget` → exact parent registry Agent ownership → existing child store → incremental native usage, timing and occupancy; read-only, no child activation |
| `agent/transcript`, `agent/turns` | Parent `AttachmentTarget` → current parent Runtime Client authority → exact parent `SubagentRegistry` ownership resolution of caller-supplied `AgentId` (never arbitrary child `ConversationId`) → exact owned child Conversation, which remains history authority → bounded read-only durable transcript projection; grants no execution, control, or HITL authority |
| `agent/list`, `agent/status`, `agent/sendMessage`, `agent/wait`, `agent/interrupt` | Durable Agent owner: atomic message/resume arbitration, captured activation wait and finite intent receipt for interruption of that exact reserved/current activation |

`turn/start` starts idle work or steers an open active Attempt at native admission.
`turn/steer` requires `expectedTurnId` and refuses a different or closed Attempt.
Both carry `inputId`. Receipts retain the exact native Turn, disposition, message
identity and inbound sequence. `inbound/queue` schedules an independent turn for
each message in FIFO order. Direct input takes the next safe step and leaves
queued tasks pending. `inbound/steer` promotes one expected queued row or every
eligible queued row through the observed sequence into the running Attempt.

The native mailbox projects delivery in `snapshot.inbound.pending[].message.kind`.
A missing kind means `message` (Steer). Each `queued_message` is a Followup.
An `inject` joins an eligible request without starting work. A `required_result`
can join the active request path until settlement, when any outstanding result
moves to the tail as a `queued_message`. Promotion and settlement preserve the
original ID and acceptance sequence. Pending snapshots list acceptance order,
which can differ from delivery order. Clients use the native kind and receipt
to distinguish steering from queueing even if the Attempt changes during send.
After Stop, direct human input resumes automatic admission.

For native producers, `snapshot.inbound.pending[].delivery` keeps the original
`trigger` and the producer’s `correlation` when supplied. The receiving Session
owns the queue. `message.source` identifies the sender independently of timing.
For archived child reports, the first text block is the child’s exact preview.
The following `runtime_archive` block carries runtime-authored access instructions.
Both blocks share one delivery and one claim.

| Trigger | During an attempt | While idle |
| --- | --- | --- |
| `continuation` | Join the next request | Queue one turn |
| `actionable` | Steer at the next safe step | Queue one turn |
| `information` | Join the next request | Wait for other work |
| `scheduled_prompt` | Wait for an independent turn | Queue one turn |

Unconsumed actionable and continuation results move to the queue tail when
the attempt closes. A terminal result collected by an owning tool leaves the
queue. A wait timeout leaves delivery eligible.

`turn/interrupt` requires exact `turnId`; the native coordinator checks and cancels
that Attempt under one guard. A stale ID cannot cancel its successor. The receipt
identifies the accepted cancellation independently of later settlement.
Web and TUI gestures retain connection, exact attachment and proven Attempt ID.
They may use that retained proof during display resynchronization, but never
guess an unknown or replacement Attempt. Reconnect, replacement, detach or native
retirement fences an old gesture before dispatch. Send, edit and
other commands that require an exact display baseline retain their stricter
observation guards. No client guesses a replacement Attempt or retries cancellation
because its response was lost.

`context/compact` returns the exact invocation outcome: a completed checkpoint in
`context_compacted.compaction`, or a distinct skipped result. It never substitutes
`latest_compaction` from observation, and does not await observation catch-up.
A later operation cannot replace an earlier receipt. Transport loss preserves
existing explicit reconciliation and never triggers automatic compaction replay.

`session/setModel` validates a complete authored selection. A primary-model picker
can set `recover_unavailable_auxiliary` to let an unchanged auxiliary policy
follow the primary model when its referenced model has been removed.
Changed auxiliary policies and invalid profiles still undergo strict validation.
`session/selectModel`
selects catalog defaults through `{ binding_revision, model_position,
profile_position? }`. Positions are native catalog ordinals from the bounded
catalog pages, including deferred entries; they are never indexes in a filtered
display head. A changed native binding revision rejects the choice before commitment.
Catalog publication advances that existing binding revision independently of
capability resource generation; the two revision domains are not interchangeable.
This permits exact model and profile identities larger than the request envelope
without copying those identities into a mutation request. Choosing catalog defaults
replaces primary-model overrides and output limits with catalog defaults while
preserving independently configured auxiliary policies whose models still exist.
Both methods use the same existing capture/resolve/commit owner and return only
the committed settings revision. Neither successful response
replaces the active Attempt's frozen `AttemptModelView`, including when only a
Profile, output budget or request parameter differs. Subsequent independent
Attempts capture the new selection; child work from an older Attempt inherits its
parent's captured authority. A staged source candidate whose baseline a selection
replaces is superseded and prepared again; a selection that loses its own fence
to a newer binding reports `model_selection_conflict`.

Selection errors distinguish invalid complete selections, stale candidates,
unavailable/retired runtimes, persistence failures and committed durability
uncertainty through the existing typed error vocabulary. No error or lost response
authorizes automatic mutation replay. Clients reread Session authority to reconcile
an uncertain result and retain the separately projected running Attempt.
Readback is a current-state observation, not a terminal receipt for an unanswered
request: a native-owned selection may still commit after that observation. A new
deliberate selection uses the existing native revision fences; a true no-op does
not advance them or establish settlement of an earlier request.

The connection admits at most 32 active **plus reserved** attachments. A short
routing-lock transaction reserves capacity before `load` can compose a cold
Session. Success commits that reservation to a route; error or cancellation
drops the reservation. A full connection therefore cannot make a capacity-rejected
Session resident. Connection reservation is request-scoped; residency loading is
manager-scoped once claimed. Cancelling an admitted cold attach releases its slot
but does not roll back the manager-owned Loading flight: it may reach Loaded with
zero external attachments. A later attach reuses that resident incarnation.
Headless residency quotas and idle eviction belong to the runtime manager
policy, independently of request cancellation. Its map is locked only for local routing changes; no lock
spans composition, provider work, interaction settlement or shutdown. Requests
may run concurrently and finish out of order.
One notification consumer uses bounded fan-in over native subscriptions;
there are no per-Session pump tasks or copied event queues.

## Identity and stale control

Each attached request carries `AttachmentTarget`: Session ID, Conversation ID,
runtime incarnation and attachment ID. Each notification repeats that full
target. A connection cannot use another connection's attachment, or silently
redirect an old target to a replacement runtime.

Session IDs identify durable catalog objects; SessionNode IDs identify graph
nodes; Conversation IDs identify linear durable histories. Attempt IDs identify
runtime executions. InteractionRef includes its originating Conversation and
Interaction ID. Attachment IDs identify one host admission. Incarnation IDs
identify one process-local composition. Request IDs belong only to correlation.
None of these are projection cursors or aliases for each other.

After exact attachment routing, the manager admits every live-runtime read or
control operation under its registry lock, requiring the same Loaded incarnation
and incrementing its in-flight count. Internal retirement compares that incarnation
and claims `Loaded -> Unloading` under **the same lock**. There is one ordering:
an operation admitted first may finish; an unload claim first rejects the
operation as `StaleRuntime`, without invoking its native owner. No control path
reacquires a different runtime on behalf of an old attachment.

An admitted operation runs in a server-owned task with a private, non-cloneable
operation lease. The requesting future receives only a one-shot reply channel;
abandoning or retaining that future cannot retain the lease. Lease destruction
releases strong resident ownership before decrementing the in-flight count.
Unload waits for that count to reach zero, then performs native shutdown,
joins the projection worker, and releases the composition/allocation. No
registry lock is held across any of this asynchronous work. The gate is
subordinate to registry residency, not a second runtime state machine.

`context/compact`, `job/wait` and `agent/wait` transfer exact native completion
tails after bounded manager admission. Those waits retain their Host request
ownership and original result, while releasing the manager lease before waiting
for execution settlement. They retain no Runtime, Store or allocation handle;
explicit unload/replacement can cancel the native owner and settle its physical
resources without waiting for a terminal observer to release residency first.

`session/detach` only removes the exact connection-local attachment relationship;
it acquires no runtime operation lease and works even during `Unloading` or after
residency ends. It does not cancel execution, settle interactions, or unload.

Session deletion fences manager admission before coordinating native shutdown.
Every old route becomes unusable at that fence; native `session/closed` observation
retires subscriptions. Other connections cannot publish a replacement writer.
A retirement error does not imply absence: unproven writers remain counted and
fenced. Attachment cleanup does not grant durable deletion authority.

## Attachment and observation lifetime

Protocol v108 admits independently closable writable clients of one native
Conversation. They share its existing execution authority and have independent
subscriptions. Detach/connection loss release only that client's resources;
accepted work, pending native interactions, residency and durable history remain
server-owned. There is no exclusive controller or handoff.

`RuntimeAttachment`, `EventSubscription`, and the local single-runtime endpoint
hold weak host references. The resident composition owns the host and live
resource graph. A successful unload can release that graph and native
allocation locks while stale handles remain alive. Only manager-admitted
server operations may temporarily own that graph; unload drains them first.
Notification waiting never takes an operation lease or retains the host across
an await. Those stale handles fail or return
Closed; they cannot resurrect the host or observe the next incarnation.
Unload joins the projection worker after native execution shutdown, so a final
in-flight observation fold cannot outlive successful resource release.
Removing/destroying a projection subscription wakes parked receivers.

Resume admits an independent writable attachment and returns a bounded identity receipt. Checkpoint
captures one published native cut independently, without materializing content
under the Projection lock. Subscribe installs a native replay subscription and
connection registration together; its receipt must be TransportAccepted before
ordinary events for that registration. Events concurrent with the checkpoint
remain in the bounded native Replay ring. Cursors are monotonic within one
incarnation; a replay gap is reported as `session/resyncRequired`. Clients load a
new bounded checkpoint and subscribe after its cursor to recover.
Invalid re-subscription leaves the prior registration intact. Transcript cursors
are a separate durable paging domain, not event cursors.

### `session/summaryInvalidated`

`session/summaryInvalidated { session_id, catalog_changed }` is invalidation
evidence only; clients reread native authority. With `catalog_changed=false`,
the named Session's summary/display metadata changed, so reread `session/summary`.
With `catalog_changed=true`, catalog membership may have changed and the named
summary is invalidated; reread `session/list` as well. A deleted Session is no
longer a valid summary target. The native catalog visibility commit emits this
for every membership addition (creation or copy) and removal (deletion), including
visible commits whose directory durability remains uncertain. Deletion announces
removal before physical cleanup; cleanup pending, finish and recovery do not
announce another membership transition when membership is unchanged.

It carries no metadata, claims no durability beyond the catalog commit that
produced it, and is not
canonical history, an Agent event, an Attempt event, or a Conversation runtime
cursor. Session display responsibilities never enter the Agent Loop or the
Conversation runtime.

It is addressed by **Session identity alone** — deliberately not by
`AttachmentTarget`. Durable Session metadata belongs to the Session, not to
whichever Conversation of it a client happens to display, so a branch view
receives it, and a client that merely lists a Session receives it without
attaching a runtime.

Ordering is closed by construction: a connection captures its cursor into the
native invalidation log when the connection is created, before it can serve any
request. A publication older than the connection is already reflected in every
read that connection can make; a newer one is delivered live. Nothing can fall
between the initial metadata observation and live observation.

The log is level-triggered and coalescing, exactly like `configuration/changed`
above: per-Session state plus one connection cursor, with no durable replay, no
background queue and no independent scheduler. Display-preview publication is
once-only per Session, so a no-op repair and an already-correct projection
produce neither a catalog write nor a notification. Membership notifications
correspond to additions/removals, not to every catalog write. Lag and disconnect reuse the existing resync
discipline: a reconnecting client re-establishes authoritative metadata through
its ordinary bootstrap reads.

The native owner publishes the invalidation only **after** the Catalog
visibility point, including the post-visibility outcome that reports uncertain
durability — that mutation is visible, and losing it would strand a client on
stale metadata. A pre-visibility failure announces nothing. Recording an
invalidation never waits on a client, a socket, or an acknowledgement, and
never happens while the Catalog mutex is held for client delivery.

### Reading and answering a pending request

A loaded runtime can publish an approval or question with zero external clients.
A new subscription receives each live `item/interaction/request`. Clients enable
answers only while they hold that callback and current control authority. A
row from a snapshot or audit grants no permission to reply.

The callback carries the `InteractionRef` and a finite header. A complete
questionnaire of up to 4096 encoded bytes can travel inline. To fetch deferred
input, call `item/interaction/valueRead` with the current attachment `target`,
`interaction`, `path`, byte `offset` and `max_bytes`. An empty path selects
the original `InteractionRequest`. For example, `["kind","arguments"]`
selects the approval input. The `interaction_value_chunk` result repeats the
ref, path and offset and carries `bytes_base64`, `readable_end` and an optional
`next_offset`. Advance by the decoded length. A changed target, child route
or callback invalidates the partial result. No display revision, page ordinal
or replay membership participates in this read.

Answer or decline using the JSON-RPC ID of that delivery. A replacement
retires the old ID and any partial read. A late `serverRequest/resolved`
names only the retired delivery. Sending a reply proves neither receipt nor
durable settlement. The callback broker accepts one reply across clients.
The originating coordinator chooses the winner among a valid response,
cancellation and timeout. Only that owner can commit a decision. If the
connection drops, enumerate current requests before any explicit new answer.
A read or reconnect never resends an earlier decision. An executable native
question can rejoin its durable tool occurrence after restart. A historical
approval, review or external callback cannot authorize a new execution.

## Generation and validation

### Exact integer wire domains

App Server envelopes encode opaque `u64` identities, sequences and revisions as
canonical unsigned decimal **strings**, bounded to `0..=18446744073709551615`.
For example, both an incarnation and a cursor can carry `"9007199254740993"`
without JavaScript rounding. Their generated domains remain separately named:

```ts
type RuntimeIncarnationId = string;
type RuntimeClientCursor = string;
```

This covers runtime incarnation, event and transcript cursors, Surface revision,
Session model CAS revisions, capability and resource revisions, Goal
references, Workflow revision and run invocation, child
observation revision, compaction generation, and inbound sequence. Natural
string identities and default
document/deletion revision strings remain strings. These are distinct domains,
not interchangeable tokens; do not compare decimal strings lexicographically
for numerical order (use `BigInt` locally if necessary, never JSON bigint).

Bounded domain page values and deferred checkpoint/configuration/settings JSON
use the same Rust-schema-derived numeric encoding. The native source serializer
emits exact typed `u64` leaves as decimal text before an opaque page value or
Base64 chunk is constructed. Range reads preserve that encoding across chunk
boundaries. Authored `request_params`, arbitrary JSON Tool results, and raw Tool
arguments retain their source JSON semantics; the encoder does not infer numeric
domains from their property names. `CanonicalJsonV1` content reads remain exact
bytes of their separately defined authoritative structural representation.

Page offsets/limits, collection and omission counts, option indices, byte and
token counts, durations/retry hints, and Workflow capacity counters remain JSON
numbers, bounded at the App Server codec to the safe integer range. Native
`u16`/`u32` protocol versions, turns, budgets and visit/iteration indices are
intrinsically safe. Signed request IDs are restricted to the safe range; error
and process exit codes are `i32`. Questionnaire exact integers/binary64 retain
their existing lossless string formats. Timestamps remain RFC3339 strings.
Arbitrary user/tool JSON payloads are data, not typed control identity domains.

`src/app_server/wire.rs` applies these rules at the Request/Response/Notification
envelope boundary. Rust/Schemars field types and explicit quantity bounds drive
both serde conversion and the public `schema::protocol_schema()` generator;
there is no second field-name or method-name mapping. Native Rust domain types,
storage and local TUI stdio representations are unchanged. Encode/decode complete
App Server envelopes and use the public schema generator, not a native helper
DTO's standalone serde/schema representation.

### Reproducible generation

Generated client-neutral artifacts are in `protocol/app-server/`:

- `v108.schema.json`: complete JSON Schema generated with Schemars from Rust DTOs.
- `v108.ts`: TypeScript generated from that schema using pinned
  `json-schema-to-typescript` and its committed pnpm lockfile.
- `fixtures.json`: serialized Rust messages, including nulls, string/numeric
  request IDs, timestamps, exact domains above 2^53 and lossless Questionnaire
  numeric encodings.
- `host-upload-fixtures.json` contains serialized Rust host upload requests.

Install once with `pnpm install --frozen-lockfile` in that directory. The single
generation command is:

```bash
cd protocol/app-server
pnpm generate
```

`pnpm check` regenerates and fails on artifact drift. `pnpm typecheck` checks the
Rust-produced JSON literals against `ProtocolMessage[]` and `HostUploadEnvelope[]`
in temporary TypeScript files. CI runs both. Rust conformance tests round-trip the
wire messages and validate them against the generated schema.
Questionnaire `FiniteNumber` uses canonical hexadecimal binary64 strings and
`ExactInteger` uses canonical decimal strings, preserving values beyond JS's
safe integer range. They are not generated as JavaScript numbers. Their custom
Rust schemas describe exactly the serde domains: 16 lowercase hex digits excluding
all NaNs, both infinities and negative zero; and decimal i64 text bounded by
`-9223372036854775808..=9223372036854775807`, with no leading zeros, plus sign, or
`-0`. Every scalar-schema-valid value must deserialize, and every canonical Rust
serialization must validate. Negative tests check both scalar definitions and
nested public Questionnaire requests.

Deterministic App Server tests live under `tests/scripted/app_server/`. Native
provider gates, projection gates and coordinator terminal gates prove overlap,
snapshot/event ordering and response/cancel races. Manager admission/drain
gates prove both operation/unload orders, including abandoned requests.
Composition gates prove transactional final-slot admission and no composition
on capacity rejection; unload capacity tests never poll notifications.
Every exact numeric schema leaf is tested at 0, above 2^53, and u64::MAX, with
noncanonical/overflow/numeric representations rejected. Weak owner probes and native
deletion preflight prove resource release, rather than inferring it from elapsed
time. Timeouts serve only as liveness guards.

## Follow-up boundaries

#36 supplies both stdio JSONL and WebSocket bindings, the standalone App Server
process entry point, and framing/authentication/backpressure/process/connection
concerns. #289 supplies the WebSocket Developer Web Console. #290 makes local TUI
consume stdio JSONL to its owned child and existing/remote TUI consume WebSocket
to an externally managed server, both using this protocol. #291 supplies residency
policy, quotas, idle eviction and graceful process shutdown. None of those
products or policies is implemented by this semantic endpoint.

### Shared transport conformance

`tests/support/app_server_conformance.rs` defines one small semantic parity scenario
and a test-only `AppServerConformanceDriver`: concurrent typed `request` and
`next_notification` calls. `tests/scripted/app_server/protocol/admission.rs` runs it through
the direct `AppServerConnection` adapter now. #36 can include the same support
module via `#[path = "..."]`, supply a fresh connection and two idle Policy-mode
Sessions, and implement drivers that exchange the same DTOs over stdio or WebSocket.

The scenario checks version rejection/initialization, pipelined correlation,
two-Session attachment routing, authoritative configuration-policy publication and routed
events/cursors, snapshots, and detach/reattach without changing incarnation or
runtime settings. It needs no provider timing, framing, retries or network state.
Adapters own transport mechanics, not expected semantic outcomes. This supplements
the detailed owner/race tests; byte framing, limits and process/socket failures
remain #36 tests, not a production transport framework in #288.

## Process residency and drain policy (#291)

Runtime residency is process-local cache/resource ownership, not durable Session
lifecycle authority. Unload releases a live incarnation; it neither deletes a
Session nor changes its durable selections. A later attach cold-loads through
normal current configuration resolution and native recovery.

The bound User `rustx.toml` accepts this process-only table. Workspace
TOML cannot override it, and it is never persisted in a Session:

```toml
[app_server]
# max_resident_runtimes = 8  # optional explicit cap (1..=256); unset = uncapped
max_connections = 32
max_external_attachments = 64
idle_grace_seconds = 300
shutdown_deadline_seconds = 30
```

By default `max_resident_runtimes` is unset. The five-minute idle grace
(`idle_grace_seconds`) allows reuse during ordinary focus changes. Unattached,
idle runtimes can be reclaimed once native work and operations settle.
The thirty-second host deadline bounds operational shutdown. The server enforces
`max_connections`, `max_external_attachments` and 32 routes per connection.
One process represents one user environment. Zero is invalid for each configured
limit. Upper authoring bounds are
respectively 256 runtimes (when configured), 1024 connections, 4096 attachments,
one day of idle grace, and one hour of shutdown grace. Invalid policy fails
before traffic admission.

Configuration resolves the policy once during App Server composition. The host
owns the full process policy and passes only the optional runtime cap and idle
grace to SessionRuntimeManager. The dependency graph is AppServerHost →
connection / transport / SessionRuntimeManager → ConversationRuntime; the
manager never imports App Server types.

When an operator configures `max_resident_runtimes`, `Loading`, `Loaded`, and
`Unloading` (plus reserved creations) all consume that writer quota: the
registry lock checks quota and installs `Loading` atomically; same-Conversation
callers join that flight without consuming another slot. Composition runs
outside that lock. Failure releases a loading reservation; unproven unload
retains its counted `Unloading` slot. Capacity refusal does not queue for a slot.
One native coordinator owns at most one current root attempt, so an explicit
resident slot limit also bounds aggregate root attempts. Pending inbound remains
durable native work; a `turn/start` response does not release an execution permit.
No second root-attempt registry or limiter is introduced. Subagent/Workflow
limits remain with their native domains.

AppServerHost owns process-wide attachment capacity reservations. Each admitted
attachment separately obtains an incarnation-bound RuntimeResidencyPin from the
manager, excluding internal projection/control plumbing. Pins know neither the
global attachment limit nor transport identity. Each connection still permits at most 32 attached
or reserved Session routes; the configured attachment limit applies across the
process. Detach releases only the external relationship. WebSocket close, stdio
EOF, and broken pipe do not cancel attempts or answer interactions. Focusing B
and detaching A does not immediately unload A.

One process reaper checks resident slots once per second using the runtime's
`MonotonicClock`. The grace begins at the first positively verified eligible
scan, never earlier than native settlement. Polling may conservatively add a
scan interval. Timing is reset by external attachment/operation activity or
native admission activity, including work that finishes between scans. Native
eligibility excludes current attempts, compaction, accepted pending inbound,
recovery continuation, pending interactions, background preparation/execution,
unsettled subagents, and counted lifecycle owners (including Workflow,
capability/MCP preparation, interaction callback authority and attempt tasks).
A composed, armed, Active Goal with remaining budget blocks idle eviction so
its next eligible round can start. An absent, disarmed, paused, blocked,
completed, disabled, or exhausted Goal does not keep a runtime resident.
Recovery restores phase and activation. Opening the runtime allows an eligible
Goal to continue. Goal create/resume commits through the existing native lifecycle
boundary and changes its epoch, so a stale idle probe cannot cross a later
continuation authorization.

The native admission change token is invalidation only, not a second work-state
registry. The reaper reads native owners outside the registry lock. At eviction
commit it holds the registry lock, requires zero external attachments and
operation leases, validates activity, and claims native `Running -> Draining`
under the coordinator/lifecycle admission boundary before publishing
`Unloading`. The claim uses nonblocking native lock acquisition; contention
conservatively retains the slot without holding up other Sessions. New attach/control/inbound either admitted its lease first and
prevents that claim, or observes a stale/unloading incarnation. External teardown
runs outside the registry lock through the existing unload owner. No unchecked
check-then-unload window exists.

SIGTERM or SIGINT is the normal shutdown request for both externally managed
WebSocket servers and owned stdio children. The first request commits
`Accepting -> Draining` at AppServerHost's admission mutex, shared by semantic
request, connection and attachment capacity admission. Runtime-targeted request
admission also captures the manager operation lease before releasing the host
boundary, so drain cannot reject a previously accepted runtime operation in
that gap. Before the first residency inventory, the same host admission boundary
permanently closes the manager's native initialization admission. A metadata job
accepted before drain can finish its owned lookup/registration, but cannot create
or activate a new loading incarnation afterward. Existing Loading flights are
cancelled and joined through physical settlement; their receipt provenance cannot
restart them. This is a generic manager lifecycle fence, not an MCP-specific
exception in request semantics. Every `begin_drain` recollects current
initializations and closes prepared native admission outside host/registry locks
before publishing their cancellation tokens and returning. This covers recovery
that already crossed activation but has not dispatched its first request.

Host drain supervises the current residency set while waiting for accepted request
owners, then drains a final inventory to verify cleanup. Both passes supervise all
entries without failing fast. Diagnostics remain readable, but new semantic work
receives `server_draining`. New WebSocket sockets are refused at the transport boundary.
Every reserved/live runtime is supervised concurrently through native shutdown;
operation leases, native settlement, and the existing host projection drain
are awaited before composition release.
Failures are collected without abandoning siblings. Native shutdown may request
cancellation through the existing owners; requesting cancellation is never
reported as proof of physical or durable settlement. Session catalog and runtime
writes already have transactional/synchronous owners, so there is no invented
flush layer. Admitted catalog mutations retain their tasks until completion.

Only proven runtime, accepted-request, attachment and transport settlement yields
`Terminated`. A settlement
failure remains fail-closed, is reported on stderr, and exits nonzero. The host
deadline covers accepted-request settlement, runtime drain and transport exit. Deadline expiration or a
second termination signal takes the explicit forced host exit (code 3), reports
unproven residency resources, and bypasses executor destruction. It writes no
fabricated tool/interaction outcome and does not advertise retained slots as
unloaded. Recovery in a replacement process remains the native durable recovery
contract.

A stdio launcher should send SIGTERM and wait for the child to exit. The server
records its direct parent at startup. Only after transport detachment does it
check for reparenting, immediately and then once per second. If the original
parent has exited, the server starts the same bounded drain as SIGTERM. A live
stdio connection remains usable even if the original parent exits.

`server/diagnostics` is a read-only, initialized semantic request. Its
`diagnostics` result contains lifecycle, configured policy, loaded/loading/
unloading counts, native active-root count, external attachment counts, per-
Session resident identities and operation counts, typed refusal counters,
unload/shutdown failures/timeouts, and transport budgets/counts. This diagnostic Session inventory
contains reserved/resident slots; absence only means no process-local residency.
The ordinary `session/list` response contains durable Session information only. `idle_for_ms`
and `idle_remaining_seconds` are relative, conservative scan facts, not lifecycle
authority. Aggregation happens upward in AppServerHost: manager diagnostics
contain only residency/native samples, transport diagnostics contain physical
connections/queues/failures, and host diagnostics add lifecycle, global attachment
capacity and host refusal/failure counts. None of these snapshots is authority. Native execution facts are sampled outside the
registry lock; this is not a transaction across all runtime owners. No credentials, environments, or runtime handles
are exposed.

Each physical connection has a 1 MiB encoded-message limit, 32 outbound queued
messages (explicit 32 MiB queue byte budget), one additional message being
written, 50 in-flight protocol requests, and a 10-second physical write deadline.
These transport-owned budgets remain fixed, not Session policy. Encoded messages
are bounded before queue insertion; no byte allocation is inferred from object
sizes. Slow consumers are disconnected and release attachments without semantic
settlement. Handshaking sockets count toward the configured connection quota and
have a five-second handshake deadline. Capacity/drain rejection before JSON-RPC
uses HTTP 503 where the socket can accept the response, then closes. stdio owns
one physical connection. Process catalog request ownership is additionally
bounded by `max_connections * 50` outstanding operations; noncontrol admission
stops at `max_connections * 48` to preserve the two control positions per
configured connection. Refusal is `request_capacity`. Other typed refusals are `residency_capacity`,
`attachment_capacity`, and the existing `stale_runtime` for retired incarnations.

## Session workspace uploads (WEB-02A)

`session/uploadPrepare { target, operation_id, files: [{ name, size }] }` accepts
exactly one file per operation and returns
`upload_prepared { transfer }`. `session/uploadStatus { target, operation_id }`
returns `upload_status { outcome }`: absent, unresolved, failed, or ready with the
original native receipts. Preparation uses exact attachment admission. Bytes use
the dedicated capability socket described in [Session uploads](session-uploads.md),
never JSON. Initialization advertises the finite native upload policy. The previous
byte-bearing upload method is removed; no fallback exists.

Only native ready commits produce usable receipts. `turn/start` and `turn/steer`
accept ordered text and `{ type: "upload", session_id, batch_id, name, token }` blocks.
Canonical uploaded-file facts are server-authored. Response loss requires exact
operation read repair; it does not permit retransmission.

`artifact/read { target, artifact_id, continuation? }` and the child-scoped
`agent/artifactRead` return `artifact_bytes { data, page? }`. Each base64
payload contains at most 65,536 original bytes. An absent page means the
first response contains the entire object. Otherwise `page` carries the seal
`version`, zero-based `offset` and total `bytes`. Both counts are canonical
unsigned decimal strings. Continue with `{ version, offset }` at the end of
the decoded span. Check the same version and length, contiguous offsets and
exact final length before publishing the result. A changed seal, invalid
range or unavailable owner fails the read.

For a browser download, supply `{ version, offset: "0", download_name }` as
the continuation. The resulting `artifact_download { download }` uses the same
single-use capability and capacity pool as Session archives. The GET streams
the sealed original as an attachment. Successful HTTP completion requires
verified EOF. Preview limits do not constrain this transfer.

The store reserves monotonically increasing identities until storage failure
or ordinal exhaustion. User uploads have their own owner and allocate no
ArtifactStore identities. There is no artifact upload method.

## Native Trace

`session/trace { target, before?: TraceCursor, limit: 1..32 }` is a mandatory read,
returning `{ type: "trace", page: TracePage, refreshed: number }`. The checkpoint reports the
Trace collection size so clients can request a separate page when needed. Payloadless `trace_changed` notifications
use the existing subscription as invalidation signals. Neither historical reads
nor Trace cursors advance a subscription cursor. See [Trace architecture](trace.md)
for source authorities, ordering, read cuts, repair, bounds and unavailable facts.

Generated Rust Schema/TypeScript, Web Console and TUI negotiate App Server v108
and Runtime Client v101 in their independent version domains.
Earlier versions are rejected; there are no aliases or dual-version paths.
Live Assistant messages carry their provider `request_id` when opened by a model
request. Live block and foreground pages use the checkpoint revision to resolve
that request's retained output prefix on the server.

`session/trace` accepts optional `records: TraceCursor[]` (maximum 128) and returns
`page.updates` for a complete bounded prefix of those interests without a Session snapshot.
`refreshed` is the number of supplied positions examined, including missing anchors
and duplicates; it is zero only when no interests were supplied. Each response's
page and updates share one captured Source cut. If another complete eight-interest
batch would exceed the existing reply-byte ceiling, the response reports the
preceding prefix. Clients validate positive progress and resubmit the remaining
positions. A lookup failure is an explicit failure, never partial success.
The first eight interests still either fit completely or fail as before. Explicit
`session/checkpoint` reconciliation also accepts `trace_records: TraceCursor[]` (maximum 8).
Clients batch their separate bounded cache of 512 records and protected selection
in admitted groups of at most 128, retaining each response's exact read cut and
continuing from its processed count. Agent/checkpoint enrichment keeps its
eight-interest bound. Terminal rows are still refreshed because canonical result
bindings can follow terminal Journal evidence. `snapshot.trace_updates` contains typed
native lifecycle repairs for those identities, including records older than the
newest Trace page. The default checkpoint reports the Trace collection size
and defers its records to `session/trace`. Explicit repairs use the Journal prefix
captured with the returned Runtime Client cursor.
Only installed native semantic publications can advance that prefix; a raw SQLite
commit receipt cannot publish it. Historical `session/trace` independently captures
a represented semantic prefix and native lifecycle snapshot on live hosts, without
folding observations or changing the live cursor. Inactive durable inspection
captures its own SQLite frontier and has no live publication boundary.
This remains mandatory protocol v108; no compatibility path is provided.

### Fork editor input

Session transitions return an immutable `editor` source locator. Bounded
`session/editorRead` chunks reconstruct exact text and destination-owned upload
receipts for `turn/start`. Independent
forks issue fresh receipts for shared files before publication. Same-Session branches reuse their registry. The canonical destination prefix ends **before** the selected
User message. A client restoring an editor keeps its loaded content uncommitted; a
product Retry may branch, attach the exact returned node/Conversation, then submit
that content once through `turn/start`. It must stop after any uncertain mutation
response, without repeating the branch or admission. No command interpreter or
additional retry endpoint is involved. These are the merged #319 v4 semantics.

## Goal lifecycle (Issue #351)

`GoalView` contains the current snapshot or null. The snapshot records phase
and activation. Only an armed Active Goal with remaining budget can advance.
Pause and Block stop automatic admission. Resume can also re-arm a disarmed
Active Goal. Complete is terminal. Clients send `goal/control {target,control}`.
The control action is `show`, `create`, or `mutate`. Mutations carry the expected
`{id,revision}` and a mutation object. The user action `block` takes `reason`.
The model action `blocked` takes `blocked_reason`. The committed snapshot and
`goal_changed` event supply authoritative progress.
The optional `create.budget` defaults to 10 autonomous rounds. Both creation and
budget edits accept positive `u32` values, including 200. An edit cannot reduce
the budget below the number of rounds already consumed.

Attach, reconnect and snapshot reads remain observations. None is an
independent start authority: only explicitly opening/activating the runtime
lets an armed Active Goal continue, at its first eligible safe idle admission
boundary.

## Exact pending inbound controls (WEB-06)

Protocol v108 includes `inbound/edit { target, editId, expected, text }` and
`inbound/remove { target, expected }`. `target` is the ordinary exact Session,
Conversation, runtime incarnation and exact attachment authority.
`expected` contains the native `sequence` and `revision` from
`snapshot.inbound.pending`. Exact integers use the existing decimal-string wire
encoding. This is a mandatory vocabulary change; no v4 compatibility mode exists.

Pending Inbound in `ConversationStore` owns mutation. Its SQLite transaction
compares identity and revision and commits the replacement or removal atomically.
Revisions begin at zero and edits increment them without changing occurrence
identity. Removal and canonical adoption permanently invalidate the occurrence.
Old sequences are never reused. A successful response is `inbound_mutation` with
`outcome.status = applied`; known losing outcomes are `not_pending`, `conflict`
and `invalid_item`. Storage acknowledgement/readback failures report
`durability_uncertain`. Routing errors retain the existing typed attachment and
runtime errors. Clients never substitute a newer revision or replay after loss.

Edit accepts human messages composed entirely of text blocks. The editor joins
their text in order and saves the replacement as one block. Messages with
attachments support removal and steering. App-server input IDs continue to
identify the original submission across these operations. Other producers
retain ownership of their pending work.

Selection is a non-destructive finite watermark, not a payload reservation.
Canonical adoption reads the current rows inside its own transaction and builds
the `InboundTurnAdopted` obligation there. The committed receipt alone supplies
canonical execution content and drain observations. Pre-commit memory checks
validate stable identities; no selected payload is installed after the commit.
If mutation wins, adoption sees edited content or excludes removed work. If
adoption wins, mutation is `not_pending` and cannot change history or execution.
An empty claim creates no answer obligation and admits no fresh turn.

Editing updates the pending message body read through its original transcript
cursor. Removal deletes only its pending transcript index entry, in the same
transaction. Neither operation edits canonical history or cancels attempts,
background executions, Subagents or Workflows. `inbound/steer` reclassifies
queued rows in this same domain: one expected row or the observed queue through an inclusive
inbound sequence. Later arrivals remain queued. Promoted rows keep their message
identities and follow earlier steering input in the running Attempt. It does not mint a second message.

The mailbox publishes a complete `pending_inbound_changed` projection only after
the durable mutation check and readback. Its publication ordering is coordination,
not mutation authority. The Event Journal remains execution facts and contains
no queue mutation commands. Live observation and snapshot repair consume the
same committed pending state. Web success waits for an authoritative reread;
stale edits preserve drafts for conscious reconciliation. A lost response remains
uncertain, is never replayed, and reconnect replaces transient state from the
native snapshot. An edit replaces the pending row without interrupting a
committed history read. Recovery restores committed rows and revisions.
The browser never persists the queue.

The pending revision column was one of the earlier pre-1.0 schema changes; the
current store requires [Session format 4](durable-sessions.md).

Native Runtime Client version 37 introduced the mandatory pending revision and
`pending_inbound_changed` event. Current version 68 retains both with no
compatibility decoder.

Snapshot/attachment reads also reconcile Pending Inbound directly from durable
storage under the mailbox publication cut. This repairs a committed mutation
whose immediate notification/readback was lost, without replaying the mutation.
Repair drains older inbound notifications before folding the durable read and
publishes a replacement only if the pending projection differs. A read concurrent
with native publication retains the preceding complete observation cut rather
than exposing a half-installed transition; subsequent observation/readback
converges on the committed state.


## WEB-07 bounded Workspace navigation projections

Product Host owns Workspace registration, authorization, location resolution and
metadata. App Server does not allocate Workspaces, accept Host ACLs, or persist
Workspace IDs. Browser path strings are not authorization. The local adapter and
its same-origin Host contract are documented in [Web Workspaces](../web-console/WORKSPACES.md).

`session/summary { session_id }` returns `{ type: "session_summary", summary: SessionSummary }`
by exact durable identity. Unknown IDs return native `unknown_session`; deleting IDs
retain the native deletion error. This controller read does not attach, load, change
residency, resolve configuration or admit execution. List and exact read share one
native summary projection, projected from persisted catalog metadata only: neither
`session/list` nor `session/summary` ever opens a conversation store. The row's
`preview` is the persisted display projection — the whitespace-normalized,
120-character-bounded first line of the root lineage's first ordinary user
message — published after the first canonical root user commit, derived from
the frozen history at fork publication, or backfilled by the explicit
idempotent repair seam at reopen/compose/recovery. Display precedence is
manual name → generated title → preview → identity fallback.

Canonical commitment and projection publication are **two separate commit
points**, in that order, and a client can legally read `session/summary`
between them. `preview: null` therefore means one of three things, and the
protocol does not distinguish them: no ordinary user message exists yet; the
first one has no renderable text (a permanently empty projection); or a
publication gap — the projection has not been published, and may stay
unpublished indefinitely if the publishing process died or its commit failed,
until an explicit repair seam runs. None of the three is repaired at list or
read time, and `null` is never evidence that publication is imminent.

Publication has a defined live-client convergence path:
[`session/summaryInvalidated`](#sessionsummaryinvalidated). A client never polls, retries, or
infers settlement from canonical history.
### `session/searchMessages`

Use this read-only method to find canonical messages across readable sessions.
Pass a trimmed `query` of 1 to 256 Unicode characters, an optional
`include_tools` flag (default false), `limit` from 1 to 32 (default 20) and an
optional opaque `cursor`. The index also enforces its query syntax and term limits.
The `session_search_messages` result contains `hits`, `next_cursor` and `indexing`.
While indexing continues, counts can be partial and later searches can find
matches even if the current page is empty.

Each hit identifies the original by `session_id`, `source_conversation_id`,
`message_id` and decimal-string `ordinal`. The current session title, workspace,
role and Unix timestamp in milliseconds accompany a plain-text `snippet`.
Each highlight is a half-open UTF-16 range in that snippet. Slice the text and
render marks as text nodes. Never parse the snippet as HTML.

Use `node_id`, `conversation_id` and `anchor_message_id` for navigation.
A tool result keeps its own message ID and points to the assistant block at
`tool_occurrence`. If the active node inherits the source entry, open the
message there. Otherwise, read the source node with `session/history` and
`at = { "type": "message", "id": "<anchor_message_id>", "cut": null }`.
Opening a result never implies permission to switch the active node.

Invalid parameters produce JSON-RPC error `-32602`. On `stale search cursor`,
discard all pages and request the first page again. A cursor is bound to
the query, tool filter, catalog visibility and index revision. It expires
on server restart. A missing or changed target requires a new search.

### Session catalog browsing

`session/list` remains bounded searchable/paginated browsing: its query matches ID,
name, generated-title or preview substrings and must never be used as exact identity resolution.
Web `view.summary` is a replaceable exact observation, not durable/catalog authority.
After canonical first-user-message observation, only successful exact reads complete
preview convergence (including `preview: null`); failed reads remain retryable.

`session/list` now includes `SessionSummary.cwd`, projected by the native catalog
from `SessionPersistentState`. The bounded page contains durable facts only;
residency remains in `server/diagnostics`. Listing never loads a runtime. This avoids a second Session-to-Workspace database.

Workspace registration, rename and order remain Product Host metadata. They do
not rewrite Session state. Switching Workspace does not unload or cancel a
Session, and unregistering a Workspace is not Session deletion.

## Configuration application ownership (Issue #391)

`ConfigurationApplication` carries two distinct identities and they are never
interchangeable:

```text
scope    the application-scope key this application is published and read under
sources  the authored source owners this application composes, lowest first
```

`session/configuration` and `configuration/changed` resolve a
Session application through `configuration_application(&SessionId)`, which reads
`applications.view(session_id)`. Its `scope` is therefore the **Session
identity**, not `source:user` or `source:workspace:<directory>`. A source
application published for `configuration/sourcesRead`/`sourceWrite` carries
`SourceTarget::application_scope` instead. Neither form is a source owner, and a
client must not parse either one to decide which authoring surface to open.

`sources` answers that question directly. Native records the exact source target
each application scope was captured from at capture time — `capture_source` for a
source scope, `capture`/`register_session_scope` for a Session scope — and
projects it as an ordered `SourceTarget[]`:

```text
source:user                    -> [ {kind:"user"} ]
source:workspace:/w            -> [ {kind:"user"}, {kind:"workspace",directory:"/w"} ]
<session id>                   -> [ {kind:"user"}, {kind:"workspace",directory:"<cwd>"} ]
```

The User document always participates because every capture overlays it; a
Workspace-rooted capture also composes `<directory>/rustx.toml`. Each entry is
exactly the `SourceTarget` a client passes back to `configuration/sourcesRead` or
`configuration/sourceWrite`, so owner navigation needs no directory parsing, no
Session `cwd` inspection and no client-side inheritance model. A Workspace owner
that the Product Host does not register is an explicit client-side error, never a
fallback to User authoring.

Per-unit ownership is deliberately **not** projected. `UnitApplication::Failed`
carries a diagnostic string, and native failure paths do not thread the owning
document through it, so no truthful per-unit owner exists to publish.

## CFG3 configuration authoring and publication

[Configuration](configuration.md) defines the native source model and
[Web Settings](web-settings.md) documents its projection. User and Workspace
read/write operations return exact revisions and redacted structured documents.
Redaction is a property of the projected type, not of a call site: a Provider
credential projects as `CredentialSourceView` (kind, and an environment variable
name), an MCP definition's literal `env`/`headers` are cleared and replaced by
`retained_env`/`retained_headers` identities, and `RuntimeLayer.environment`
projects as a list of authored identities (`string[]`) rather than a map of
literal values. `SourceSettings.user`, `SourceSettings.workspace`,
`SourceSettings.resolved` and `EffectiveConfiguration.document` are all the same
redacted document view, so no source projection can carry a literal Tool
environment value, and an override is authored by supplying a new value rather
than by reading a lower owner's value back.
MCP writes accept environment references and exact-source retained literal key
identities. New literal `env` or `headers` values are rejected by native authoring,
even for direct generic RPC callers. A retained key cannot also be replaced;
omitting it removes it. Native source provisioning remains outside this Web
contract, and general protocol diagnostics omit authoring payloads.

`mcp/sourceRead` checks the Server-owned execution authority for `execution_session`
and `target`, returning `mcp_source` with `authority`: when the Session is bound
to a live Execution Client, `authority` is `client` and `source` carries the
redacted Client Workspace MCP document and its exact revision; when the Session
and Workspace are confirmed unclaimed, `authority` is `authoring` and `source`
is omitted so the caller uses normal source authoring (`configuration/sourcesRead`).
For a bound Client, `plugins` contains up to 32 definitions within 64 KiB after
native names have shadowed plugin entries. Pass `next_cursor` as `cursor` with
the same target and Session until the reply omits it. A changed document revision
or plugin catalog expires the cursor. Discard earlier pages before restarting.
A claimed Session whose Client is unavailable or recovering returns
`execution_unavailable` instead of falling back to Server authoring. That same
Session and revision are the inputs to a Workspace `mcp/probe`. Bound Skill
browsing uses its Session with `skills/list` (which returns `authority` as
`client` or `authoring` alongside `page`) and `skills/read`. These reads stay
available without a Server Workspace authoring projection. User authoring remains
source-scoped.

The Python workbench uses `python/workbench` with a Workspace `target`, an
optional live `execution_session`, a Client `scope` of `user` or `workspace`,
a package `name` and a tagged `action`. The selected Workspace identifies the
Execution Client even for User packages. A missing Client makes the request
unavailable. Plugin tools stay in the plugin catalog.

* `list` reads names. `read` returns the editable files and their revision.
  `save` with a null revision creates a package. Updates and `delete` require
  the last revision. A changed package must be read again before editing.
* `status` reads dependency and environment metadata. Set `measure` to request
  disk usage. `prepare` installs dependencies on demand, `rebuild` constructs
  a replacement, and `clean` removes unused versions.
* `inspect` and `run` require the reviewed revision. Both execute Python on
  the Client. The first returns function names, descriptions and argument
  schemas. The second takes a tool name and arguments and returns its result.
  A request token identifies one in-flight operation on the connection for
  `cancel`. The Client supervises each trial with a 30-second execution limit.

`mcp/probe` accepts `target`, `id`, and `expected_revision`. It checks exactly
that authored MCP source using native credentials and the source's working
directory. It returns `mcp_probe` with `id`, `revision`, and `outcome`:
`reachable`, `connection_failed`, `list_failed`, `timed_out`, `cancelled`, or
`settlement_failed`. Diagnostics never return credential-bearing peer errors.
A changed source revision rejects the check rather than publishing old success.

There are at most four native probes in flight, with no retained native queue;
excess admission is rejected. Initialization and tool discovery share a 15-second
deadline. Cancellation requests shutdown and cleanup is awaited, including when
the RPC waiter disappears. A successful response requires cleanup settlement.
The MCP page's Test connection action starts a diagnostic connection and closes
it before reporting success. Explicit Tool listing and refresh use `tools/catalog`.
Ordinary configuration reads remain inert.

There are no `mcp/connect`, `mcp/status` or `mcp/disconnect` settings methods.
Configuration reads never acquire external MCP resources; runtime
connections belong exclusively to the native capability generation owner.

Protocol v108 uses one `SourceTarget`: `{kind:"user"}` or
`{kind:"workspace",directory:"/canonical/native/context"}`. Source read, write and
reconcile have no Session parameter; mutations carry no second scope authority.
Product Host translates an authorized registered Workspace ID into this native
target. Browser-provided paths are not authorization. Opening the editor discovers
inert definitions without allocating Sessions, runtimes, MCP connections or Python.
Rust validates and serializes whole semantic units. Save transfers responsibility
to native reconciliation. Independent units apply on their own; context,
capability and model candidates commit automatically at the Session's safe
boundary.

`session/effectiveConfiguration` and source projections expose desired input revision,
application identity, per-unit results, current process bindings and the
committed Session binding. Applied, preparing, ready, failed, uncertain and
restart states can coexist. `configuration/changed` carries scope and monotonic version; clients
reject older notifications. Versions are native `u64` counters, comparable only
within one source scope, authority and connection lifetime, and never against a
source revision. Reconnect rereads authority without mutation replay.

A `configuration/sourceWrite` publishes only into the physical directory it
admitted when it began: a Workspace pathname replaced or redirected before the
publication is refused as `invalid_params` (nothing written), distinct from a
`source_conflict` on changed bytes, and one that stops naming the written
directory after the replacement is `committed_durability_uncertain`.
`configuration/sourcesRead` is bound the same way: it reads each `rustx.toml`
only through the directory it admitted, never through a symlink, and refuses as
`invalid_params` a capture whose directory was replaced or redirected meanwhile.

A successful `configuration/sourceWrite` acknowledgement is proof of **authoring**
— the committed source revision — and not proof that the application projection it
carries is the latest. Native application publishes on its own schedule, so a
`configuration/changed` notification and the acknowledgement of the write that
caused it arrive in either order. A client must therefore treat a published
application version as a standing observation obligation, discharged only by an
authoritative read whose projection carries at least that version for that exact
scope; an acknowledgement can neither discharge it nor cancel the read it
requires. The obligation is level-triggered: a publication that arrives while a
convergence read is already outstanding survives it, and the client re-reads when
the outstanding read settles below the newest published version. The obligation is
also owned: a publication or acknowledgement obligation observed while a single
convergence owner is running is never discarded, and a superseded read is never
treated as a satisfied obligation. If the owner's own read is preempted by a newer
one-shot read, the owner keeps or deterministically transfers the outstanding
obligation to another bounded pass before releasing ownership. Because an
application version orders application publications only — never authored source
revisions or whole `SourceSettings` snapshots — an acknowledgement is mutation
evidence, not a candidate replacement for the read model: a client that installed a
causally later authoritative read must not let an acknowledgement carrying an
equal or older application version restore earlier authored state. Status strings
are never ranked: a later legitimate edit republishes as `preparing`, and
`applied` is not a terminal conclusion.

`session/configuration` reads the retained binding and application without
loading a cold Session. `configuration/changed` publishes its bounded
scope/version and inline-or-deferred application reference. Clients retain the
native version obligation while loading deferred bytes through
`session/configurationValueRead`; the fully reconstructed application is installed
only if its exact scope, version and source ownership remain current.
A failed or uncertain unit carries its native diagnostic; the previous
configuration stays committed. Automatic commit is ordered against Attempt
admission and preserves canonical history. `configuration/reconcile` rescans external inputs or
starts a new same-revision application attempt. It is never a second Save step.
See [the native contract](configuration.md#save-and-automatic-application).

A published Model Catalog that no longer admits a Session's configured Model or
Profile leaves it configured and unavailable: `session/model` carries
`unavailable` (the native diagnostic), with the last resolved `effective` and
`summary` as display facts, or neither when the Session was loaded unavailable.
`turn/start`, `turn/steer` and `context/compact` then fail with
`model_unavailable` until `session/setModel` commits a complete selection the
catalog admits; nothing falls back to a default.

## Automatic source repair receipts (v52)

Native automatic repair of the two `rustx.toml` sources is documented in
[configuration](configuration.md#automatic-source-repair-464); this is its wire
contract. Repair runs at App Server startup (User source, before process policy
and transports), before a Session's fresh configuration resolution (User and the
exact selected Workspace), and in `configuration/reconcile`. No other method
writes a source for repair: `configuration/sourcesRead` stays a read.

```ts
type ConfigRepairChange =
  | { kind: "removed_field"; object_path: string } // "" is the document root
  | { kind: "removed_native_tool"; position: number; name: string | null;
      reason: "unknown" | "duplicate" | "agent_control" | "plugin_owned" };

interface ConfigRepairReceipt {
  id: string;                 // one repair occurrence within this authority
  target: SourceTarget;       // the exact source owner
  status: "repaired" | "unresolved" | "commit_uncertain";
  before_revision: string;    // the exact revision the repair was planned from
  after_revision?: string;    // committed, or observed after an uncertain commit
  changed_count: number;      // every eligible change
  changes: ConfigRepairChange[]; // at most 64
  truncated: boolean;
  backup_available: boolean;  // an exact private copy of the original exists
  diagnostic?: string;        // native category and location only
}
```

A source that never needed repair has no receipt; having no receipt never proves
a source valid (see `receipt: null` below). `repaired` proves only
that authored bytes were committed; whether the configuration was prepared,
applied or adopted stays the `ConfigurationApplication` of `configuration/changed`,
`configuration/reconcile` and `session/configuration`. `unresolved` means the
source is unchanged, either because nothing eligible could fix it — including a
parsable source that violates a source-intrinsic constraint — or because the
candidate failed validation; its `changes` are then the eligible, unapplied ones.
`commit_uncertain` reports the revision observed after a publication that may have
happened; nothing is replayed.

A receipt carries native vocabulary only. Repair edits a document by its exact
authored keys, but reports a separate projection onto the source schema:
`object_path` names the closed schema object an unknown field was removed from,
as schema property names, `*` for an open-map identity (Provider, Model,
Profile, MCP policy, Tool source and similar names) and `[n]` for an array
position — never the removed key itself, which is authored text whatever it
looks like. Obsolete Root tool grants require manual review. Therefore
no removed value, credential, `request_params` payload, authored key or
identity, unsupported Tool name, raw parser excerpt, backup path or backup
byte can reach a receipt. A `diagnostic` is assembled from native constants only — a fixed
category, line and column, and a schema location whose open-map identities
(Provider, Model, Profile and similar names) are `*` — so neither an invalid value
nor an identity nor a domain error message can reach it.

`id` is opaque and names one repair occurrence within the App Server authority:
each publication that happened or may have happened gets a new one — a second
commit of byte-identical changes included — while a reread or redelivery of the
same receipt, or an unchanged unresolved observation, keeps it. A client pairs it
with `authority_id`; it never orders anything, which `sequence` does.

`configuration/sourcesRead` returns `user_repair` for the User source and, for a
Workspace target, `workspace_repair` for that Workspace, with `repair_sequence`:
the native ledger sequence both are current at, read with them under one lock.
Receipts live in a finite process-local ledger (one per source, a bounded number
of Workspaces), so a repair committed before any client connected — the startup
repair — is on the first read.

```ts
// notification
{ method: "configuration/sourceRepairChanged",
  params: { target: SourceTarget; receipt: ConfigRepairReceipt | null;
            sequence: string /* exact u64 */ } }
```

The notification is source-scoped: it names a `SourceTarget`, never a Session,
attachment or application scope, and is distinct from `configuration/changed`.
`receipt: null` states only that the native ledger retains no receipt for the
source: it never needed repair, its unresolved receipt was withdrawn — which
happens once the source is healthy under the source-intrinsic contract, never
merely because it parses again — or the finite ledger forgot its entry, or it was
not observed in this process. It is authoritative about the ledger's retained
repair observation, not proof that the document is valid; validity is what the
source read reports (its view `diagnostic`, `prospective_diagnostic`) and native
validation enforces. A client retires any repair notice it presents for the
source and does nothing else because of it: it presents no success, authorizes
no edit, rebases no Settings draft and implies no application or adoption. A
connection observes the User source and each Workspace source it addressed in a
request (`configuration/sourcesRead`, `configuration/sourceWrite`,
`configuration/reconcile`, `mcp/probe`, `thread/start`, `thread/resume`) —
exactly the sources its own reads could inspect — so no other Workspace identity
reaches it. Notices begin after `initialize`. The interest is finite: the User
and the 64 most recently addressed Workspaces; addressing a forgotten Workspace
again admits it anew. Delivery is level-triggered against the ledger with a
per-connection cursor per source. Each admission of a source — the User at
`initialize`, a Workspace on the request that addresses it — owes the source's
current level once: its latest receipt, or `receipt: null` when it reports no
repair, whether its receipt was withdrawn, never recorded, or forgotten by the
finite ledger. That level carries the ledger sequence it was read at, never
lower than anything recorded of the source; it is a state, not a repair, so a
null level presents nothing. Admitting a source wakes the connection's
notification reader, so the level is delivered without any further ledger
change; every later change of the source follows. A source the connection keeps
observing can still lose its ledger entry, which the finite ledger forgets only
while recording another source and so advancing the sequence. When the level
last delivered to the connection held a receipt, that absence is delivered once,
at the ledger sequence it was read at, with no new admission, so no client keeps
a receipt the ledger forgot; a delivered absence is not repeated however other
sources change, and a later receipt of the source follows at its own higher
sequence. Each cursor therefore records the sequence and whether that level held
a receipt — nothing more per source. The level and its sequence
are read under one ledger lock and become the source's cursor under the
connection's interest lock, so a change committed after that read carries a
higher sequence and is delivered next, and one committed before it is folded
into the level. Addressing an admitted source again delivers nothing.
Notices are not history: a reconnecting client receives each source's level
once more, a receipt id may arrive again at a higher `sequence`, and clients
deduplicate presentation by `id`.

Every change of any source advances the ledger sequence. A notice carries the
`sequence` of its change and a read its `repair_sequence`; within one App Server
authority the higher one is the newer observation of a source, whatever arrives
first — a read answered after a newer notice, or a notice produced before a
fresher read and delivered after it. Receipt ids name occurrences and never
order observations; sequences of different authorities are not comparable.
Two observations of one source at one sequence agree; a client keeps the one it
holds and reads the source again rather than adopt a conflicting one. A higher
sequence always replaces what a client holds of a source, even with the same
receipt id or with no receipt on either side, so a withdrawal or an unchanged
level advances its ordering without presenting anything again. Sequences order
observations of one source, not deliveries across sources: a change notice
carries the sequence of the change that recorded it, which may be lower than
sequences already delivered for other sources. A client that forgets sources
therefore cannot order a change notice of a source it no longer holds by
arrival; it rereads that source (see [TUI and App Server](tui-app-server.md)). Receipts are not persisted, not Event Journal facts and never canonical history.

## Automatic Session configuration commit (v108)

Native commits a Session's prepared configuration itself; no client confirms,
schedules or adopts anything. A complete prepared candidate is staged in the
resident runtime and committed under the coordinator lock that linearizes
Attempt admission, at the Session's safe boundary: no current or scheduled
Attempt, manual compaction or manual tail, no durability failure, and no
background or Subagent work still holding the old configuration. Pending inbox,
Goal continuation and recovered continuation do not block it, so the commit
lands before their next Attempt captures. A Busy capability grant keeps the
candidate staged, holds back the admission that reached it, and wakes on the
commit frontier outside the lock to commit and resume exactly that admission.

```text
ConfigurationApplication.units.*   preparing → ready → applied | failed | uncertain
                                   (ready = prepared, waiting for the safe boundary)
RuntimeEvent::ConfigurationApplied one Journal fact per effective change
RuntimeClientEvent                 configuration_applied { item, transcript_cursor }
RuntimeClientTranscriptItem        configuration_applied { event_id, timestamp, change, instructions, catalog }
TraceRecord.kind = configuration   with TraceRecord.configuration = change,
                                   TraceRecord.configuration_instructions = instructions,
                                   TraceRecord.configuration_catalog = catalog
ContentSource                      configuration_instructions { journal_sequence }
                                   configuration_catalog { journal_sequence }
```

`ConfigurationChange` carries the reason (`source`, `model_selection`,
`reallocation`), previous and new binding revisions (equal for the
independently published execution-policy unit, which never rebinds), the
changed domains (`instructions`, `tools`, `skills`, `model`,
`execution_policy` — approval mode, model timeout, Tool deadline and MCP
startup policies), bounded Tool and Skill names — at most 16 and 1 KiB of
encoded names per added/removed/changed list, each with its exact total — and
`instructions_bytes` and `catalog_bytes`. A same-name Tool whose definition or
implementation (server binding; enabled Workflow program with its leaf Tools;
or the Named Agents it runs, with their Tools, sources, Skill versions and
project instructions) changed, and a
same-name Skill whose content version changed, is `changed`. `instructions` is a
`ContentRef` to the exact effective instructions the commit installed; `catalog`
is a `ContentRef` to a JSON document of every Tool and Skill the commit added,
changed or removed: `{ tools: [{ name, change, before, after }], skills: [...] }`
with `before` for a change or removal and `after` for an addition or change. A
Tool state is `{ definition, model_input_schema, server_binding_digest,
workflow, runs, agents }`. `runs` is `{ tools, sources }`: the leaf Tool
definitions a Workflow's direct Tool nodes call, by Tool id, and the binding
digest of every Tool source beneath them (`null` without a binding); the
commit itself compares each whole captured binding, credentials included.
`agents` holds each Named Agent a Workflow froze or `subagent` admits as
`{ definition, runs, skills, project_instructions, environment }`: its
definition digest, its Tools and sources (sources it has not prepared yet
included), the version of each Skill it selects, a digest of its project
instructions, and the names of the authorized environment variables it
inherits (compared by value, never retained). `model` changes when an
invocation that runs resolves differently — the Session's selections, a Named
Agent's explicit model or a direct Workflow Model node's, including provider
binding, wire model, compat and parameters. `execution_policy` also changes
with the effective Tool environment: an authorized value or a shared Skill
Python/Node environment. A Skill state is `{ entry, version_id }`. The server
binding appears only as a digest of its transport and policy, never its
credentials. Both are
retained with the fact and read through `conversation/contentRead` (or the
history equivalent) within the reader's cut; a Trace configuration record opens
them through its detail cut.

Invariants:

- An admitted Attempt keeps its frozen snapshot, fencing and resource
  settlement; a commit affects only later Attempts.
- Each scope's desired application identity is an epoch fence: a superseded
  candidate never commits after a newer one, and a candidate whose baseline or
  owner moved is superseded and prepared again.
- Every committed effective change has exactly one durable
  `configuration_applied` fact, released to the transcript and Trace in Journal
  order and counted in the Trace total. A failed append is an absorbing
  `record_configuration_change` durability failure and leaves the unit
  `uncertain`: published, not recorded, with new work fenced. The attached
  runtime allocation owns that fact apart from the first failure its
  durability gate keeps, and every application view reads it: while it holds
  no unit reads `applied`, whatever later edit, late settlement or earlier
  durable failure. Units keep their real outcome, so a published unit is
  retained across reload either way; a healthy replacement allocation recovers
  the view and notifies its observers, whichever entry (client load,
  Scheduler or recovery) published it, before that entry reports it loaded
  and only while it is still the Session's resident incarnation. The
  configuration worker attaches, applies policy to, stages in or defers for
  only the allocation still resident under the application lock; otherwise
  it prepares the application again for the current one.
- The fact never enters model context. Web Chat shows only Tool additions and
  removals from it. Generated MCP resource helpers, instruction, context, Skill
  and same-name Tool changes stay in Trace and inspection. The model receives
  capability changes through Agent Status. The `code_mode` section carries
  script directory changes, direct tool availability (`withdrawn_direct`,
  `restored_direct`, `pending_direct`, `cancelled_direct`) and Skill updates
  (`skill_reader`, `available_skill`, `removed_skill`). A Skill entry contains
  its name, description and location. Web groups those edits as `code_mode`,
  `tools` and `skills` within the same status message.
- `configuration_applied` is a notification; the row itself is read through the
  ordinary transcript read domain.

## Agent read projections (#346)

`RuntimeClientTranscriptEntry.tool_calls` exposes native `ForegroundToolExecution`
records at canonical Assistant positions. Each record now requires `message_id`
(the exact Assistant MessageId) and `block_index` (its content position), alongside
`call_id`, `tool_id`, `name` and `state`. Live `attempt.foreground` carries the same
occurrence identity from native publication frames or canonical bootstrap. A live
record may update only that exact occurrence; a canonical settled result wins.
Provider ToolCallIds are not unique across a Conversation lifetime (the recovery
owner already scopes evidence by Attempt). Consumers must never join historical
calls/results or overlay current state by provider call/Tool identity alone.

`ToolCallId` is an opaque, provider-issued correlation string, not a rustX global
identity. It remains unchanged on OpenAI Chat tool results, Responses
`function_call_output.call_id`, and Anthropic `tool_result.tool_use_id`.
`ToolCallOccurrenceRef { assistant_message_id: MessageId, block_index: ContentBlockIndex }`
is the canonical rustX identity. Every `ToolMessageBlock` requires `occurrence`
alongside its own `id`, provider `tool_call_id`, native `tool_id`, and `result`.
`ToolExecutionId` is a separate runtime-owned UUID for detached execution; it is
neither provider correlation nor canonical occurrence identity.

The Agent supplies occurrence ownership from its committed Assistant blocks before
the result commit. Recovery retains AttemptId + ToolCallId execution evidence and
resolves missing results against exact canonical Assistant blocks; synthesized
results carry that occurrence before commit. Canonical history alone therefore
contains every call/result relationship, without source execution events.

The store retains `canonical_tool_calls` only as a derived index. Its
primary key is `(assistant_message_id, block_index)`; Assistant/call and result
MessageId uniqueness constraints prevent duplicate provider IDs within one
Assistant and duplicate settlement. Tool commits validate the exact indexed
occurrence, call ID and Tool ID, then insert the canonical result and link its
MessageId atomically. The index is reproducible from canonical messages. No active
Surface search discovers result ownership. There is no migration, dual decoding,
backfill or fallback JSON scanning.

A same-Session tree branch preserves its source MessageIds and each result’s
`occurrence.assistant_message_id`. A fork assigns new MessageIds in the destination
Session and updates result occurrences to match. Both preserve block positions and
provider IDs. Provider IDs describe historical calls and may repeat across Assistant
messages, including within the retained Surface. Fork cuts and compaction boundaries
validate exact occurrence relationships and cannot retain only one side of a pair.

Transcript reads perform one occurrence-index range seek per Assistant page row
and ledger MessageId-index seeks for linked results, even outside that page:
work is bounded by page rows and their associations, not total ledger history.
There is no new event protocol, browser assembler or execution owner.

`SourceSettings.prospective_approval_mode` is the native configuration resolver's
prospective policy (absent when the candidate is invalid). It describes authored
source intent, not loaded/attempt authority. Source writes remain revision-CAS
semantic-unit mutations. Independent policy applies automatically; active Attempts
retain `attempt.execution_settings.approval_mode`. `effective_approval_mode` remains
the loaded runtime fact. Neither field introduces a Session approval override.

`SourceSettings.session_models` is present only for a Workspace target. `available`
carries the `ModelCatalogView` that a Session created in that Workspace now binds,
exactly as its `session/models` then serves it: the Workspace's published creation
capture (or, before one exists, the capture creation would validate and publish),
resolved with the process credentials. `unavailable` carries the native diagnostic
where Session creation would fail. The read publishes nothing and creates no
Session. Clients select pre-Session models only from this catalog; `resolved` is
source resolution and is never a selectable model vocabulary.

### Root metadata authoring (#347)

`configuration/sourceWrite` accepts native `ConfigMutation` units
`agent_identity` (`AgentId | null`) and `description` (`string | null`). They address
independent Root metadata scalars through the same revision/CAS, validation,
serialization and native reconciliation boundary as `instructions`. `null` removes
the authored unit in that scope. Clients never write whole config documents.

## Current Session lifecycle contract

Initialization requires exactly v108 and WebSocket requires `rustx.app-server.v108`.
v107 and all earlier versions are rejected. Rust DTOs generate
`v108.ts`, `v108.schema.json`, and the serialized fixtures; only the current version is kept.
Manual runtime unload is absent from the public method/result vocabulary.
Session lists have no residency field. Deletion blockers have no current-Session
or ordinary-residency case: external allocation exclusion is `resource_conflict`.
Preview works while attached or executing, without destructive guards. Confirmed
delete owns manager fencing/retirement, destructive exclusion, revision validation,
durable commit, and cleanup. Existing stale-confirmation and durability outcomes
remain authoritative. Close view continues to use `session/detach` only.

## Public deletion recovery ownership

`session/delete` delegates admission, native writer retirement and durable handoff
to SessionRuntimeManager. `session/recoverDeletion` also uses that manager in a
server-owned request task, independent of the initiating connection.

Recovery first obtains the finite durable deletion observation. A live Session
returns Preview or Blocked without cleanup or changing an active deletion fence.
Only an observed committed record permits SessionController::recover_deletion,
which retries that frozen authority. Observed absence receives a catalog durability
barrier before NotFound; it grants no cleanup authority.

Deleted, confirmed NotFound, and CommittedCleanupPending release a retained
manager fence: durable absence or the durably published frozen record excludes
normal Session/allocation admission. CommittedDurabilityUncertain retains the
fence. Recovery never substitutes for unproven native writer retirement. Duplicate
recovery uses existing idempotent cleanup/finalization and idempotent fence release.

A client-side unknown outcome requires authoritative observation, not cleanup
recovery or mutation replay. Only server-confirmed committed outcomes grant the
explicit recovery action. These recovery semantics remain in App Server v108;
native Runtime Client is v101.

## Rich historical Trace inspection (#364)

The current protocol retains bounded TraceRecord summaries in place of TraceEntry
and provides
`session/traceDetail { target, record_id } -> { type: "domain_page", page }`.
The page has no item when no allowlisted record exists at the captured cut.
Deferred original fields use bounded checkpoint page/value reads at that same cut.
List payloads never carry complete request contexts or Tool results. Inspection
reads do not mutate runtime state or advance live cursors. See [Trace](trace.md)
for native ownership, limits, allowlists and the historical read boundary.

Tool nodes within a Workflow can expose a `definition` field selector in
`WorkflowTraceNode`. It reads the matching tool by ID from the originating
model request’s frozen catalog through the usual Trace value reader at the
same cut.

In v108 a Context contribution emission appears at its original journal position
as a `context` Trace record. `TraceRecord.context` describes its canonical
message and carries its content locator. A request’s ordered `context_additions`
remain available for inspection. An addition with `emitted: true` also has its
own emission record in the captured cut. Other additions appear at the request
start that accepted them. Configuration records with the `instructions` domain
show a System row at the configuration commit. Its
`configuration_instructions` reference reads the instructions that commit
installed. Requests retain their frozen effective prompts and tool catalogs.

## Server-resolved Trace presentation relationships (#372)

Runtime Client 42 -> 43 and App Server 12 -> 13. `TraceRequestSummary` gains
mandatory `system_prompt` (a closed request-relative System Prompt state plus a
bounded preview) and `context_additions` / `context_truncated` (the canonical
request Context that exact request introduced, in frozen snapshot order).
`TraceRecord` gains `originating_tool_call_id`, the exact outer `ToolCall` of a
Background, Subagent or Workflow record. All three are resolved by native
authority before they reach a client; no client infers them. `TraceLifecycle`
is unchanged and never repeats them. This v52 vocabulary includes v12's
read-only native `agent/transcript` contract and these Trace DTO changes.
Version 19 and earlier clients are rejected without a compatibility decoder or a
dual Trace DTO path.

## Session archive preparation

`session/exportPrepare { session_id }` returns a `session_archive` result with a
short-lived, single-use native download descriptor. All clients consume the same
`rustx-session-archive/v11` stream. The request has no output-path field. Remote
HTTP(S) downloads share the App Server listener; owned stdio children advertise a
loopback stream port. See [Session archive](session-archive.md) for cut semantics,
authentication, resource bounds and cancellation.

Archive preparation failures preserve a closed safe reason through
`archive_preparation_failed`, plus the fixed native diagnostic in `message`.
Unknown Session/capacity use their existing failures. No raw storage/provider
error is projected. See [Session archive safety and errors](session-archive.md).


## Read-only native Agent observation (v52)

`agent/observe { target, agent_id, after? }` returns `agent_observe { observation }`.
The three observation classes are `checkpoint`, `events`, and `resync_required`.
A Live checkpoint identifies the exact Agent, child Conversation, Activation and
native cursor. Further requests read that Child's native Replay and wait at most
ten seconds for new events. A DurableOnly checkpoint has no followable cursor;
retained history does not establish an execution outcome. Activation replacement
rejects old cursors. Unavailable source, capacity, read-cut expiry and content
retention are typed read failures, not fabricated execution failure or Resync.

`agent/observeCancel { request_id }` cancels only this connection's exact admitted
observation. Admission installs request ownership, capacity and `(Target, AgentId)`
occupancy before the future is polled. Cancellation before first poll starts no
Child connection. The existing Agent, Tool and activation owners remain intact.
The Child inspection handshake carries read-only identity/capabilities; explicit
bounded checkpoint/event/content/page requests follow. It carries no snapshot.
One absolute fifteen-second budget covers Child observation setup and reads.

The Web Console applies its response deadline (30 seconds by default) to
both observation and cancellation. A missing response closes the connection,
including when the reader has already cancelled. The Web Console limits
each non-control read method to 16 queued and sent requests combined.
At 62 pending requests it defers further non-control reads so cancellation
can use the last two slots.

Frozen Child canonical message pages keep the `source_cut` supplied by
`agent/transcript`, independently of subsequent live checkpoints. Their
`CheckpointReadCut` carries the exact Child conversation and activation, revision
zero, `through = source_cut.read.journal`, empty domain/collection revisions and
no live-publication or foreground selector. The Registry resolves the owned
Child store for those pages and immutable canonical content bytes even while the
Child is active. Append-only source growth preserves reconstructible history;
foreign conversation/activation identities and inconsistent or mutated cuts fail.

SQLite v50 private Agent authority persists the required `title` independently of its profile name. The
`subagent` tool requires a short title; continuation preserves that title and the
same Agent identity. Workflow children derive titles from their node names.

`agent/sendMessage { target, agent_id, message, attachments }` validates upload
receipts against the parent Session. Active guidance and inactive continuation
carry canonical uploaded-file references through the child IPC protocol. Child
model input resolves uploads with the owning Session, including isolated workspaces.

`agent/artifactRead`, `agent/deliveryRead` and `agent/deliveryLocate` resolve only
an Agent owned by the addressed parent. Managed artifacts use that child's
artifact store. File deliveries require committed successful child Tool output
and use the child's admitted workspace. Private Product Host file reads carry an
optional AgentId and retain the same connection revocation, allocation, bounds
and publication fences as root reads. Browser paths grant no access.


`agent/transcript { target, agent_id, at, limit }` returns a child-owned
`transcript_window { window }`, with the same cut-bound `latest`, `older`, `newer`
and `turn` positions as `session/history`. The `at.turn` identity and read cut
must belong to that exact child's store. `agent/turns { target, agent_id, offset?,
limit }` returns `conversation_turns { page }`, counting every native Attempt
across activations while retaining at most 64 directory rows. Both survive
terminal child exit and parent restart, neither starts a child. The former
`before`-only child transcript request is removed; all clients upgrade to v108.

`target` is the **parent** AttachmentTarget (Session,
Conversation, runtime incarnation, attachment). App Server validates that route;
Runtime Client checks its live runtime; the parent's SubagentRegistry resolves the
exact committed AgentId to its owned child Conversation. No caller-supplied
child ConversationId or filesystem path is accepted. Unknown identity yields
`unknown_agent`; an owned child whose existing history cannot be read yields
`agent_history_unavailable`. Both carry the exact AgentId. Missing stores
are never created by inspection, and storage diagnostics are not exposed.

The registry acquires existing Conversation allocation access and opens the
identity-validated SQLite store read-only. The shared Runtime Client transcript
reader uses the child's durable transcript cursor/projection and response-fact
decorator, exactly as root reads do. App Server only routes/translates. This path
reads committed history, not uncommitted streaming tokens. It works while the
child runs or waits and after success, failure or cancellation while ownership
and durable history remain retained. Lifecycle status never supplies transcript settlement.

Pages use the same native limit validation (1–256) and exclusive `before` cursor
as root reads; clients default to 32 entries. Limits outside 1–256 yield
`invalid_params` before child ownership lookup or durable-history access, regardless
of whether the child is unknown or its history is unavailable. A newest read omits
`before`, and `next_cursor` is the explicit older continuation. Viewing does not admit a child
Session, acquire a child controller, activate a runtime, or grant execution,
Composer, steer, cancellation, permission, model, Goal or lifecycle authority.
Live child HITL still reaches the root queue and is answered only through its
exact routed InteractionRef; historical interaction audit is merely transcript.

The TUI reads only one finite child page. On its newest page it polls this read
operation every 1.5 seconds, with at most one refresh in flight. Browsing older
pages pauses polling; Home returns to newest. Parent attachment epochs fence
reads across repair, replacement and release. A disposable child-view generation
also fences selection, page replacement and closing; neither stale successes nor
stale errors update a replacement. Resync/reconnect remembers only the selected
AgentId, reconstructs through the new parent authority, and explicitly shows
unavailability if lookup fails. It does not reuse cached child history or replay
mutations.


## Exact Job and Agent synchronization (v52)

The following requests use the attached `target` and include authorized
supervised descendants. See [Job result fields](tool-reference.md#bash-and-jobs).

| Request | Response |
| --- | --- |
| `job/supervised {target,offset?}` | `supervised_jobs` with `jobs` and `next_offset`. Start at zero and follow offsets until null |
| `job/output {target,job_id,wait?,timeout_seconds?}` | `job_output.result` with a Job snapshot, repeatable output and truncation and wait flags. Omit `wait` for an immediate read. Send the timeout as a decimal string |
| `job/kill {target,job_id,reason?}` | `job_kill.result` with the settled Job and `stopped` or `already_finished`. Unconfirmed settlement returns an error |

For `job/output` and `job/kill`, send the decimal string from the launch
receipt's `job_id`, `supervised_jobs.jobs[].id` or `RuntimeClientJob.handle`.
All three identify one Job within its Session. The server resolves the handle
only within the caller's supervision scope.

The local controls below operate on the attached Conversation. `job/status`,
`job/wait` and `job/cancel` use `RuntimeClientJob.job_id`, the native execution
identity that also keys Trace records and deferred observation reads.

Job status is non-blocking and `job/wait` waits on the registry's exact finite
Job ID through physical settlement. No client poll loop discovers completion;
`job_updated` and canonical inbound publish terminal facts proactively.

`agent/sendMessage` accepts stable AgentId, message and Session-owned upload receipts. Text may be empty when an attachment is present. Active-vs-Inactive
arbitration, resume reservation and guidance/seal ordering belong to the registry.
Admitting and Stopping return deterministic transient `agent_stopping` rejection
only while a live owner can settle. Unavailable returns typed `agent_settlement`
without retry advice; it denotes failed admission/publication/physical settlement
or poisoned workspace authority. `agent/wait` captures the
current activation once; its result names that activation even if the Agent has
since resumed. Inactive returns a null target. Clients must not automatically
retry a lost Agent wait, since a new operation could capture a later activation.
`agent/interrupt` commits cancellation intent for only its captured reserved or
current activation and preserves Agent identity. It immediately returns
`agent_interruption_accepted { agent_id, activation_id? }`; a null activation
means the Agent was already inactive. `job/cancel` similarly returns
`job_cancellation_accepted { job_id }` for the exact captured Job. Neither receipt
proves a terminal outcome or physical completion. Native lifecycle events and
explicit waits provide settlement evidence.

`agent/wait` returns `agent_wait`, with the captured
`activation_id`, its terminal `outcome`, and the current authoritative `agent`.
A null target means the Agent was already inactive. A non-null reserved target
with null outcome means admission ended without committing an activation. A later
resumed activation may appear in `agent`; it never changes the captured outcome.
Clients report the captured result and reconcile through the native stream or a
fresh checkpoint; they do not overwrite a newer projection with an unversioned reply.

`agent/list` returns newest-created identities first, bounded to 64, with exact
`returned`, `matched`, `limit`, and `truncated` counts. `Admitting` exposes the
reserved current activation; only the owner arbitrates wait, interrupt and message
admission during that phase. A failed or unproven physical rollback retains the
reserved target as Unavailable, including after reconnect; wait and interrupt return
a settlement error instead of reporting completion of the previous activation.

Replay/reconnect reconstructs authoritative Job terminal states and captures
Agent owner state together with its exact latest committed activation under one
registry lock. Finite activation record iteration order never selects the latest
Agent; prior activations belong to Trace history. Clients render separate Job and
Agent rows and preserve selection by AgentId. Child transcript reads span the same
canonical conversation across activations; final reports are never reconstructed
from diagnostic/activity snapshots.

Agent lifecycle publication is one combined owner cut: AgentSnapshot and latest
activation install before their single Event Journal receipt releases. A fresh
`agent/status`, reconnect snapshot and live `agent_updated` after the same cut
agree. Clients must not derive AgentState from finite activation state.
`agent/list` captures all returned Agent/activation pairs in one registry lock.

Permanent Agent unavailability is distinct from finite activation failure:
`agent_settlement` identifies the Agent requiring reconciliation or repair, and
clients do not suggest retry-after-settlement. A later native physical proof can
update an Interrupted activation's Agent to Inactive without changing its logical
outcome or replaying it.
## Session startup commit and catalog invalidation (v52)

`thread/start.settings.model` is optional `SessionModelConfig`. Explicit intent
is validated and persisted by native creation; omitted intent captures the native
default at creation, not a client's earlier projection. Successful creation (also
with a durability diagnostic) acknowledges a real Session identity. It does not
acknowledge runtime attachment, input admission or provider output. Clients may
navigate immediately, after transferring pending input to a Session-scoped owner.
A durability diagnostic preserves the identity but stops automatic continuation.

`session/summaryInvalidated.catalog_changed` is mandatory. `true` invalidates
catalog membership as well as the named summary; `false` invalidates only the
summary. Every membership visibility commit publishes invalidation independently
of attachment or deletion cleanup. The sequence coalescer preserves an unobserved membership change even
when a newer preview change arrives for that Session. Catalog reads must not gate
attach or first admission. v108 is mandatory; no earlier-version decoder or compatibility path
is retained. See [archived ownership and evidence](https://github.com/Caismis/rustX/blob/archive/pre-pstack-cleanup-2026-12-11/docs/issue-419/ownership.md).


## Bounded Tool presentation (v52)

Runtime Client v56 and App Server v29 introduced `TraceToolSummary.arguments`, a
`TracePreview` of canonical JSON arguments (at most 512 UTF-8 bytes, with explicit
`truncated`). Null means the exact canonical proposal is unavailable. The same
native same-Step ToolCall resolution supplies name and input; lifecycle refresh
carries neither immutable field. The current `session/traceDetail` returns a
bounded descriptor; selected deferred fields load through the same bounded
checkpoint value-read contract. Original raw Tool-call JSON uses its explicit
`RawJsonUtf8` content representation instead of structural re-encoding.
Generated schemas, fixtures, Web and TUI consume only the current vocabulary.
See [the semantic ledger contract](trajectory-harness-convergence.md).

App Server v108 adds the frozen `provider_id`, the logical step's transient
`max_retries`, and the scheduled `retry_delay_ms` to request inspection.
Model usage can report `cache_write_input_tokens` separately from cached reads.
Cache writes are already included in the total input count. The persisted
request retains the complete provider option map. The inspection payload
includes the allowlisted options and the number withheld.

Foreground and historical Tool presentation identifies an exact canonical
occurrence by its typed native locator and block index. `message_id` is optional
when the original identity cannot fit a bounded display header; its authoritative
metadata remains readable at that locator. Two omitted identities never establish
occurrence equality. A committed result remains a canonical fact independently
of the frozen Journal's Tool-start and Tool-terminal witnesses; an assembled
proposal alone never proves execution.

`committed_result_deferred` describes whether the finite Tool header omits its C
result body; it does not describe execution settlement. The exact C metadata
reference remains present when available even for an inline body. Clients expose
bounded further reading for deferred bodies and retain the captured Journal
evidence on frozen history pages. A current typed header may refine a live cached
row only for the exact canonical occurrence.

## Image admission vocabulary (#425)

App Server v29 combined the v28 Harness semantic ledger with required
`CapabilityView.configured_tools` and image/Bash Tool presentation. The required
field changes the complete mandatory vocabulary, so v28 is rejected. Rust DTOs
remain the sole schema authority; only the v108 generated pair is retained.

### Native process identity for reconnecting presentation

The current mandatory v108 `initialized` result includes `authority_id`, an opaque
UUID allocated once by `AppServerHost`. Cloned hosts/connections share it; a new
native process owner has a new identity even when it listens at the same endpoint.
It is observation identity, never authorization or persistent Session membership.
Web compares it before reconnect resynchronization and uses its existing authority
retirement path on mismatch. Generated schema/TypeScript and strict decoders require
this field; there is no reader for the previous result shape.

## Conversation reading windows

App Server v108 uses `session/history` for all root transcript windows.
Each request selects a session and an optional node. Each `session_history`
response names the conversation and returns one contiguous window. `session/turns`
supplies the ordered, paged native Attempt outline, stamped with the
`ConversationReadCut` it was captured at. See
[conversation-reading.md](conversation-reading.md) for normative identity, lineage,
location, bounds and paging semantics.

Transcript pages expose `inherited_through`, the final native cursor in the
immutable lineage seed (zero for an empty prefix). It includes terminal-only
inherited turns and remains unchanged by local appends or compaction. Clients
combine this position with the attached node's `SessionNodeOrigin::Fork` to
place a fork separator; different origin Conversation IDs alone do not prove
a Session fork. Turn navigation locates the destination's own transcript,
while an explicit source action opens the recorded Session/node and locates
`source_message` in that source lineage.

A latest read captures a `ConversationReadCut`. The conversation and committed
frontiers bound Turn and continuation reads. Later inbox changes preserve
committed positions. Pending inbox reads and live checkpoint construction
still require the current `mutation_revision`. An `AttachmentTarget`
retains independent runtime/attachment authority. The current Attempt may be
displayed before its cursor exists; its first native location makes it reachable
without settlement.

`TurnProcessOutcome::IncompleteAtCut` is the immutable presentation of inherited
output whose source Attempt was live at its lineage cut. It grants no execution
ownership, live timer or destination settlement obligation. Bootstrap
`InheritedTurnOutcome` cannot serialize Running. Lineage copy authority is
`(SurfaceRevision R, native read cut C)`. R selects Surface history and its canonical
identity closure; C selects Attempt visibility/outcome, completed responses and
terminal-only settlement. The first SELECT in `read_lineage_cut(R)`'s SQLite read
transaction captures C. A fork repeated at the same R can inherit a different
outcome when C advances. Once captured, later
activity cannot change `(R, C)`. Fork/tree message boundaries only narrow the
structural prefix. Message-backed turns require members through C retained in
that structure; terminal-only turns require a terminal through C AND a retained
predecessor. No predecessor can authorize a terminal after C.
Web outline paging records latest versus explicit offset intent independently of
the returned page offset; an omitted offset always means native latest.

## Explicit Session-file deliveries (v52)

`ToolExecutionResult.deliveries` contains runtime-owned `SessionFileReference`
facts, distinct from managed `FileReference` / `ArtifactId`. Only committed
successful Tool results authorize cards. App Server v108 exposes no generic
Session-file read Method or caller-supplied root authorization. `delivery/read`
is an ordinary API under the client's exact attachment and native provenance.
Browser actions
use canonical coordinates through the Product Host HTTP carrier; a dedicated
native WebSocket seam authenticates a separate process-scoped Product Host-only
credential before accepting Host-owned current registration roots. Browser
transport credentials and client names do not confer that authority.
The existing exact attachment, original Session mapping, root identity,
descriptor-safe read, finite bounds and revocation fences remain required.
The result/reference and closed `session_file_read` error vocabulary are shared
wire types; their presence does not grant an ordinary request method. See
[file-delivery.md](file-delivery.md) for provisioning, native admission and read
fences, current registration policy, historical scope and resource limits.

### Committed delivery access (v52)

`delivery/read { target, locator, delivery_index }` returns
`session_file_bytes { file, data }`: the current original bytes (at most 512 KiB,
base64) of one committed delivery. `delivery/locate` with the same parameters
returns `session_file_location { file, path, device, inode }`: the absolute path in
the **server's** filesystem namespace and the verified regular leaf's decimal
device/inode, after the same descriptor walk, without reading bytes or applying
the size limit. Both are pure bounded reads: they start no Agent, Attempt, Tool or
model request, and a lost response is retryable.

Both are ordinary APIs available to every authenticated, initialized client.
The exact target must belong to this connection. Native resource, provenance,
original-mapping, size and descriptor fences still apply; connection closure,
detach or native retirement fence pending work. `capabilities.delivery_access`
is common API availability, not a token tier. The separate delivery credential
and stdio delegation flags have been removed. The private Product Host lane
retains registered-root proof. A returned native path is local only to a client
that demonstrably shares the server filesystem; see [file delivery](file-delivery.md).

**Cancellation.** `delivery/cancel { request_id }` names one of **this
connection's** in-flight `delivery/read` / `delivery/locate` requests by its exact
JSON-RPC id and returns `delivery_cancel { accepted }`. Each such request is
registered under its id before native admission. A duplicate overlapping JSON-RPC
ID is rejected as `duplicate_request_id` before admission, without replacing the
original owner. `accepted: true` means the cancellation won
before that request's publication commit: its native fences fail from then on,
and its one response is the typed failure `delivery_cancelled`, sent only after
its native work physically settled and released its permit. `accepted: false`
means no such request is running here (unknown id, or its response was already
committed) and that response stands as produced. Without delivery access the
method is `unauthorized`; another connection's ids are never visible. Cancelling
one request never affects another request or the connection.

**Cancellation capacity.** Each connection has 32 attachment lifecycle positions,
eight observation positions, six ordinary RPC positions, two Session metadata
positions and two reserved control positions, for at most 50 associated requests.
Exhaustion returns a bounded correlated capacity error
and preserves the connection. Clients reserve the same lanes and retain request
occupancy until terminal response disposition. Agent/Job cancellation intent,
Attempt cancellation, Observe cancellation, Delivery cancellation, interaction
cancellation and Detach use the reserved control lane. These controls do not await
execution terminal settlement. A cancellation cannot recycle a
permit still owned by physical work; exact admission tokens prevent delayed
cleanup from releasing a successor's request identity. Observation cancellation
affects only the wait and never the Child's execution.

**Publication commit.** A delivery response is serialized (and size-checked)
into the ordinary bounded outbound queue together with its publication owner.
It is decided when the transport accepts it (the stdio pipe takes its first
bytes; tungstenite takes its WebSocket frame), in the same synchronous step,
and not before. At that point an accepted cancellation yields
`delivery_cancelled`, and a success (bytes or a native path) additionally
requires the connection's delivery authority and the exact attachment to be
current: credential revocation, connection close or process shutdown yields
`session_file_read` / `unauthorized`, detachment yields `stale_attachment`,
always for the same id. Failures carry nothing sensitive and keep their own
reason. A cancellation or revocation that completes before the acceptance
prevents the success; one that overlaps it waits for it and is ordered after
it. An accepted response is never retracted. See
[file delivery](file-delivery.md#delivery-access-for-app-server-clients) for
the synchronization.

The internal Runtime Client vocabulary is v101. Only App Server v108 clients
are generated; earlier versions are rejected, with no aliases or compatibility
decoder. The SQLite store, the session catalog, the runtime configuration
document and the event envelope carry no format version; the current internal
child control format is subagent IPC v45. Structured Workflow results carry the serialized JSON directly, with one kind byte outside the value budget. The child specification freezes MCP Resource source
authority independently of ordinary Tool identities. Child file and artifact reads use the registered
child Conversation and the parent attachment's native delivery authority.


### Manual compaction correlation boundary

`context/compact.params.request_id` is a `ManualCompactionRequestId`: 1–64 ASCII
letters, digits, underscores or hyphens. UUID strings are accepted. The same native
type validates JSON deserialization before runtime dispatch and describes the
v108 schema's length/pattern constraints. Invalid IDs return invalid params without
admission, lifecycle publication or provider execution. This ID correlates native
read evidence only; it does not authorize execution or provide exactly-once replay.
An exact correlated native release frees Web's gesture guard independently of the
original transport acknowledgement. The unresolved RPC still settles normally,
with its callbacks fenced from any later explicit request.

Generic uploads use the current [v108 upload policy](#generic-file-upload-policy-v108).
Preparation reserves intent; binary handshake admission linearizes against host
drain. Prepared capabilities are revoked; accepted carriers retain a host upload
guard until settlement. See [Session uploads](session-uploads.md).

Upload preparation actors belong to the Host upload subsystem: one tracked
supervisor owns expiry and any private loopback listener. Normal settlement cancels
expiry; detach revokes only unconsumed preparations. Drain revokes prepared intent
and waits for admitted native work and physical supervisor exit. Terminal settlement
requires no transfers, upload guards or upload actors. Status on a revoked,
unallocated operation is Absent; consumed work survives control disconnect.

### Trace retained-input ownership (v52)

App Server v108 / Runtime Client v101 require `TraceLifecycle.location` in each
retained-record refresh. An idle `InboundTurnAdopted` initially has no Attempt;
its answering Attempt is resolved natively at the read cut after that Attempt
starts. Summary pages and retained-record refreshes use the same resolution.
The browser replaces the cached location, including an inspected record outside
the latest page, without guessing ownership from adjacent rows. This places the
initial System Prompt before the first Turn and each input under its answering
Turn. In-Attempt adoptions keep their exact recorded Attempt. Earlier peers are
rejected; no compatibility decoder or client-side ownership inference is added.

### Quiet opening and durable history (v52)

`session/history { session_id, node_id?, at, limit }` returns `session_history`
with the native `conversation_id` and a decorated durable transcript `window`.
The page limit is 1..=64. The read retains allocation access through its bounded
SQLite read, validates the read cut, and neither composes a runtime nor acquires
control. Unknown/deleting identities and invalid nodes fail through the existing
Session errors. Connection preparation may run concurrently. Clients display this
as read-only history until attachment, and ignore late reads after attachment or
navigation replacement. Only a submitted local prompt displays connecting feedback.

`session/traceHistory { session_id, node_id?, before?, limit }` and
`session/traceHistoryDetail { session_id, node_id?, record_id }` provide the same
cold-read path for trajectory pages and inspection details. They return
`session_trace_history { conversation_id, page }` and
`session_trace_history_detail { conversation_id, page }`. Deferred detail fields
use `session/tracePage` and `session/traceValueRead` with the captured cut. Pages are bounded to
1..=32 records; detail identities to 256 bytes. Both retain allocation access and
reuse the native durable TraceProjection without loading configuration or tools.
For `session/historyPage`, `session/historyContentRead` and `session/historyValueRead`,
pass `{ conversation_id, through }` from the returned `source_cut.read`. Each
request selects the session node and resolves this position in its visible
prefix. A shared input adoption is one boundary. Pending input remains
editable at the live head. An empty value path selects the entire record.
The history and trace methods return the same original bytes for a given
record, field and range. A range can cross later commits and display eviction.
For `session/traceContentRead`, pass the full cut that scoped the reference.
A live publication prefix still requires its owning attachment.
The root `trace.records` domain is also available at that exact cut. Its page
offset is an exclusive Journal-sequence boundary (`0` starts at latest), and
deferred headers use `traceValueRead` with their advertised sequence as
`item_offset` and an empty field path. Live checkpoint and retained child readers
use the same header contract; a sequence never denotes a collection rank.
The WebUI fences preview reads by navigation, connection and attachment epoch,
and replaces them with the bounded checkpoint after attachment. Prompts
submitted during initialization record `session/submissionIntent` before waiting
for attachment. Their content stays locally owned, uses the existing submitted-
prompt status, and is admitted once; connection failure keeps the unsent draft
recoverable. Session creation, attachment and background preparation alone add no
new labels, banners, spinners, countdowns or completion notifications.

`session/statistics { session_id, node_id? }` independently reads durable
whole-conversation statistics and the last measured context occupancy. Its
`session_statistics` result includes `conversation_id`, `statistics` and
finite `occupancy`, together with `read_cut`, at one native journal frontier.
Deferred model and clock fields use `session/traceValueRead` or
`session/tracePage` at that returned cut and exact Node. The selected occupancy
and Journal domains share the live reader's source checks and 65,536-byte chunk
bound. These reads do not attach or activate the conversation. Missing derived
aggregate evidence is an observation-source error, not an older total or an
execution outcome.
It does not initialize a runtime, resolve tools or probe a provider. The WebUI
loads it alongside history, displays persisted model settings before attachment,
and retires late metadata replies when attachment or navigation changes.

### Bounded history windows and Host execution retirement (v52)

`ConversationWindowAt` is `latest`, `older {before, cut?}`,
`newer {after, cut}`, `turn {id, cut}`, or `message {id, cut?}`.
`ConversationWindow` includes its
`cut`, bounded `page`, optional `newer_cursor`, and exact `target` /
`target_cursor` for Turn navigation. Native SQLite resolves the identity and
rejects foreign, future or mutated cuts. Appends preserve frozen reads. A distant
jump needs one at-most-64-entry read; the browser retains a finite historical
window independently of the native live tail. See [conversation reading](conversation-reading.md).

`session/summary` includes `ownership_generation`, an exact decimal integer
assigned by the native catalog. Session creation and active-node replacement
persist the new catalog commit generation with the active-node selection at the
catalog rename visibility point. Metadata changes and repeated selection retain
the generation. A → B → A therefore has three distinct ownership generations.
The catalog requires this field and carries no format version.
`session/switchNode` retires the old resident runtime, commits the selected node
and its ownership, then composes the successor runtime. Failed composition does
not roll back the committed selection. Cold attachment and history reads do not
select a node.

`session/ownershipRetired {session_id, retired_through}` publishes an inclusive
ownership-generation watermark after committed Session deletion or active-node
replacement, including uncertain directory durability. Pre-rename failures
publish nothing. The log coalesces by retaining the greatest retired generation;
its delivery sequence is only an observer cursor, never execution authority.
A delayed or reordered watermark cannot retire a successor generation.

The Product Host subscribes before native ownership reads. Each request registers
an admission before its read starts, retaining the greatest matching retirement
watermark until the request ends. After the read, the Host validates native
Session/node identity, workspace authority and generation. Before synchronous PTY
reservation/spawn, and after any capacity-eviction wait, it rechecks that admission.
The notification handler synchronously fences pending admissions and starts
settlement of registered PTYs at or below its watermark. A notification during
PTY readiness therefore finds an already registered owner; a notification during
the native read fences its later completion. Unrelated Sessions and successor
generations remain usable. No permanent Host watermark cache is required.

A read authorizes execution under its exact generation, not an indefinitely
current Session. Native replacement may precede delayed notification delivery;
any already admitted execution remains owned and settles when retirement is
observed. No browser-supplied generation authorizes execution. Input and resize
reread native authority and require the terminal's exact retained generation;
close only settles an existing matching Session/node/terminal identity and does
not readmit execution. Native connection loss permanently closes this Host's
terminal admission; a replacement Host requires its own observer lifetime.

Retirement, explicit close and shutdown share the supervisor settlement promise.
Capacity is released only after native child-reaping proof and successful outer
supervisor exit. Failures retain capacity and remain observable. This publication
does not replace process containment or transfer authority to a browser holding
a terminal ID.

### Message-positioned transcript windows

Use `session/history` with `{ type: "message", id, cut }` to open an exact
message on the selected node. The native message index supplies the position.
The window starts at `target_cursor` and contains up to 32 entries. Only a
Turn selection sets `target`. Unknown, foreign and out-of-prefix messages fail.

### Exact Tool occurrence navigation

App Server exposes `session/traceLocateTool` and `agent/traceLocateTool`.
Both take the current parent `target` and a `locator` containing
`occurrence: { assistant_message_id, block_index }`, `call_id`, and `tool_id`.
The Agent method also takes the registered `agent_id`. Runtime Client v101 carries
`agent_trace_locate_tool` through the child inspection protocol.

The native reader validates the canonical assistant block, then searches indexed
execution-start facts through one finite Journal cut. Provider call IDs are not
globally unique: the canonical message, block and exact Tool identity disambiguate
repeated IDs. The lookup covers the complete local execution history independently
of loaded browser pages and runs on the blocking read pool. No current Tool
configuration or output text is used to infer an execution.

The `trace_tool_location` result contains `location: { record_id, page }` or
`location: null` when that canonical block has no local execution record. `page`
is a bounded, contiguous native window ending at the selected execution; its
opaque `next_cursor` supports ordinary older paging. Existing `traceDetail` reads
load the heavy result by the returned record ID. Child lookups use the registered
child store and remain available after the process exits or the Session reopens.
A parent's occurrence never selects a child execution merely because IDs coincide.

The WebUI's Inspect action selects this native landing and opens the correct
Conversation's Trajectory inspector. A historical landing remains in place during
live refreshes; lifecycle repairs still apply, and Return to latest explicitly
replaces the interval. Attachment, navigation and visible-Conversation ownership
fence late results. Neither missing execution evidence nor lost transport responses
cause neighbour matching or replay a Tool operation.

### Exact Session Node metadata (v52)

`session/node` requires both Session and Node identities. It reads the existing native catalog node map under the catalog lock, returns immutable origin and conversation identity, and fails with `unknown_session`, `unknown_node`, or `deleting_session` as appropriate. It never substitutes the active Node, opens a Conversation store, acquires an Agent execution attachment, or enumerates the tree. `session/tree` remains the paged browsing operation. Fork discovery and source attachment preparation use the exact read; Web navigation and attachment observation fences retire late metadata replies.

Tool associations in frozen request detail carry nullable `wire_id`. Null means
both occurrences are covered by native continuation and this request transmits no
correlation field for them. Stored Responses results retain the actual accepted
output's native ID; stateless replay and full explicit history retain their encoded
request-local IDs. This observation contract is App Server v108 / Runtime Client v101;
only the current schema generation is shipped.


## Generic file upload policy (v108)

App Server v108 retains the removal of generic file count, per-file bytes and aggregate bytes
from `ServerCapabilities.upload_policy`. It now advertises transport flow control
only: `max_concurrent_transfers` and `max_chunk_bytes`. The native Session accepts
ordinary workspace attachments without a product count/size cap, matching DSH.
The carrier receives one chunk at a time into anonymous scratch storage and
hands complete, verified file bodies to the existing native allocation owner.

Each `session/uploadPrepare` operation admits exactly one file. Multi-file selections
are queued as independent operations by the Composer; there is no selection count
limit. The native Session upload owner still controls allocation, commit, and
receipts. One bounded filename and one receipt per operation keep every committed
wire upload recoverable through repeatable `session/uploadStatus` reads, including
after a lost carrier acknowledgment.

Web and TUI negotiate only `rustx.app-server.v108`. Earlier peers are rejected
explicitly. The current native contract is Runtime Client v101, with a
versionless catalog and SQLite Session format 4. There are no old
policy fields, alternate upload paths or compatibility handlers. See [Shared workspace uploads](session-uploads.md).

## Workflow file authoring (Issue #491)

Workflow authoring methods expose native files of one exact scope; the
semantics are specified in [Workflow authoring](workflow-authoring.md#file-authoring-app-server-and-web).

| Method | Params | Result |
| --- | --- | --- |
| `workflow/list` | `target` | `workflow_library`: `target`, `directory`, `absent_revision`, bounded `files[]` and an optional directory `diagnostic` |
| `workflow/read` | `target`, `id` | `workflow_source`: `revision`, `present`, a strictly parsed document reference (absent for a malformed file), `diagnostic` and the editor `vocabulary` |
| `workflow/check` | `target`, `id`, candidate `document` reference, optional `context`, `explain` | `workflow_check`: a read-only `report` reference (`report_id`, byte length, SHA-256) for the complete structure/dependencies/Explain report and candidate revision |
| `workflow/checkReportRead` | `target`, report `reference`, `offset`, `max_bytes` ≤65,536 | `workflow_check_report_chunk`: exact `offset`, base64 `data`, optional `next_offset` |
| `workflow/checkReportRelease` | `target`, report `reference` | `workflow_check_report_released`: connection-local scratch cleanup |

Writes add no method: `configuration/sourceWrite` accepts the mutation
`{kind: "workflow", id, edit}` with `edit.operation` one of `create`,
`replace`, `copy` or `delete`, under the ordinary `expected_revision` fence. The
acknowledgement is the existing `sources_written` receipt (file `revision` and
`configuration_revision`). A rejected candidate returns the error data
`{kind: "workflow_invalid", diagnostic}` and leaves the file unchanged; a
changed revision is the ordinary revision conflict.

These authoring reads are side-effect free (`may_commit` is false): they start no
node, connect to no provider or MCP endpoint and read no credential. Diagnostic
paths are bounded to 512 bytes and details to 1 KiB, and each listing entry to a
7 KiB serialized share, so a scope's at most 128 files always list within the
message bound. Document numbers follow the Workflow number contract: a file or
candidate holding a number a browser would round, retype or re-sign (an integer beyond ±(2^53 − 1), an integral float such as `1.0` below 1e21, or negative zero) is `unsupported_number`; see [the number contract](workflow-authoring.md#number-contract). Workflow durations use exact decimal strings in App Server JSON and TypeScript.
For example, `"timeout_seconds": "1.001"` represents 1001 milliseconds. Workflow source and normalized documents each
have an independent 16 MiB native limit; candidate transfer has a 32 MiB wire
encoding allowance. The complete check report, including a single schema larger
than a control record and the requested Explain, uses native-held anonymous
scratch and 64 KiB reads. Derived report size has no source/candidate byte cap.
Report references are read-only and cannot be used as candidate/source-write
capabilities. Candidates and reports share four connection-owned scratch entries
and a 60-second idle lease; releasing or closing retires them. Every ordinary
control record retains its 1 MiB limit.

A `create` or `copy` that would pass a discovery bound (1024 authored entries or 128
`.yaml` entries in the directory, or 64 composed Workflow IDs: User alone for a
User target, User with the Workspace for a Workspace target) is refused before publication with
`workflow_invalid`, diagnostic category `capacity`; see
[Capacity](workflow-authoring.md#capacity).

Workspace targets reach the App Server through the Product Host, which maps a
registration ID to its directory on its per-registration lane
(`/product-host/workflow`); browsers never send Workspace paths. Each request
carries the Product Host authority scope the browser transaction was bound to,
validated in the lane immediately before native dispatch, and, separately, the
native App Server identity (`native`, the `authority_id` the browser observed at
`initialize`), which the Host compares with the connection it initialized before
sending any Workflow request (`native_replaced` otherwise). User-scope
calls use the browser's App Server connection directly. A lost write
acknowledgement on either path is reported as uncertain and reconciled by
rereading, never by replaying the write.

## Named auxiliary consumers

Protocol v108 exposes `auxiliary/classify`, `auxiliary/btw`, `auxiliary/status`, `auxiliary/result`, `auxiliary/submissionLookup`, `auxiliary/cancel` and `auxiliary/discard`. Starts return bounded native receipts; notifications use `auxiliary/segment` and the current registration slot. Every carrier uses the existing DeliveryAccess/Writer publication fence. Cancellation retains reserved control capacity. [Semantics, exact correlation, limits and ownership](auxiliary-consumers.md) apply to generated direct, Stdio and WebSocket clients.

## Scheduler controls

`schedule/catalog { session_id?, after?, limit, query? }` reads the authenticated
user's ProductRoot catalog. `entries` contains [schedule values](scheduler.md#inspect-and-edit).
Pass the returned `next` offset cursor as `after`. An optional Session filter
selects fixed targets. The unfiltered catalog includes per-occurrence targets
and schedules whose originating Session was deleted.

`schedule/changed {}` is a coalesced read-invalidation notification available
without Session attachment. It conveys no task or execution authority. Native
changes mark the connection's watch receiver independently of the driver's wake
handle; clients reread on this hint, reconnect and focus return.

Session-scoped methods require an initialized product-control connection and
explicit `session_id` and `node_id`. They identify the invocation context.
Schedule IDs resolve in the user's store. Workflow recovery addresses the
exact target node.

| Method | Additional params | Result |
| --- | --- | --- |
| `schedule/list` | `offset` and `limit` | `schedules` and nullable `next_offset` |
| `schedule/get` | `id` | Current schedule if present |
| `schedule/command` | `command: {command_id,mutation}` with type `create` or `edit` | `applied`, `deleted`, `conflict`, `not_found`, or `invalid` |
| `workflow/scheduled/getRecovery` | `start_id`, `after_effect_ordinal` (u64 decimal string), `limit` (1–100) | `scheduled_workflow_recovery`: exact native header, bounded effects, committed result and next cursor |
| `workflow/scheduled/cancel` | `start_id` | `scheduled_workflow_recovery`: durable cancellation intent or pre-Claim cancellation |
| `workflow/scheduled/reconcile` | same bounded page parameters as getRecovery | `scheduled_workflow_recovery`: native proof reconciliation, never graph replay |

List positions describe one read. A concurrent edit can change the next page.
Only confirmed target admission updates `lastDelivery`. A receipt cannot prove
business success.

Commands use the native trusted `RuntimeControl` namespace. Clients cannot supply
a Human grant or authority field. Mutation/recovery retains server operation
ownership through settlement if the response waiter disconnects. Retry the same
command identity and authored input after uncertain acknowledgment. On a
revision conflict, read the current value before deciding whether to edit it.
Workflow authoring uses native preparation at the selected node.
Recovery/cancel/reconcile reject force/proof fields. Missing physical proof keeps
capacity and deletion blocked. Scheduled Workflow and interaction DTOs carry a
real Scheduled origin, with nullable outer tool-call identity and no fabricated
Attempt or model turn. Model mutations require Root authority from the current
user request. See [Scheduler](scheduler.md).


### Explicit initialization recovery

`session/retryInitialization { session_id, node_id? }` is a side-effecting control-lane
command returning `submission_intent_accepted`. It replaces only the retained
terminal initialization failure for the exact selected node. An absent/null
`node_id` resolves the current catalog-selected node; an explicit ID addresses that
node without changing the catalog selection. Absent, loading and loaded owners
are unchanged. Another physical node's Session claim still refuses recovery.
Default recovery never follows an older failed node after a cold branch selected
another one. It creates no Session, input, upload or Attempt.
Its synchronous native ingress records a new explicit recovery timestamp, before
configuration/MCP work, and the retry owns one newly armed startup deadline.
Repeated automatic attach/reconnect continues to observe the previous terminal
result unless the user requests this recovery. A retry that itself fails retains
its own terminal result too. Lost responses are uncertain and are never replayed.
Retained WriterAbsent results are per-Conversation receipts outside the physical
registry. They occupy neither a residency slot nor the Session's node claim, so
another cold node can load while the old node retains its failure. Retry, new
submission intent and replacement each reserve capacity atomically before
starting another loading owner; capacity refusal leaves the prior result intact.
WriterAbsent failure receipts also permit ordinary cold historical reads, including
`session/history` and `session/traceHistoryDetail`. Reading preserves the original
attach error and starts no runtime, MCP initialization or input replay. Loading,
Unloading and invalid live runtime cuts still reject reads through their fences.
Web Open Session performs fresh Product Host authorization before this command;
TUI explicit reselection can recover a known failed attachment. Initial create
continuation and transport recovery do not emit it.

## Thread runtime status (v108)

`thread/read` and each `thread/list` row include `status`, `statusRevision` and
nullable `runtimeIncarnation`. `thread/loaded/list { offset, limit }` returns
`{ type: "loaded_threads", data: ThreadStatusEntry[], next_offset }`, with limits
1–64. Session list/summary envelopes include the exact active node's `thread_id`
and nullable `thread_status` proof. A busy Native source removes only that proof,
so metadata and other Threads stay readable; the retained identity accepts later
recovery notifications. Strong Thread reads return observation-unavailable errors
until Native facts can be captured. Status has camelCase tags `notLoaded`, `idle`, `systemError`, or
`active` with `activeFlags: []`, `waitingOnApproval`, `waitingOnUserInput`, or both
in that order. Generated v108 DTOs and schema are authoritative.

Initialized clients receive instance-level `thread/status/changed` without a
transcript subscription. The payload is `{ threadId, status, revision,
runtimeIncarnation }`; revisions/incarnations retain exact decimal string encoding.
Compare revisions within the negotiated App Server authority before replacing a
snapshot or notification. Thread identity must also match the rendered target.
On `thread/status/resyncRequired {}`, withhold current-status claims and reread
current catalog/view or loaded-Thread pages. A later resync during those reads
requires a subsequent repair, rather than coalescing away the later gap.

Reads never load cold runtime/history, initialize MCP or call models. Notifications
carry no transcript, Tool result or permission request. Status is observation only;
`idle` does not imply successful Turn completion, `notLoaded` is not deletion or
connection loss, cancellation ACK is intent, and an application Tool callback does
not imply a human-input wait. See [native derivation and recovery rules](app-server/shared-control.md#thread-runtime-status-v87-amendment).

A nullable metadata proof revokes status cached before that metadata request.
Clients retain a successful higher-revision Native notification received since
its start, so a recovery notice arriving before the nullable response is not
lost. Duplicate or delayed revisions do not certify recovery. Thread identity
remains available for later notifications even while its status is unknown.
