# Independent asynchronous compaction

The active ConversationRuntime owns one Session-scoped proactive Compaction
Operation, including any completed result awaiting installation. One blocking
recovery or idle manual operation may compete with it. The triggering Attempt
is attribution; an Attempt waiting for a result is a consumer. Neither owns
the asynchronous operation's lifetime.

## Execution and installation

All modes share the Context capture, sequential generation and activation
kernel. Capture freezes a finite historical prefix, Resource Read Cut,
invocation, Profile, media rendering, source identities and cumulative work
allowance. Generation accepts ordered, fully priced source fragments and
returns a detached result. Intermediate JSON grants no projection authority.

Context renders each retired source once. Tool calls keep their full JSON
arguments. Each result joins projected text and JSON blocks with LF. Up to 2,000 UTF-16
units survive intact. Longer results keep up to 1,000 units at each end,
stopping at Unicode scalar boundaries. The omission count measures
UTF-8 bytes left out of that projected stream. Status, exit code, upstream
truncation, artifact and media references, and managed output feedback survive
separately. The complete rendering, including the notice, enters fragment
accounting. Canonical results, primary requests and the retained tail keep
their existing content. No spill file is opened for this preview.

The Agent Loop accepts next-step contributors once, takes one ready-result
consumption cut, validates any selected result, decides pressure and then
stages and freezes the primary request. Later optional completions wait for
the next boundary. They cannot change a staged request, streaming/tool turn
or transient replay. Structurally incomplete tool history is never captured
or installed. The idle coordinator may install a ready result in its existing
serialized maintenance slot without starting an Attempt.

The automatic trigger remains `floor(0.9 * H)`, where
`H = primary window - primary output - automatic margin`. An admissible
request can proceed while its background summary runs. Mandatory admission
or actual provider overflow may consume useful existing work in the recovery
phase, then restage through the ordinary start gate. If that frozen prefix
cannot provide enough reduction, one bounded blocking replacement uses a
fresh current cut. It does not renew an earlier operation's allowance.

## Coverage and current authority

Native coverage identifies a continuous logical prefix within an immutable
root: either the conversation's original history or one exact opaque
checkpoint. A prior authenticated summary represents its complete covered
prefix. Its logical coordinate can advance across later summaries without
comparing message counts from different projections. Different roots remain
incomparable. A fork starts a destination-owned opaque root;
imported coverage does not carry source installation authority.

The validated ChunkPlan cursor mints an in-process complete-source witness
only after accepting every captured range. A sealed proof binds the original
cut and source prefix, frozen rendered roles/offsets, accepted generated
summary and actual generation dependency. Serialized coverage metadata cannot
recreate that proof or authorize a write.

At activation, the current owner reads a coherent current projection and cut,
compares authenticated coverage and constructs a fresh candidate. Compatible
strict advancement is eligible; equal coverage keeps the installed result;
smaller coverage is superseded; unprovable or incomparable coverage is refused.
Completion time does not decide precedence. A newly authorized blocking/manual
owner may separately reduce only the currently installed Summary to fit a
smaller primary request without inventing coverage advancement. Its sealed
in-process permission names that exact Head and retains every current suffix
item. Independent results never receive this permission; their equal coverage
still preserves the installed result. Current retained history and all
later appends survive in order exactly once, with remapped tool occurrences.

The complete current primary request must fit and historical size must
decrease before the existing atomic checkpoint, activation, completion and
receipt transaction. Fresh input and accepted request-only context remain
protected. Installation pricing includes the native permission reminder that
activation re-arms. The accepted contributors and request-only feedback remain
frozen. Confirmed activation stages the reminder as native User context. The
next actual primary request commits it with the rest of that request's context.
Idle installation resets reminder eligibility after the previous Attempt settles,
and cancellation before the next primary starts does not consume it. Current
owner/source fences, cancellation authorization and Head CAS still apply.
A proven CAS loss permits a bounded reread/comparison;
corruption, lost fencing and uncertain commit retain distinct handling.
Exact receipt reconciliation precedes any interpretation of a write failure.

## Limits, timing and lifecycle

