# Classification and temporary questions

Classification and BTW are named consumers of the native auxiliary executor.
The public boundary is `auxiliary/classify`, `auxiliary/btw`, `auxiliary/status`,
`auxiliary/result`, `auxiliary/submissionLookup`, `auxiliary/cancel` and
`auxiliary/discard`. There is no public generic dispatch. These methods require
an exact current attachment. Every authenticated and initialized ordinary client
has the same API eligibility. Native Call ownership, policy, scope and identity
checks remain effective; closing one client cannot cancel another client's Call.
WebSocket uses the ordinary instance credential and stdio trusts its OS pipes.
The managed Web launcher supplies that credential through its authenticated
no-store bootstrap. Credentials stay in page memory and never enter browser
storage or a question fingerprint. See [authentication and shared control](app-server/shared-control.md).


A start response contains only CallId, correlation and original submission scope.
Native ownership transfers first; the successful response waits for confirmed
`CallStarted` (not inference). Preparation failure returns an error with no
successful receipt and no provider dispatch. The manager OperationLease covers
admission and transfer; confirmation waits outside that lease. Closing a panel,
transport or attachment cannot cancel admitted work. Explicit cancellation uses
the exact native Call scope without consulting an observation Source or waiting
for a Source read. Discard releases output reservation; it does not cancel work.
If publication loses its authorization or is cancelled after native admission,
the response is `outcome_unknown`, not evidence of non-admission. The browser
retains the original correlation and reconciles it by read-only lookup; it cannot
replace that unresolved question. This applies before the Writer's first
acceptance and to the in-process return, including bounded error substitution.

## Ownership and commit points

1. Structural validation and the original SubmissionPermit precede asynchronous
   App Server routing. Association retirement closes this same permit.
2. Exact Conversation-local durable correlation lookup precedes changing model,
   context or resource preparation. A matching version-1 semantic fingerprint
   returns the original receipt, including after output expiry. A mismatch is a
   conflict. Inherited audit is never a target-local submission authority.
3. Result count/bytes are reserved before the existing general auxiliary Call
   permit. All acquisitions are nonblocking and unwind on refusal. Existing
   protected Compaction capacity is unchanged.
4. Native registration locks the original permit, attachment authority, then
   the active-submission map. Lookup releases the map before acquiring that gate;
   a generation check refuses admission if concurrent ownership changed. Cancel
   and detach take attachment authority before the map. Host registration owns
   this shared authority: Host detach, handle detach and Drop revoke the same
   gate used by final transfer, cancellation and discard. Detach releases the
   projection lock before acquiring the gate, then removes only that exact
   registration while holding the gate. A losing original scope
   cannot register later. Preparation runs under the native execution owner.
   Store reads run on a blocking worker, whose real join remains owned by the
   manager operation even when the RPC waiter disappears.
5. The existing required-write owner commits Call/Request facts. The physical
   join callback makes the compact result available, closes submission evidence,
   then removes live correlation ownership. Inference stopped, durable execution
   outcome, settlement confirmation and output availability remain separate facts.
6. App Server replies keep counted result copies through final disposition.
   Registration and DeliveryAccess are revalidated at physical Writer acceptance;
   the same mechanism covers direct, Stdio and WebSocket carriers. Auxiliary
   notifications neither advance nor manufacture a Runtime Client cursor.

Lookup returns Known from original local durable facts, Pending from a matching
live original scope, ConfirmedNotAdmitted only after original closure/physical
exit and a successful authoritative absence read, and Unresolved otherwise.
The process registry has 128 active and 128 retired scope records. Eviction or
process restart loses negative proof, yielding Unresolved, never guessed absence.
A Pending CallId is provisional identity for exact cancellation, never a
successful receipt; readers keep querying the original scope until Known or a
proven negative result. There is no automatic resubmission, result ACK or
consumption lease.

## Inputs, models and domain acceptance

Correlation is 1–128 ASCII bytes (`A-Z a-z 0-9 - _ . :`). Explicit text must be nonempty UTF-8. The frozen request must fit the selected
model's input budget after reserving output, including instructions, history and media.
Classification has 1–32 distinct labels of 1–128 UTF-8 bytes. Its input is
explicit text or one authorized historical MessageId. The fingerprint encodes
version, consumer, Conversation, exact input and ordered labels; transport state,
resolved models and sampled history are excluded. Whitespace is semantic input.

Classification History compiles the selected message into bounded request-only
data, retaining its source role/identity in the text and its exact MessageId and
read cut in Call evidence. Text User/Assistant content, Assistant refusals and
the existing text-oriented ToolResult projection are supported. ToolCall-bearing
Assistant messages, reasoning state and media are explicitly rejected before
dispatch. A ToolResult is never replayed as an orphan provider tool message;
there is no fabricated ToolCall, canonical identity or continuation. The complete
classification text, including its source header, participates in the same request check.

Classification accepts exactly one JSON object with the sole `label` property,
whose string exactly matches a supplied label. Arrays, extra/duplicate members,
prose, fences and out-of-set labels are domain failures even when the provider
completed successfully. Neither consumer commits a canonical message, grants
tools, routes a workflow, or sets primary continuation.

BTW captures the current committed Context projection and eligible tail at one
store read transaction. An unfinished Tool batch ends eligibility immediately
before its Assistant message: the native pending-occurrence index selects that
canonical Ledger position without reading tool bodies. Later messages remain
outside this cut until the batch completes. Both cold and incremental compilation
use that same explicit resource frontier; the primary request compiler continues
to reject incomplete Tool batches. The temporary question is request-only input
with no canonical MessageId. Its independent instruction treats historical content as data. Context
media preparation, required sealed-artifact reads and provider translation finish
before RequestStarted. Input that cannot fit is rejected; this path never invokes
compaction or silently truncates historical text. Existing image projection rules
still determine the supported image subset.

Classification and BTW share the Session's one Auxiliary Model policy with
Summary and Title: `mode = "session"` or an explicit catalog model, with an
independent Profile strategy (`lowest` by default, `model_default`, or an
explicit Profile id), request parameters, and output limit. Native settings,
effective readers, and Web Settings expose that single policy. Primary model
changes preserve it. Resolution is frozen at each consumer's admission
boundary. A duplicate returns before resolution.

## Retention, delivery and browser behavior

Temporary answers and classification results expire five minutes after completion. Repeated reads
neither consume nor renew them. Native retention reserves 16 slots/1 MiB per
Conversation and 128 slots/8 MiB per process. A separate copy budget has the same
bounds and survives discard/expiry until response disposition. Each complete
auxiliary response/notification is limited to 64 KiB; result payload counting
reserves 4 KiB envelope headroom. The frozen invocation supplies the provider
output-token limit and normalized generation safety budget. Visible output and
reasoning share that budget, with a separate reasoning guard.

Read `auxiliary/result` with the current attachment read authority, CallId and
zero-based `page`. Start at zero. A complete inline answer has kind `btw`.
When the JSON-encoded result exceeds the inline record budget, an anonymous
temporary file holds the exact UTF-8 answer for that slot. The result has kind
`btw_page` with `text`, `page` and `pages`. Concatenating pages in order
reproduces the answer byte for byte. Reads are repeatable, and a page never
splits a Unicode scalar. Each file is bounded by the admitted generation.
An unsuccessful spill yields a rejected result with reason `unavailable`.
Discard, expiry and runtime teardown release the file after any admitted read
finishes. A durable receipt cannot reconstruct a lost temporary answer.

One weakly owned cleanup task per result owner handles TTL; rapid completion and
discard cannot accumulate timer tasks or keep an idle Runtime resident. A bounded
16-entry disposition ring distinguishes recent expiry/discard; older unavailable
results remain associated with their original durable Call.

BTW streams Reset/Text records with CallId, RequestId, attempt and UTF-8 byte
frontier. Reset precedes a new attempt. Each observer has 16 queued records;
text chunks are at most 1024 bytes. There are at most 16 observers per Conversation
and 128 per process. Full/closed observers retire without blocking execution.
A missing reset/chunk means incomplete display. Only an authorized retained final
result repairs it; late fragments cannot overwrite that completed answer.