The frozen source bounds normal fragment starts. Each accepted fragment consumes
at least one rendered byte or one empty occurrence. All attempts share seven
exceptional recovery actions and at most two
input reductions. Accepted fragments are not replayed on ordinary re-entry.
Each physical Call retains frozen strategy, actual request/usage settlement
and its preceding-Call chain.

Asynchronous work retains the original Auxiliary scope deadline and existing
request, retry/backoff and EOF supervision. Its source plan adds no overall
compaction deadline; a fully accepted ready result has no age TTL. Joining,
retrying and a new Attempt do not refresh its Auxiliary scope. Newly admitted
blocking/manual work retains the plan-derived absolute deadline described in
[Context Engine](context-engine.md#auxiliary-summary-retry-allowance).

Proactive inference uses ordinary Auxiliary capacity; blocking and manual
compaction retain protected capacity. The existing conversation/process total
and general limits remain 4/3 and 32/24.

Attempt completion/cancellation stops its own primary work and waiters, while
independent generation continues. Proven supersession revokes future starts
without reclaiming physically held permits. Drain, deletion, authoritative
durability failure and native cancellation retain physical join ownership.
An already granted commit remains committed after cancellation. The reaper
checks pending terminal publication after joining the physical worker, so a
cancellation received during that join cannot disappear. It removes a terminal
registry entry only after the exact current status has reached the Journal.

`ConversationRuntime::cancel_compaction(OperationId)` targets only the matching
independent operation. An accepted cancellation request does not claim physical
settlement or revoke an earlier commit grant. Unknown and settled identities
cannot cancel a current Attempt or its blocking/manual competitor.

Automatic Session configuration commits retain the existing foreground
boundary. A prepared generation may commit between Attempts while an
independent Summary keeps its original resources. Idle installation validates
against the newly committed generation. Residency still sees active background
work, and drain waits for its real cleanup.

Physical join releases the generation's lifecycle admission. A retained Ready
result can then participate in ordinary idle residency; it does not pin the
Runtime in memory. An idle-claimed drain settles that operation and publishes
its terminal status before reporting quiescence. This uses Runtime lifecycle
authority and introduces no result-age policy.

## Native observations and restart

OperationId and admission generation identify every status and completion.
Trigger attribution, foreground waiter, accepted-fragment count and current
phase are separate bounded facts. Ready is distinct from committed. Only an
actual committed checkpoint creates the durable summary marker; chunks and
superseded results do not. Late callbacks cannot complete or clear another
operation's progress.

Fragment ordinals start at one and advance by exactly one per accepted Summary.
The journal and live projection require contiguous source ranges. A status may
report zero before the first acceptance. Recovery reads the latest positive
`u32` ordinal from the journal. After `u32::MAX`, another fragment cannot start.

Foreground progress retains its native manual, primary-admission or actual
overflow mode across accepted chunks. The Trace owner joins every terminal and
status fact by exact OperationId at its Journal cut; concurrent operations cannot
inherit one another's completion. Typed outcomes distinguish generated readiness,
commit, cancellation, failure, supersession and no effect. Only the actual atomic
completion proves a committed checkpoint.

Inspection pages select that operation's real Calls through the bounded native
operation index and page physical requests at the same cut. Each request carries
the actual frozen ProviderId, logical ModelRef and selected Profile alongside its
wire model. These identities originate in Auxiliary execution and survive later
Session changes. Fingerprints and current configuration are not substitutes for
historical source evidence. Format strategy, predecessor linkage, usage and
uncertainty remain the existing native audit facts.

Runtime Client retains at most two operation records and operation-matched
foreground progress. Indexed frozen-cut reads recover historical observations
without replaying work. Process-local generation and ready bodies are not a
persistent queue. Reopening reconciles an actual committed receipt or records
interruption without asserting that unresolved provider work never executed.
Primary occupancy and separately attributed Auxiliary usage retain their
measurement provenance; absent usage is unknown.

The integrated contract uses App Server v104, Runtime Client v100, SQLite Session
format 4 and Child IPC v45.
Web and TUI consume the same native facts; presentation owns no policy,
retry decision or installation permission.