The Web client retains at most 16 shared question/draft slots across visible and
hidden views. Drafts and submitted questions each fit within the 1 MiB transport
budget. The client checks the complete serialized request before dispatch.
Each slot displays one bounded record of provisional text, an inline answer or
a single temporary page with previous and next controls. Page reads replace the
displayed text and report expiry without resubmitting. Drafts remain in memory, keyed by authority,
Session and Conversation. Explicit release, deletion and authority/Conversation
replacement retire drafts; transport loss does not. There is one observation
owner and one sequential read in flight. First admission acknowledgement consumes
only a draft that still matches that question and exact authority/Conversation,
including while closed. A delayed or repeated receipt cannot erase a newer edit.
The question form lives in an existing
Workbench sidebar tab, alongside file and CAD tabs. Sidebar chrome provides the
entry even while collapsed. Closing, switching or reopening the tab never
submits or cancels a question; reopening observes the retained execution/result.
Only inert tab layout is persisted, never question text or drafts. Panel close
aborts reads only. Exact
Call cancellation uses retained attachment observation identity even while Source
readiness is unavailable or a checkpoint is blocked; native checks enforce the
exact live attachment and connection-owned Call scope. Source
unavailability or a failed read stops automatic polling; Check status explicitly
retries reading. Exact target, connection generation, CallId, RequestId and attempt
fence updates. Decode-time acknowledgement retains CallId, scope and correlation
before response pumping can invalidate a connection. A definite submission
rejection settles that question; in-flight or manual lookup cannot reopen it.
Pending or Unresolved lookup cannot downgrade a confirmed receipt either.
Unresolved correlation survives transport loss and is queried read-only after
reattachment. Switching the primary model resets only primary-owned settings and
preserves all independent auxiliary policies. Ctrl/Command+Enter submits, Escape
closes, and focus returns to the
opener. English/Chinese states distinguish provisional, incomplete, uncertain,
settling and complete output. Model text renders as text.

## Capacity envelope and maintenance

Logical freezing does not imply zero-copy media. The following counts are
simultaneously owned payloads; allocator capacity, container/node overhead,
thread stacks, SQLite pages and TLS/kernel buffers additionally contribute to RSS.
Those implementation-dependent costs must be measured when dependencies change.

| Component | Per admitted Call / owner | Multiplicity and release |
| --- | --- | --- |
| Execution | Existing 3 general / 4 total per Conversation; 24 general / 32 total process | Physical adapter and writer join, including cancellation |
| Selected history | 16 MiB resident body budget, excess bodies in temporary storage | Snapshot clones share the backing file until the last reader drops it. Materializing a body allocates separately. |
| Invocation parameters | 128 KiB serialized before cloning | One admitted invocation plus adapter request copies |
| Frozen request | 64 MiB counted neutral serialization; separate 64 MiB final provider-JSON count | Full real translation, including media and escaped tool parameters, is counted before CallStarted; frozen retries preserve that shape |
| Required media snapshot | Per-route occurrence and base64 limits, plus at most one measured but omitted PNG per view | Snapshot, materialized request, retry request and base64/provider value may coexist |
| Image decode | Existing 48 MiB decoder work budget | Serial capture per Call; concurrent Calls multiply this bound |
| Upload materialization | Existing 16 MiB capture/render bounds | Frozen projection and materialized request coexist |
| Raw provider response | Frozen generation bytes and token framing allowance, clamped to 2–64 MiB | Checked before SSE/JSON parsing, including error bodies |
| Generation | Invocation generation and reasoning budgets, existing 4096 content-block frontier | One sequential request per Call; at most 3 attempts |
| Required persistence | Call start 8 KiB; Request start/terminal 16 KiB; audit record 12 KiB | Existing 32 process write scopes and bounded reaper pool |
| Retained records | 16/128 slots, 1/8 MiB Conversation/process | Pending reserves maximum, completion shrinks bytes, TTL/discard releases |
| Temporary answer files | At most one file per spilled result, each bounded by the frozen generation budget | Retained slots own files. An admitted copy can keep a file open until its page read finishes. |
| Result response copies | Separate 16/128 slots, 1/8 MiB | DTO, encoding and transport acceptance buffers coexist until disposition |
| Observer queue | 16 records × 16/128 observers; 1024-byte text chunks | Retired on first Full; existing physical outbox remains separately bounded |
| Physical transport | 32 outbound records plus documented writer/encoding copies, 50 in-flight requests (32 attachment / 8 observation / 6 ordinary / 2 Session metadata / 2 control) | Existing transport budgets, with a 64 KiB auxiliary record ceiling |
| Browser | 16 entries × (two 1 MiB input windows + one 64 KiB output window + bounded metadata) | JS UTF-16 and transient concatenation/JSON copies are additional; one read owner |

For each active Call, account for all of the following together, even where
particular phases make their maxima mutually exclusive:

- Selected history `H <= 16 MiB`, a read page `h <= 4 MiB`, captured uploads
  `U <= 16 MiB` and decoder workspace `D <= 48 MiB`. For this consumer the
  historical and complete views use the same images. The selected PNG bytes
  `I` are bounded by the smaller of `max_images × 256 KiB` and
  `floor(max_base64_bytes / 4) × 3`. The media snapshot `S` can also hold one
  measured boundary PNG, so `S <= I + 256 KiB`.
- Frozen request `F <= 64 MiB` (counted serialization, excluding image bytes)
  plus `I` image bytes. A dispatched retry clone shares the immutable PNG
  owners. The conservative estimate below charges both copies in full.
- Provider translation has separate typed values, detached JSON values and one
  serialized HTTP body. Count up to three copies of the translated payload `P`;
  each occurrence contributes `4 * ceil(png_bytes / 3)` encoded bytes. Count
  escaping and protocol metadata in `P`, rather than adding only raw media.
  `validate_bounded_prepared_request` counts the actual final JSON through a
  bounded sink and enforces `P <= 64 MiB` before CallStarted on every protocol.
  This includes strings produced by re-encoding historical Tool JSON arguments,
  actual protocol wrappers and base64 data URLs. The boundary test uses NUL,
  newline, quote, backslash, Unicode and nested arguments, accepting the exact
  encoded length and rejecting one byte less for all three constructors.
  Preflight and actual dispatch both translate, sequentially. The pinned
  async-openai 0.41.3 request factory serializes once into shared `Bytes`; its
  factory/request clones share that buffer. Anthropic uses one reqwest JSON
  body. Reevaluate this multiplicity when either implementation changes.
- Raw parser input `B`, its SSE frame, parsed event and normalizer
  state can overlap. Charge four `B` payload allowances plus two normalized
  generation buffers `G` from the frozen invocation. JSON object/array and allocator overhead
  is additional. Even an oversized individual network chunk is rejected before
  entering these accumulators. The already-received chunk and HTTP/TLS buffering
  remain transport-library allocations, not retained model output.

Thus a conservative *payload ledger*, in MiB, is
`H + h + U + S + D + 2(F + I) + 3P + 4B + 2G`. For the example with `B = 2 MiB`, `G = 256 KiB` and the default image limits,
`I <= 12.5 MiB` and `S <= 12.75 MiB`, giving at most `450.25 MiB` per admitted
Call, `1350.75 MiB` per Conversation and `10806 MiB` per process. Recompute
these figures for routes with different limits. Preflight rejection
still performs bounded local translation from the already bounded neutral input;
its temporary tree/allocator overhead is part of the measured preparation work,
not an admitted oversized wire buffer. An RSS claim must include those overheads
and the other library costs above. The total/general caps of 4/3 and 32/24 still reserve Compaction
capacity. Retries multiply cumulative allocation and network traffic by at most
three; sequential physical join prevents multiplying simultaneously live adapter
copies by three again. Cancelled Calls retain this accounting until local exit.

Delivery adds at most 8 MiB of retained records and 8 MiB of counted response
copies per process, plus temporary file storage as listed above. Observer text payload is at most
`128 * 16 * 1024 = 2 MiB`, plus fixed identities/frontiers and container overhead.
With `C` admitted physical connections, auxiliary-only outbound encoding adds
`C * ((32 + 5) * 64 KiB + 32 * 2 KiB + 1024 bytes)` using the existing queue,
candidate, acceptance, frame and writer-buffer copy accounting. Mixed traffic
keeps the existing 1 MiB general-record transport envelope. In-flight input
records and manager/read owners retain their existing finite host budgets.
Browser retention adds at most 33 MiB of logical UTF-8 text plus bounded metadata,
up to twice that for UTF-16 strings, plus one response parse and transient
concatenation; one observation owner prevents parallel unbounded read copies.

The adapter measurement fills the default pixel budget with 16 distinct
2048 × 2048 PNGs (256 KiB each, decoding to 16 MiB each). It uses three concurrent real HTTP requests held
at response gates, three successive physical phases, and cancellation with real
join before reuse. It prints image Vec capacities, encoded request bytes and
Linux VmRSS/VmHWM at each held phase. The fixture deliberately retains its HTTP
request captures; its RSS therefore includes server-side copies and must not be
reported as native-client-only memory. This is an allocation experiment, not a
wall-clock assertion.

The separate native measurement enters the real BTW endpoint over the ordinary
catalog/HTTP binding and SQLite store. Three Calls capture the same sealed
Artifacts up to the default pixel budget. Two use all three real executor attempts, while the
third is cancelled at its first response gate and joined. After capture, the
fixture overwrites those Artifact files with different same-length bytes: all
retry HTTP bodies must remain byte-identical, while a new capture must fail
before another provider request. Phase snapshots report RSS/HWM including
concurrent PNG validation, native materialization, preflight and real translation.
The final snapshot is after host shutdown and all execution/writer joins.
Linux measured results (Rust 1.98.1, debug build; shared test process and fixture):

| Experiment | Encoded HTTP bytes/request | RSS at held phases (KiB) | HWM after joins (KiB) |
| --- | --- | --- | --- |
| Three real adapter requests, three phases | 5,593,720 | 188,996 / 212,136 / 254,580 | 254,708 |
| Three native BTW Calls, two retries each for two Calls, one cancelled | 5,593,928 | initial 223,632; first 408,124; retry phases 410,332 / 427,876 / 450,264 | 457,256 |

The native experiment made exactly seven HTTP requests, compared each successful
Call's three bodies byte-for-byte and rejected the post-tamper capture with no
eighth request. All assertions passed. These figures include allocator retention
and fixture captures; they establish the observed workload, not an upper RSS
bound or a promise that freed allocator pages immediately return to the OS.

Run these experiments explicitly with:

```sh
cargo test --test provider --all-features measure_auxiliary_maximum_media_concurrent_adapter_copies -- --ignored --nocapture
cargo test --lib --all-features measure_btw_maximum_shared_media_native_retries_and_cancel_join -- --ignored --nocapture
```

The exact/+1 byte unit tests and valid-response negative controls additionally
verify raw-budget enforcement for OpenAI Chat, OpenAI Responses and Anthropic,
including a valid over-budget SSE comment with no delimiter and valid whitespace
before an HTTP error object. All three controls succeed/parse when the cap is
removed, so an unrelated parser failure cannot make the enforcement test pass.

Increasing a limit requires reevaluating concurrent copies, physical owners,
encoded envelopes and the measured dependency costs, not just a test threshold.

Lifetime disk growth is intentionally distinct: one local Call plus at most three
Requests and their required settlement/audit facts remain for the Conversation
lifetime. TTL does not bound audit disk usage or erase submission association.

## Consumer integration template

A new internal consumer defines validated semantic input/fingerprint, reserves its
bounded delivery state, freezes its own model/resources, prepares a FrozenCall and
installs an AuxiliaryConsumer. It implements output/generation limits, optional
attempt/text observation and domain acceptance in the physical-settlement callback.
It uses existing admission, required-write, cancellation and physical join owners.
Do not add a purpose switch, scheduler, detached inference task, second durable
cursor, result ACK state machine or primary-runtime continuation to the executor.
Expose a named authorized boundary only when the product needs that consumer.

## ExternalAuxiliary ownership and atomic admission (Issue #606)

`ExternalAuxiliary` is the runtime-side owner of external auxiliary work —
classification, BTW delivery and title invocation. `ConversationRuntime` no
longer contains this business logic; hosts reach it through
`runtime.external_auxiliary()`, which performs the subscriptions and
submissions described above without exposing coordinator internals.

Admission is a single atomic operation. `admit_auxiliary_work` runs inside
one coordinator critical section and returns an `AdmittedAuxiliaryWork`
bundle: the frozen `ResolvedModelInvocation` for the requested
`AuxiliaryInvocationKind` (Classification, Btw or Title), the resource
snapshot and its revision, the effective `ModelTimeoutPolicy`, the executor
capacity reservation (which itself acquires the Call's `LifecycleAdmission`),
and — only when the consumer asks for it — the business admission that
survives Call settlement (the title publication tail). Because all of it is
captured under the same lock acquisition, the execution snapshot can never
be newer or older than the capacity it was acquired with, and every refusal
path releases the whole bundle together.

This replaces the previous shape where a consumer sampled configuration
state first and then contended for executor capacity in separate steps —
the window in which a concurrent configuration commit could pair a stale
snapshot with fresh capacity. There is exactly one admission entry point
and no retained legacy path.
