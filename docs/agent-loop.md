# Agent Loop (M3 + Issue #22 + Issue #55 + Issue #56 + Issue #130 + Issue #136 + Issue #137 + Issue #201 + Issue #203)

The current Human request owns one consumable model Goal-creation authorization
in `AgentExecution::goal_creation_authorization`. After validating a fresh inbound
batch, preparation installs its newest Human ordinary Message identity in native
order with the current AttemptId and the default budget of 10 autonomous rounds,
replacing the previous authorization. The model supplies only the objective.
Explicit creation budgets and later budget edits belong to Human controls.
A safe-boundary Human batch can authorize later steps even in a continuation attempt.
Runtime/background input alone does not replace or erase Human authority.

Request retries preserve frozen request state; logical model steps consume their
fresh-inbound context; the Human request's authorization survives ordinary model
and Tool steps. These are different lifetimes. Only successful model `create_goal`
consumes the authorization, immediately after its authoritative commit; failed
creation retains it. Goal completion cannot restore it. Tool execution never
searches history or reuses the attempt's initial trigger.

Recovery adopts pending Human input through the same fresh-batch path. An
already-adopted continuation has only a recovered answer obligation, without a
trusted current Human identity/unused authorization in the recovery report or
Request Snapshot. It therefore starts unauthorized and needs newer Human input
or explicit client Goal creation. This bounded restart limitation is detailed in
[Goal extension](goal-extension.md); no Goal-specific recovery log is introduced.


Goal rounds enter as `InboundKind::GoalContinuation(GoalRef)` through ordinary
durable Pending Inbound. The existing coordinator selects/adopts them and admits
the ordinary Agent Loop. At idle, its synchronous GoalRoundDriver may request one
round when the composed Goal is Active, armed, and under budget, with no
pending inbound or owned background or Subagent work. Disabling the extension
disarms pursuit until an authorized resume. Drain preserves phase and
activation. Explicit interruption of an
autonomous active Goal attempt durably pauses the Goal and requests cancellation
of that attempt only while its admitted GoalRef is still current. A later Goal
revision wins unchanged; coordinator settlement winning first refuses the stale
AttemptId. [Goal extension](goal-extension.md) specifies the atomic
acceptance/accounting transaction and the recovery/interrupt/drain contracts.

This document describes the runtime boundary implemented by the M3
deterministic agent loop, mirroring the M2 model-plane documentation in
`docs/architecture.md`, including the Issue #22 conversation inbound
mailbox integration.

## 1. What the Agent Loop owns

WF-02 extracts caller-independent foreground invocation into
`tools::invocation`. The Agent Loop retains accepted Assistant ToolCalls, call
slots, outer sibling ordering, atomic ToolResult batch commit and canonical
history. WorkflowRuntime owns graph progression, concrete node identity, typed
bindings, validated local values and scope settlement. Both use the same native
normalization, approval and foreground deadline/cancellation/settlement owner;
executors still own physical execution and evidence. A fixed Tool node has a
Workflow invocation identity, never a fabricated model ToolCall. Outer Sequential
ordering holds no capacity token needed by nested leaves; leaf scheduling is
separate from canonical sibling ordering. See `docs/workflow-programs.md`.

The loop (`src/agent`) executes one attempt to its single terminal outcome:

- attempt lifecycle (`AttemptStarted` → one terminal settlement candidate,
  normally one committed terminal event)
- turn lifecycle (one model response plus its tool calls and results)
- provider-independent `ModelStreamItem` consumption and canonical `Event`
  validation/message assembly
- the durable publication stream of every model request (Issue #108): opening
  it, feeding the bounded coalescer, committing frames before releasing them,
  committing the publication terminal (U) after the provider outcome (P), and
  settling the stream exactly once as canonical, unaccepted, or incomplete
- tool resolution and tool execution (in deterministic block order)
- canonical continuation state retention and propagation
- safe-boundary inbound mailbox consumption (one finite drain per boundary)
- the attempt-local post-tool-batch delivery marker: one marker after one
  complete canonical ToolResult batch, consumed only by the next existing
  primary step
- cancellation observation and terminal cancellation outcome
- the recorded `RuntimeEvent` trace
- the moved `ConversationState` owned by the attempt while it runs
- the pending fresh inbound trigger lifecycle (`FreshInboundTurn`), the
  attempt-local `PostToolBatch` opportunity, and their composition into one
  native Context Assembly generation
- the finite `ContributorInputSnapshot` boundary and certified-extension
  proposal admission
- the one cancellation-vs-start arbitration point of every model turn
  (Issue #12, M9b): staging without durable effect, then the fused durable
  start commit under the attempt's start gate
- frozen `RequestSnapshot` creation and structural reconstruction checking
- logical model-step retry orchestration: one admitted/frozen logical step may
  own several actual provider requests, while every request crosses the
  ordinary durable start frontier
- one-shot unresolved Publication Audit carryover: source selection,
  request-only ordering, frozen representation/anchor, and the fit
  degradation ladder; it never becomes canonical history or lineage state
- the two typed lifecycle interception seams of Issue #56 (`PreStepPolicy`
  and `ToolResultObserver`), the deferred context buffer they feed, and the
  split between lifecycle *timing* and semantic *ownership*

### Logical model steps and actual requests (Issue #134)

A logical primary model step has one Context Assembly/admission generation and
one frozen request state. It may contain the initial provider request and
bounded recovery requests, each with its own `RequestIdentity`, shared
`RequestIdentity.retry_number`, `RequestId`, provisional Assistant
`MessageId`, `RequestSnapshot`, `ModelRequestStarted` fact, publication stream,
provider outcome, and publication settlement. The Agent Loop owns this state
machine and its retry budgets; provider adapters classify provider failures
from their evidence, while a runtime owner may assign a disposition to a
normalized runtime failure such as a request timeout. An optional
`retry_after_ms` remains separate.

Transient recovery replays the frozen state through the normal
stage/finalize/cancellation-arbitration/durable-start/reconstruct/adapter
frontier. It does not reassemble dynamic context, resample Agent Status,
consume `FreshInbound`, rerun contributors, or admit mailbox arrivals. The
shared actual-request ordinal is collision-free across transient retries and
context-overflow recovery. Overflow remains a distinct Context Engine
procedure: estimator correction, compaction, fit validation, and then a new
frozen post-compaction state within the same logical step. A later transient
retry always uses that post-compaction state.

The transient budget is three retries (four actual primary requests including
the initial request); the overflow budget remains one, so the additive primary
bound is five. Default transient backoff is 2, 4, and 8 seconds, with an
adapter-provided retry hint taking precedence and capped at 60 seconds. Both
publication latency and retry deadlines use the runtime-owned monotonic clock;
tests inject a manually advanced clock.

#### In-band tool-call errors

A tool call that has a usable call id and a non-empty name can be answered
with a `ToolResult`, so its other defects never discard the generation.
The adapter accepts it, and the Agent Loop settles it as a failed result
without executing it:

| Defect | Canonical `ToolCall` | Failed result says |
| --- | --- | --- |
| argument text is not one JSON object | `arguments = {}`, bounded `arguments_error` | the parse reason and the received text |
| the name matches no declared tool | `tool_id = UNDECLARED_TOOL_ID` | the tool is not declared |
| the turn finished with `Length` | unchanged | the output hit the token limit, re-issue the call |
| the parsed arguments violate the Tool schema | unchanged | the schema violations |

The Assistant message commits, every call gets exactly one result, and valid
siblings of a defective call run normally, except in a `Length` turn, where
nothing runs because any call may carry a truncated prefix that still parses.
Replay sends the `{}` placeholder and never the error text, so the next
request stays valid for every provider, and the model reads what it sent
wrong in the result it is answering. `MAX_CONSECUTIVE_MALFORMED_TOOL_BATCHES`
(3) consecutive batches cut off at `Length`, or whose every call had an
`arguments_error` or an undeclared tool, end the attempt with
`RuntimeError::MalformedToolCallLimit` after the last batch settles.

#### Bounded semantic corrective regeneration (Issues #201 and #203)

A physical generation can fail in a way that is not a transport failure at
all: the request reached the provider, the provider generated, and the
*generation itself* is unusable. Three conditions mean exactly that, and the
loop treats them as one class:

| Condition | `ModelErrorKind` | Owner of the evidence |
| --- | --- | --- |
| tool intent has no call id or name, the provider declared it malformed, or reserved markup leaked | `MalformedToolProposal` | provider adapter (Issue #201) |
| a generated channel deterministically degenerated | `GenerationDegenerated` | `GenerationGuard` (Issue #203) |
| a generation budget was exhausted before completion, with no tool call | `GenerationBudgetExceeded` | `GenerationGuard` (Issue #203) |

A request deadline is deliberately absent from that table. `Timeout` is a
transport-liveness class with its own typed detail and its own recovery
architecture; it consumes the transient request-retry budget and never this
one.

They share **one** corrective-generation budget per logical model step —
`MAX_SEMANTIC_CORRECTIVE_GENERATIONS_PER_LOGICAL_STEP = 1` — rather than one
budget each:

```text
logical model step
  semantic generation #1
      accepted -> commit
      semantic anomaly (any class)
          shared correction unused
              -> discard the whole noncanonical generation
              -> settle its publication as audit evidence
              -> bounded ephemeral corrective context
              -> semantic generation #2
          shared correction already used
              -> explicit terminal model-generation failure
```

Because the budget is shared, `malformed -> corrective -> degeneration ->
another corrective` is not representable, and neither is the reverse: the
second anomaly, whatever its class, finds the budget spent. A third semantic
generation for the same logical step cannot be reached through these
conditions in any order. Per-class budgets would have permitted exactly that,
which is why `MalformedProposalRecovery` was generalized into
`SemanticGenerationRecovery` rather than gaining a sibling flag.

The budget is keyed on the error class, and no other recovery path accepts
those classes. It therefore neither resets nor is reset by the transient
budget, the overflow budget, or anything on the Tool side: the bounds compose
additively, never multiplicatively. A transient retry between two semantic
anomalies does not restore the spent corrective generation.

The corrective generation is realized by ordinary actual requests of the same
logical step. Each replays the frozen state through the same stage/finalize,
cancellation-vs-start arbitration, durable start, and adapter frontier as
every other request, so cancellation observable before one begins wins over
the remaining budget and no further provider request starts.

##### Semantic generation is not actual request

This is the distinction the whole mechanism rests on:

```text
semantic generation   one attempt to produce an acceptable model output
actual request        one attempt to realize a frozen semantic state
```

An actual request can fail before producing any generation at all. Transient
transport recovery and context-overflow recovery therefore produce further
actual requests *of the same semantic generation*, and they consume the
transient and overflow budgets, never the semantic one:

```text
generation #1 -> degeneration -> shared correction consumed
generation #2, request A -> transient transport failure
generation #2, request B -> succeeds          (still two semantic generations)
```

##### The lifetime of the corrective hint

The hint is bounded, provider-independent, noncanonical request-only context.
Its instruction is chosen by the anomaly class — regenerate a structurally
valid tool call, answer once without repeating, finish within the budget — and
it carries the bounded reason recorded with the discarded generation. It never
carries the discarded output itself: a repetition loop quoted back to the
model is a few-shot example of the exact failure, and a truncated answer
replayed as context is the same mistake in another form.

Both reasons are bounded at their construction boundary and not by this loop:
a malformed-proposal diagnostic by the model layer
(`MAX_MALFORMED_TOOL_PROPOSAL_MESSAGE_BYTES`), and a generation-safety
diagnostic structurally, because it is rendered from a typed all-numeric fact
that cannot contain provider output at all.

Its owner is the **corrective generation**, not any one request:

```text
created   when a semantic anomaly is observed and the step's budget still
          allows a corrective generation
carried   by EVERY actual request that tries to realize that corrective
          generation — the first one, a transient/rate-limit/timeout retry
          of it, a post-compaction retry of it
cleared   when that corrective generation reaches a canonical model outcome
discarded with the rest of the step's recovery state at the next logical
          model step boundary
```

A hint consumed at request construction would vanish on the first transport
failure, and the retry would ask the model to regenerate the step without
saying why the previous answer was discarded. Request construction only
*borrows* the hint.

The hint, together with any Workflow output feedback, is sent as one
`RequestOnlyModelContext::RuntimeFeedback` user turn after canonical history
and staged context. It never changes the Effective System Prompt: tools,
system prompt, and history stay a byte-identical prefix of the rejected
request, so the provider prompt cache survives and the Trace shows no system
prompt change.

##### Canonical history is not durable request audit

These are different surfaces and the corrective hint sits in exactly one of
them:

```text
Message Ledger canonical history   ->  NEVER contains the corrective hint
later logical model steps          ->  NEVER contain the corrective hint
RequestSnapshot / request audit    ->  DOES contain it, for every actual
                                       request that actually sent it
```

Request Snapshots freeze the exact request-time input messages, so an actual
request that carried the corrective hint reconstructs historically with its
request-only tail, byte for byte. That is correct and deliberate: audit evidence must
reproduce the request that was really sent, and hiding the hint would make
historical reconstruction a lie. It does not make the hint conversation
history — no Assistant or User message contains it, and no later model step
sees it as context.

##### The commit boundary is unchanged, and it is the point

A rejected generation may already have streamed deltas that an observer or the
TUI displayed. That is transient publication, not history:

```text
transient publication / Runtime Client projection   !=   canonical history
```

The invariant this issue enforces is one sentence:

> A physical model generation that violates a hard liveness/budget contract or
> deterministically degenerates must not cross the canonical assistant commit
> boundary. A logical model step has at most one semantic corrective
> regeneration in total.

Mechanically, a semantic anomaly terminates the stream as a `StreamTerminal::
Failed`, so the loop takes the failure path and never reaches `complete_turn`.
`commit_assistant_message` runs only after a successful `Completed` terminal
and successful preflight, and a provider `Length` terminal is reclassified as
a failure *before* it can reach that path. The failed `ModelInvocation` is
dropped whole — assembler, provisional Assistant identity, provisional
content, provider continuation state — before another request starts, so there
is no rejected Assistant message, no orphan canonical `ToolCall`, no
`ToolResult` for an unaccepted call, and no replay-poisoning state. The failed
request's partial deltas settle into the Publication Audit and the bounded
typed diagnostic survives as `ModelRequestFailed` in the Event Journal:
execution fact, not conversation history.

Tool schema rejection is deliberately outside this mechanism. A structurally
valid canonical `ToolCall` whose JSON violates a declared Tool schema has
already crossed acceptance: it is preflighted, rejected, and settled as a
failed `ToolResult` on the ordinary Tool path, and it consumes none of this
budget.

##### Cancellation and generation rejection have one terminal winner

The rejected generation is durably settled — one `ModelRequestFailed`, one
settled publication — before the loop decides whether a corrective generation
is authorized, and that decision begins by observing cancellation. Every
corrective request additionally passes the ordinary cancellation-vs-start
arbitration. So cancellation observable at or before the recovery decision
wins and no further provider request starts, while a corrective generation
that has already started settles through the ordinary path. Neither path can
commit the rejected generation, and neither can start an unauthorized
corrective generation. The regression proves the interleaving with an explicit
park at that exact cut rather than making it statistically likely.

The Conversation Runtime owns the current `ModelTimeoutPolicy` and the shared
`MonotonicClock`. Attempt admission freezes the policy and passes the same
clock authority to both sibling consumers. `AgentExecution` and the
context-plane `ModelBackedSummarizer` are constructed from those explicit
admitted values: `ContextRuntime` contains the summarizer it needs, but it is
not the owner of generic Agent Loop execution policy or the shared clock. No
production-capable `AgentExecution` or `ContextRuntime` constructor invents a
second clock or a fallback timeout policy.

Every failed request settles its publication stream before another request can
start. Partial text, reasoning, refusal, usage, and proposed tool calls remain
durable audit evidence, but are noncanonical and have no Tool Plane authority.
Only the successfully completed request can commit the canonical Assistant.
`ModelRequestFailed.usage` retains the latest trustworthy cumulative usage
snapshot observed before that exact request failed; absent evidence remains
`None`.

### One-shot unresolved-output carryover (Issue #137)

Publication Audit remains the only body authority. When the logical step is
terminally unresolved, the loop first settles publication evidence and then
uses the shared keyed selector with the last durably started `RequestIdentity`.
The selector derives request, provisional-message, and publication-stream
identities for `N, N-1, ..., 0`, choosing at most one meaningful
`Incomplete`/`Unaccepted` audit. An empty latest generation falls back to the
next ordinal; retry generations are never concatenated. An internal retry that
eventually commits the canonical Assistant produces no pending carryover.

The selected `PublicationStreamId` is the only pending durable state. Live
settlement and recovery pass the same selected source into one terminal
transaction that commits the attempt terminal and replaces/clears the pending
pointer together. Recovery repeats that exact selection from the durable last
request snapshot, so a crash before the transaction and a second recovery form
valid, equivalent prefixes.

The first successfully started eligible primary step consumes the pointer in
the model-start transaction. The snapshot freezes the exact bounded
request-only rendering and insertion anchor before that commit: immediately
before the first canonical message of FreshInbound, or after the existing
canonical projection and before newly staged context for a continuation with
no FreshInbound. Cancellation before start preserves the pointer. Transient
retries reuse the frozen carryover and never reread live pending/audit state;
overflow can only degrade it full → reduced → metadata-only → omitted.

### Runtime-owned provider request deadlines (Issue #135)

Every runtime-owned provider request has one finite, frozen
`ModelTimeoutPolicy`. The policy is execution state, not model input: it is
configured at the local/runtime composition boundary, copied when the actual
request is admitted, and absent from `ModelRequest`, `RequestSnapshot`,
canonical history, provider continuation state, and historical reconstruction.
The same policy shape and event semantics serve the primary provider path and
the provider-backed context summarizer.

The shared request-local state machine in `src/model/deadline.rs` is:

```text
AwaitingGeneration --first generation-progress event--> Streaming
AwaitingGeneration ------------------------------------> Timeout
Streaming ---------no generation/liveness progress---> Timeout
AwaitingGeneration or Streaming --Completed/Failed---> Terminal
```

`ModelAdapter::stream` has one provider-independent output contract:
`ModelStreamItem::Event(ModelEvent)` for canonical output and
`ModelStreamItem::Progress(ModelStreamProgress)` for ephemeral provider-derived
execution progress. `Started` is lifecycle-only and does not reset
response-start. Generation progress is every canonical text/reasoning/refusal/
tool-call event plus explicit `Progress(Generation)`. `UsageUpdate` and
`ContinuationState` retain their liveness meaning, and adapters may report
explicit `Progress(Liveness)` for a protocol event whose semantics genuinely
prove the opened stream is alive. Early liveness leaves response-start
unchanged; generation enters streaming; generation or liveness after that
resets stream-idle. Terminal events transfer deadline ownership away.
Progress is consumed only as execution state: it never enters the assembler,
publication, canonical history, Event Journal, request snapshot, or provider
continuation. Publication flushes, durable frame commits, projection, status
work, context work, and retry backoff are never provider progress.

The primary loop uses one explicitly biased four-way wait for every provider
pull, including an empty publication buffer:

```text
provider stream item > attempt cancellation > publication flush > request timeout
```

Thus either a canonical event or explicit progress wins a simultaneous cut, cancellation retains its
`AgentCancellation` provenance and wins before timeout, and a committed-for-
release publication frame flushes before a timeout at the same cut. A flush
never resets stream-idle. When the timeout branch wins, the loop drops only
the request-local adapter stream, normalizes `ModelErrorKind::Timeout`,
settles exactly one `ModelRequestFailed` with the latest trustworthy usage,
settles partial publication through the existing noncanonical path, and sends
the error through the Issue #134 retry disposition/budget. It never signals or
mutates `AgentCancellation`.

The branch takes both the instant it waits on and the phase it reports from
one place, `ModelRequestDeadline::pending`, which yields a `(phase, instant)`
pair only while a deadline exists. That is what makes an impossible expiry
unrepresentable: a terminated request owns no deadline, so it offers nothing
to wait on *and* no phase to report, and there is no default to fall back to.
`ModelError::timeout` accepts only such a phase.

A timeout is **transport liveness, not generation safety**. It carries a typed
`timeout_phase` and no generation detail, it keeps the transient disposition
and the Issue #134 request-retry budget, and it never touches the semantic
corrective-generation budget below. A generation defect is the mirror image:
a typed generation detail, no timeout phase, disposition `Never`, and the
shared semantic budget. Neither is inferred from a message.

The summarizer uses the same deadline state machine and runtime monotonic clock,
but maps a timeout through its existing summary/context failure boundary and
does not enter generic model retry. Both primary and summary deadlines use the
runtime-owned shared `MonotonicClock`; `RuntimeClock` remains the wall-clock
authority. A policy rejected at `ConversationRuntime::new` cannot reach
attempt admission, and timeout policy is absent from all historical request
reconstruction.

Execution semantics are explicit: an `ExecutionStateMachine`
(`Idle → RunningModel → WaitingForTool → RunningModel → Completed`, with
failure and cancellation settling from any active state) enforces that
tools run only after the model requested them and that the model continues
only after the requested tool calls completed. The machine is the
settlement authority: it settles (`complete()` for success, `fail()` for
failure and cancellation) immediately before the single attempt terminal
`RuntimeEvent` is emitted, so the terminal event and the terminal
execution state always represent the same settlement boundary.

## 2. What provider adapters own

Adapters own provider protocol translation only: one canonical `ModelRequest`
in, one provider-independent `ModelStreamItem` stream out. They classify
swallowed provider activity as ephemeral `Generation`, `Liveness`, or neither,
and keep provider-specific buffering and identity state inside the adapter.
They never execute tools, decide attempt outcomes, or emit `RuntimeEvent`
values. Provider SDK and wire types terminate inside the adapter modules. The
loop never branches on a provider protocol.

Adapters own provider-native generation controls where an API exposes them —
a model's declared Model Profiles carry the exact `requestParams` an
adapter maps to its own reasoning API, and the resolved `max_output_tokens`
becomes whichever max-token field the protocol spells. They do **not** own
generation budgets, degeneration detection, or any recovery decision: those
are provider-independent and live above the adapter boundary, so runtime
correctness never depends on a backend honoring a native limit.

The runtime's own safety bounds are decided one layer higher still, by
`ResolvedModelInvocation::generation_safety_policy`, which resolves a
`GenerationSafetyPolicy` for the attempt. Total output and reasoning are
independent dimensions of that policy — `max total output != max reasoning`
means two separately resolvable bounds, not one scaled from the other — and
the enforcing `GenerationGuard` knows only the resolved answer. The current
values come from a documented runtime *fallback* policy; its reasoning share
is a default of the resolution layer, not a model-independent invariant.

Adapters also own the **ToolCall acceptance boundary** and every piece of
provider-specific evidence that a tool proposal is malformed — a provider that
declares its own call malformed, a stream that never delivered an identity, or
reserved in-band tool markup leaking into ordinary output under a model that
declares such a dialect. All of it is translated into exactly one
provider-independent outcome, `ModelErrorKind::MalformedToolProposal`, carrying
a bounded typed provenance. Argument text that is not one JSON object and an
undeclared tool name are not in that class: the adapter accepts such a call
with the `{}` placeholder and `arguments_error`, or with `UNDECLARED_TOOL_ID`,
and preflight settles it in band. The Agent Loop reacts to that class and never to the evidence, so
no provider protocol token appears above the adapter.

## 3. What tools own

The M5 tool plane replaces the provisional M3 `Tool` trait with the
canonical boundary in `src/tools/executor.rs`:

- The validating [`ToolRegistry`] pairs one canonical `ToolDefinition` with
  one `Arc<dyn ToolExecutor>`; an executor object does not own its
  definition, so one implementation may serve many registrations. Native Tools
  and ordinary Tools published by MCP and Managed Python sources all enter
  through this same boundary; their materialization owners remain distinct.
- A `ToolExecutor` executes an already-resolved, already-validated
  `ToolInvocation` (call id, tool id, model-facing name, resolved
  foreground/background mode, and the stripped business arguments) inside a
  `ToolExecutionContext` that carries conversation identity, an
  `ExecutionCancellation` view, the workspace boundary, the progress
  reporter, the artifact store, the Client output publisher, and the explicit
  authorized environment. A transferred Job keeps its own live output.
- `ExecutionCancellation` observes the runtime `CancellationSignal` and
  provides a **live read of the owning authority's absorbing first-winner
  cause** — not a start-time copy of it. A foreground execution views its
  attempt's `AgentCancellation`; a background execution views its
  conversation background registry record. `child_signal()` derives a
  subordinate signal: owner cancellation reaches the child, but a child
  cancellation cannot reach the owner or enter its start gate. Each owned
  execution has exactly one cause store, and the first owner cancellation
  request that wins owns it: a later request delivers the signal but can
  never relabel the winner. An executor that started before any cancellation
  existed therefore reports the cause that actually won the race —
  `RuntimeShutdown` when runtime drain won, `UserRequested` when the user won
  first — when it normalizes its own cancelled result.
- The loop preflights every model-issued call **before** the Assistant
  tool-call message is committed: registry identity resolution,
  execution-policy resolution, reserved-metadata extraction, and business
  argument validation against the canonical JSON Schema. An impossible
  identity mismatch or an unregistered tool is a runtime/model-stream
  contract failure and the Assistant message is never committed; a business
  schema violation is a normal failed result slot and the executor never
  runs.
- Executors report physical outcomes. The owning runtime scheduler or
  registry owns canonical cancellation settlement: it may normalize the
  cancellation reason when its cancellation authority wins and always
  canonicalizes the cancellation phase from its authoritative start frontier.
  The resulting `ToolExecutionResult` in the `ToolMessageBlock` is the final
  provider-independent authority; it is not a promise that the executor's
  returned status was copied verbatim.

A failing tool is a normal outcome: the failed `ToolExecutionResult` is
passed back to the model, which decides the next action. Cancellable native
foreground work observes `ExecutionCancellation`, derives a child signal for
its subordinate operation, and physically settles (for example Bash
terminates its owned process group); the loop never drops a pending tool
future and leaves external work running.

The loop does not branch on `ToolOrigin`: MCP transport ownership (managed
Python package preparation and server launch included) and native process
details terminate behind the
executor/subsystem boundary. Background dispatch clones the exact executor
before ownership transfer, so later capability revisions cannot redirect an
old execution to a current registry.

## 4. Continuation

Continuation is canonical conversation state: the loop retains the immutable
Message Ledger plus the current Conversation Surface and appends each
completed Assistant message and tool result. The next model request carries the opaque
`ProviderContinuationState` boundary state reported by the previous turn
(the state of the greatest-block-index reasoning block, propagated
verbatim). Protocols without reconstructable state simply carry `None` —
nothing is fabricated, and a model that cannot continue without state
fails explicitly.

Every actual model request freezes the active typed historical checkpoint,
eligible Tail strictly after its base through the pre-start cut, core-owned
Fresh Inbound/Context/carryover, exact semantic media transformations, invocation
and Effective System Prompt in a RequestSnapshot. Ordinary retries reuse the
latest immutable semantic generation input. Authorized correction or compaction
advances that version; later transient retries cannot revert it.

Successful default Summary compaction clears the active primary continuation
unconditionally and compiles the complete new history projection. Continuation
otherwise refers only to actual accepted Assistant output of the previous
request. Canonical execution facts and historical projection content remain
independent authorities.
Issue #61 extracted the enclosing `ConversationRuntime` coordinator from the
Runtime Client boundary (see `docs/architecture.md`); the loop itself is
unchanged by the extraction.

## 4.1 Fresh inbound lifecycle

Fresh inbound identity is explicit execution state, never inferred from
message role or history shape, and the first-turn execution mode is an
explicit trigger, never an `Option` used as a status switch:

```rust
pub enum InitialTurnTrigger {
    FreshInbound(FreshInboundTurn),
    Continuation,
}
```

`AgentExecutionRequest` carries exactly one `initial_turn_trigger`:

- `FreshInbound(fresh)`: the model has not yet observed the referenced
  inbound turn. Validation against canonical history is mandatory (including
  strictly increasing canonical order — the runtime never sorts or
  reinterprets caller-supplied order), fresh-inbound compaction protection
  applies, and the turn offers the optional FreshInbound Agent Status
  opportunity. The trigger stays pending until one successful model
  invocation observes it: a provider `ContextWindowExceeded` overflow does
  not consume it, while a successful `ToolCalls` response does.
- `Continuation`: there is intentionally no new inbound user turn for the
  first model invocation, so FreshInbound is absent. A continuation after a
  settled tool batch may carry the independent attempt-local PostToolBatch
  opportunity; it still uses the model step the loop already needed and does
  not constitute a status-created turn. This is the explicit expression of a
  pure continuation, never a configuration switch for disabling status on
  inbound messages.

Agent Status contributes on demand inside Context Assembly. Time is opt-in.
Background and Code Mode follow their available work and directory changes.
The Todo module follows the admitted Todo group, and it reads the bounded read-only
presentation the conversation's own task list derives. It produces no status
message or structured status observation when Todo is not composed, when its
committed list is non-actionable, or when its semantic reminder is suppressed.

The first successfully completed model invocation consumes the fresh
trigger (including a successful `ToolCalls` response: the model has already
observed the turn). A safe-boundary mailbox drain appends the whole batch to
canonical history and establishes one new `FreshInboundTurn` from the
drained ids in sequence order. After all sibling tools settle, the one
canonical ToolResult batch commit marks `PostToolBatch` in attempt memory.
Logical-step preparation passes both opportunity members to every registered
contributor once. One `AcceptedContext` freezes the complete admitted subset,
including content, provenance, typed presentation, anchors, and receipts. Neither marker creates a request nor is it reconstructed during
recovery. A `ContextWindowExceeded` overflow does not consume the fresh
trigger and the retry reuses the already accepted status generation; it does
not resample, reinvoke contributors, or append duplicate context. A
process death after the marker follows the existing external-side-effect
recovery contract: the settled `ToolResult` does not erase
`ToolExecutionStarted`, so the dead attempt is terminalized with
`PendingInboundOnly` and no replacement model step is created. The marker is
attempt-local and no recovery path reconstructs it. A foreground-tool-only
continuation with no new drain and no settled batch
carries no Agent Status. Time, Background, Todo, and Code Mode are compile-time-owned
modules: each captures once into a finite immutable snapshot and evaluates
only that snapshot. Todo's snapshot is the presentation its owner supplied, so
Agent Status holds no Todo state, drives no Todo recovery, derives no Todo
fingerprint of its own, and can never fabricate a Todo section for a
composition that has no Todo extension. Optional section acquisition/evaluation failures are attempt-scoped quarantine
events; invalid payloads and persistence failures propagate. The small section
contract owns capture/evaluation without a central per-module behavior switch.
See [native contribution lifecycle](native-context-contributions.md).

### Code Mode directory

The first committed request fixes the Code Mode section of the system prompt.
Its directory lists namespace summaries, pending connections and ungrouped
script-only names. It reserves space for a discovery hint within 8,192 UTF-8
bytes. Use `api()` for current availability and named discovery for signatures.
A directory entry grants no permission to execute a tool.

At FreshInbound or PostToolBatch, Agent Status compares the admitted directory
with the last view communicated to the model. It sends whole changes in the
space left after Time, Background and Todo. The request-start transaction
records only the admitted changes. Rejected preparations and failed writes
leave the previous view intact. A retry reuses the committed contribution.

Both views belong to the conversation. Reopening restores them. Compaction
commits a new baseline with its checkpoint, excludes old edits from the summary
and supersedes retained edits while preserving other status sections. A failed
replacement keeps the old baseline. The same request-start transaction and
compaction checkpoint store the ordered Direct definitions and mode.

Within a mode, subsequent requests retain the committed order, intersected
with current authorization. Incompatible schemas replace their previous
slots. Newly admitted Direct tools wait for successful compaction or a new
Session. Hybrid exposes their script routes immediately. Skill reader guidance
uses the visible declarations. An explicit mode change can rebuild the list.
Stored schemas never authorize execution.

## 4.2 Context Assembly and model-turn start

The Agent Loop is the coordination owner. It creates one finite immutable
`ContributorInputSnapshot`, samples native observations, invokes the one
`ContextAssembly` contract, awaits every bounded contributor future, and
receives transient typed proposals. The assembly layer assigns trusted
provenance, finite semantic lanes, stable extension ordering, and
`ContextGeneration`; contributors cannot allocate canonical IDs or mutate
the conversation.

Assembly output is then **staged**, not committed:
`AgentExecution::stage_context` validates the proposals against a scratch
conversation state (no durable effect), and `prepare_model_turn` derives
the frozen `RequestSnapshot` and provider-neutral `ModelRequest` from the
staged surface. Cancellation observed anywhere up to this point settles
the attempt with nothing committed.

The one cancellation-vs-start linearization point of every model turn is
`AgentCancellation::arbitrate_model_turn_start`: the attempt's start gate
is held across the cancellation check and the fused durable start commit,
so exactly one of cancellation and the start commit can linearize first
(Issue #12, M9b):

```text
transient proposals
    ↓
stage_context: validate in scratch state, prepare canonical commits
    ↓ (no durable effect)
prepare_model_turn: freeze RequestSnapshot + ModelRequest
    ↓
┌─ start gate held ─────────────────────────────────────────────┐
│ cancellation check                                            │
│     ↓ not cancelled                                           │
│ ConversationStore::commit_model_turn_start — ONE transaction: │
│   canonical request-scoped User context + RequestSnapshot    │
│   (including the frozen Effective System Prompt) +           │
│   ModelRequestStarted + sequence binding                      │
└───────────────────────────────────────────────────────────────┘
    ↓
independent durable reconstruction/equality verification
    ↓ prepared-request equality is guaranteed by the construction contract;
      any durable read/reconstruction failure aborts before provider dispatch
invoke adapter
```

Cancellation before the arbitration commits nothing: no request-scoped
context, no Surface advancement, no snapshot, no start fact, and no
provider request. A start-commit durability failure rolls the whole
transaction back — no half-committed context — and settles the attempt as
the honest durable-store failure. Once the start commit linearizes first,
the request is durably started: a later cancellation is necessarily
post-start, settles the started request, and can never be reclassified as
never-started. The provider is invoked only after the start commit
succeeded, but a committed start fact does **not** prove the provider
received and executed the request: after the commit the loop still performs
independent durable reconstruction/equality verification before adapter
invocation, and a process can crash anywhere between the durable commit and
provider dispatch. The durable contract is therefore:

- no `ModelRequestStarted` ⇒ rustX proves the provider invocation could
  not have crossed the request-start boundary;
- `ModelRequestStarted` ⇒ rustX crossed the durable no-resend /
  external-start boundary; provider execution may or may not have actually
  occurred, so recovery must never silently resend it.

If cancellation becomes observable while a contributor future is pending,
the future is allowed to settle its bounded transient result; the
arbitration then decides the race. The same rule covers a pending
`PreStepPolicy` evaluation: the evaluation settles, and the arbitration
still decides.

`RequestSnapshot` stores the effective invocation/configuration, reasoning
values, tool definitions, capability revision, rendered Effective System
Prompt, continuation state, context generation, request identity, and the
exact `SurfaceRevision`. `RequestSnapshot::reconstruct` hydrates only that
historical revision plus the frozen values. The loop compares the actual
provider-neutral `ModelRequest` with the reconstructed value before calling
an adapter. It never reads current configuration, Skill discovery, live
contributors, package contents, filesystem state, or current runtime status.

Every actual primary request is durably started before provider dispatch:
`ConversationStore::commit_model_turn_start` commits the canonical
request-scoped User context, the immutable snapshot containing the exact
frozen Effective System Prompt, and the exact `ModelRequestStarted` fact in
one transaction. Transient accepted system sections are not independently
persisted. `RequestHistory` (`src/runtime/request_history.rs`) is
a durable read handle, never a retained snapshot vector or client
projection state. Historical reconstruction loads one snapshot, its exact
Surface revision, and keyed Ledger bodies on demand.
Historical listing is a bounded, fallible, cursor-paged read; no current model
settings, contributors, Skills, clock, or status fill historical gaps, and
runtime bootstrap never enumerates the full snapshot history.

`AgentExecution` applies the same ownership rule to the Event Journal. It
retains only active state needed to continue the current turn, not every
committed `RuntimeEvent`. A successful event append is followed by live
observer publication, if attached, and the event body is then dropped. The
settlement handoff contains current `ConversationState`, outcome, terminal
state, and durability status; historical events are read from the durable
store with `read_events` pages.

The loop's `observe_event`/`observe_committed`/`observe_status` facts are
published as runtime-owned `ConversationObservation`s
(`src/runtime/observation.rs`) into one leaf queue. That stream is folded
**exactly once**, by the Runtime Client projection; the runtime keeps no
mirrored attempt/status/compaction read model. It does not need one: a
model-turn-start commit returns a typed receipt whose fresh transition lists
`ModelRequestStarted` and any `ContextContributionEmitted` facts in durable order;
the loop publishes those committed facts through `observe_event` in that same
order. An idempotent start verification returns the historical receipt but
does not republish it. A Runtime Client host binds before the conversation
runtime is activated
(Issue #61), the inactive phase admits no semantic mutation at all
(mailbox, `model_set`, `shutdown`, background dispatch commit, and
runtime-owned capability commit are all refused typed), and an inactive
runtime therefore publishes nothing, so an installed
consumer observes every observation the runtime ever emits. When no host
is bound, the queue simply has no consumer and the loop runs identically.

## 4.3 Typed lifecycle interception (Issue #56)

Issue #56 adds exactly two phase-specific typed seams. They live on one
**required** immutable per-attempt value, `AttemptLifecycle`
(`src/agent/lifecycle.rs`), passed to `AgentExecution::new`.
`AttemptLifecycle::inert()` is the identity configuration: the policy always
enters and no observers are registered, so no deferred context is produced.
The native admission and observer seams retain their existing ordering. Root Conversations also dispatch configured lifecycle hooks at their durable decision boundaries.

The pre-step phase has exactly **one** owner per attempt rather than a chain.
A chain would require a second deterministic ordering model purely to sequence
hook implementations, on top of the Issue #55 contributor lane/identity order,
and no consumer needs several independent admission decisions. Composition,
when a consumer eventually needs it, belongs inside that consumer's own
implementation.

The tool-result phase differs, because its output is *context*, and context
already has a rustX-owned identity ordering. Observers are **bound** to a
`DeferredContextProducer` — one per semantic owner, a duplicate binding is
rejected — so a native runtime owner and one or more certified extensions can
each own deferred context about the same settled call without speaking for
one another, short-circuiting one another, or replacing one another's result.
The deferred ordering key is
`(canonical ToolCall batch position, producer identity, proposal FIFO)`: no
priority number, no registration-order term, and no new ordering model.

### Lifecycle timing is not semantic ownership

This split is the load-bearing rule of the phase:

| Timing question | Answer | Owner |
|---|---|---|
| *When* does a proposal become eligible? | after the owning tool batch settles, at the next primary step | Agent Loop |
| *Who* owns the fact it states? | the identity the producing observer was registered under | Context Assembly |

The Agent Loop stamps each staged proposal with its observer's **bound**
producer — never with anything the observer returned — and Context Assembly
resolves that reference to an authoritative registration before deriving the
lane, the `UserSource`, and the `ContextKind`, through the same table it
applies to that owner's request-time proposals. There is no rule turning
post-tool proposals into native runtime context. A certified extension (Issue
#58) producing deferred post-tool context keeps its extension identity, its
extension provenance, and its own lane, and remains ordered deterministically
against every other producer.

### Binding is not admission

The lifecycle seam can *bind behavior* to a semantic owner. It can never
*establish* one:

```text
ContextAssembly::register_extension   = semantic identity, provenance,
                                        and attestation authority

AttemptLifecycle::with_extension_     = behavior binding for an
  tool_result_observer                  already-authorized owner
```

`AttemptLifecycle` exposes exactly two binders —
`with_native_tool_result_observer` and `with_extension_tool_result_observer`.
There is deliberately no public generic binder over an arbitrary contributor
identity, because that would read like a second registry. The extension binder
takes only a logical key, which any caller can construct and which proves
nothing on its own.

At assembly time each deferred producer is resolved:

- `Native { identity }` → the same frozen native registration used at request
  time; the built-in runtime observation owner is registered by composition;
- `CertifiedExtension { identity }` → the matching extension registered with
  the attempt's `ContextAssembly`, using **that registration's own**
  `ContributorGeneration` and attestation.

An unregistered key fails the whole assembly with
`ContextAssemblyError::UnregisteredContributor` before admission: no lane, no
`UserSource::Extension`, no synthesized generation, and no partially admitted
batch. A certified extension that only ever produces deferred context still
resolves to its authoritative generation without contributing anything at
request time.

### PreStepPolicy

```text
Context Assembly
    ↓ final immutable AcceptedContext (deferred + native + extension)
PreStepPolicy::evaluate      →  Enter | Reject { reason }
    ↓
staging (scratch validation — no durable effect)
    ↓
cancellation-vs-start arbitration     ← the one linearization point
    ↓ (start gate held across check + commit)
commit_model_turn_start → canonical User context + Surface + RequestSnapshot
                          (frozen Effective System Prompt)
                          + ModelRequestStarted, in one transaction
    ↓
invoke adapter
```

The policy observes `PreStepBatch`: attempt/conversation identity, the turn
number, the pre-staging `SurfaceRevision`, and an immutable borrow of the
validated `AcceptedContext`. It returns `Enter` or `Reject { reason }` and
nothing else — it cannot rewrite, extend, or replace the batch, because a
policy that could synthesize a replacement batch would be a second context
authority.

There is exactly **one** model-turn start path. Every request-time contribution
— native Agent Status, native Skill system guidance, certified-extension
context, and deferred context from any producer — converges on the same
assembly, staging, and arbitration before the same fused start commit. No
contributor and no observer has a private commit path; Skill guidance does not
create a separate durable commit.

A `Reject` settles the attempt as
`AttemptFailed(Runtime(PreStepRejected { reason }))`, and a policy failure as
`AttemptFailed(Runtime(PreStepPolicyFailed { message }))`. Both happen
strictly before the start arbitration, and staging has no durable effect,
so a rejection proves: no proposed dynamic context committed, no Surface
revision caused by those proposals, no `RequestSnapshot`, and no provider
request.

The policy owns no cancellation. If cancellation becomes observable while a
bounded evaluation is pending, the evaluation settles and the loop's own
start arbitration still decides — exactly the settlement rule Issue #55
defines for a pending `ContextContributor` future. The policy cannot
convert cancellation into success, restart the turn, trigger a provider
retry, or force continuation.

Every recovery request reuses the accepted Context Assembly generation and
never re-enters assembly, so the policy is evaluated exactly once per logical
primary step. The request itself passes through the same start arbitration with
an empty staged context. Context-overflow recovery additionally performs an
independent durable compaction commit whose candidates are evaluated through
the same `TokenEstimator` over the exact hypothetical post-compaction request
— the retained Surface plus the staged (not yet committed) request-scoped
context overlay (`CompactionConstraints::staged_request_context`) plus the
Effective System Prompt plus tools — never as a scalar token reservation.

### ToolResultObserver

```text
Assistant(ToolCall A, ToolCall B) committed
    ↓ authorize per call; concurrent start when Allow (Issue #544)
every CallSlot settled (including cancellation fill)
    ↓
commit ToolResult A, then ToolResult B          ← structural settlement point
    ↓
cancellation checkpoint  ← before each observer, and again once it settles
    ↓
ToolResultObserver pass, in (canonical ToolCall order, producer order)
    ↓ bounded UserMessageProposal values
    ↓ validate count + content — the transaction boundary
    ↓ stamp the observer's bound producer reference
Agent-Loop-owned deferred buffer
    ↓ next primary step
Context Assembly → resolve producer → PreStepPolicy → admission
    ↓
canonical User context
```

Foreground progress reported while a batch executes is transient
current-execution state: each active call retains a bounded number of
normalized progress observations
(`MAX_PROGRESS_EVENTS_PER_FOREGROUND_CALL`, earliest prefix plus latest),
and only the retained observations become durable `ToolExecutionProgress`
Event Journal facts at batch commit, in canonical model-call order before
their completion event. Coalesced observations never cross the durable
commit point.

Independently of that durable commit, each reported observation also
crosses a live, never-durable seam (Issue #178):
`AgentExecutionObserver::observe_tool_progress` fires while the tool still
executes and reaches runtime observers as
`ConversationObservation::ToolProgress`, latest-value coalesced per tool
call. It never enters the Event Journal. The live Runtime Client projection
folds it directly into the running foreground slot and publishes the
existing `ToolExecutionProgress` projection event; that event and snapshot
state are disposable and disappear with the live projection. The client
therefore sees current progress before settlement, while a durable bootstrap
after process death reconstructs only the progress facts committed at batch
settlement.

The observer receives `ToolResultObservation`, a borrow of already-canonical
facts: attempt/conversation identity, the turn, the canonical
`batch_position`, the canonical `ToolCallId`, the registry-resolved `ToolId`,
the typed `ToolOrigin`, the finalized `ToolExecutionResult` exactly as
committed, and the immutable `ObservedToolInvocation`.

#### Immutable invocation facts

`ObservedToolInvocation` carries the registry-resolved `ToolId`, the typed
`ToolOrigin`, the resolved `ToolInvocationMode`, and the **validated business
arguments** of the call — the stripped value preflight checked against the
canonical schema, with the reserved `__rustx_*` invocation metadata already
removed and no raw provider payload exposed.

The arguments are required because a result alone under-determines the fact it
describes: the native Read capability returns file *content*, and the *path*
exists only in the invocation. Without it a consumer would have to re-read
canonical history, parse Assistant messages, or maintain a duplicate
invocation index — three ways of creating a second, drifting authority for a
fact the loop already owns.

The whole value is `None` when preflight rejected the call before invocation
resolution: no invocation was ever validated, so none is exposed. `ToolId` and
`ToolOrigin` remain on the observation, so a consumer can still name the
capability that was refused.

Read-only is structural: the observation is a borrow held after the result is
already canonical, with no interior mutability and no execution handle. An
observer cannot re-run, rewrite, or replay the invocation.

The model-facing tool **name** is deliberately not part of the observation.
Capability recognition uses `ToolId` + `ToolOrigin` only, so an MCP tool (a
managed Python package's tool
included) whose public name happens to be `read` can never be mistaken for the
native rustX Read capability (`tool-read`, `ToolOrigin::Builtin`). Making the
name unavailable turns that discipline into a structural property rather than
advice. Both `PreflightOutcome` variants carry the registry-resolved `ToolId`
and `ToolOrigin`, taken from the same resolved `ToolDefinition`, so no second
stored identity can disagree with the registry.

A `ToolInvocationMode::Background` invocation reports an **accepted background
dispatch**, not the completion of the detached work. An observer must not
infer an external side effect from it.

#### What an observer returns

Zero or more bounded `UserMessageProposal` values and nothing else —
*content*, never *semantics*. It cannot choose a `UserSource`, a
`ContextKind`, a lane, or a contributor identity; those follow from resolving
its bound producer. It cannot mutate the finalized result, reject or undo it,
create a second `ToolMessage`, dispatch another tool, start a model request,
own cancellation, change the terminal outcome, or touch the Ledger/Surface.

The return type is deliberately **not** the full `ContextProposal` vocabulary.
A settled tool batch is a conversational fact, and the only concrete
requirement — including Issue #58's `PostToolUse additionalContext` — is
deferred conversational context. So this seam cannot contribute to the
Effective System Prompt of the following turn; system sections stay owned by
the request-time `ContextContributor` path. The restriction is a type, not a
runtime check: a deferred system section is unrepresentable.

#### The transaction boundary

Every observer return value is validated **before** anything is staged:

1. the proposal count against the established `MAX_PROPOSALS_PER_CONTRIBUTOR`
   bound — the deferred path reuses the context proposal limit rather than
   inventing a second constant;
2. the running total against `MAX_DEFERRED_CONTEXT_PROPOSALS`, counting what
   the attempt already staged;
3. every proposal body against the same bounded content contract Context
   Assembly applies.

So an observer can never append an unbounded proposal set to the attempt
buffer and have it rejected one step later in assembly. A violation settles
the attempt as `AttemptFailed(Runtime(DeferredContextRejected { message }))`.

The pass is one transaction. Any failure — a failing observer, a bound
violation, invalid content, or observable cancellation — discards every
proposal of the pass *and* clears the attempt's deferred buffer, so no partial
deferred state survives.

#### Cancellation precedence

Cancellation ownership stays entirely with the Agent Loop; an observer gets no
cancellation handle. The rule around every observation is:

```text
cancellation check          ← an observer never starts after this
await observer
cancellation check          ← wins over the observer's Ok *and* its Err
consume result, validate, stage
```

An observation already in flight is allowed to settle — it is never dropped
mid-flight just to implement this rule — but once cancellation is observable
it decides the terminal outcome:

- a later observer never starts;
- an earlier observer's proposals, still only pass-local, are discarded;
- an observer's failure can no longer become
  `ToolResultObservationFailed`; the attempt settles `AttemptCancelled`.

### Exact settlement and eligibility points

The stages are distinct and named:

| # | Point | Owner |
|---|-------|-------|
| 1 | physical tool execution completion | executor |
| 2 | normalized `ToolExecutionResult` finalization | Agent Loop (`run_single_call`) |
| 3 | every sibling `CallSlot` settled, including cancellation fill | Agent Loop (`execute_tools`) |
| 4 | prepare every canonical `ToolMessage`, in model call order | Agent Loop |
| 5 | **batch structural settlement** — atomic `commit_tool_result_batch` | Agent Loop |
| 6 | `ToolResultObserver` pass → validate at the transaction boundary → stamp producer identity → stage | Agent Loop |
| 7 | deferred proposals become **eligible** — the next `prepare_model_turn` drains the buffer into `ContextAssembly::assemble` | Agent Loop |
| 8 | next model-turn start (policy + staging + cancellation-vs-start arbitration + fused `commit_model_turn_start`) | Agent Loop |

`TurnCompleted` is emitted at the end of stage 4/5; the observation pass runs
after it and before `tools_finished()` and the safe-boundary mailbox drain.

### Canonical ordering

For `Assistant(A, B)` the canonical history is always

```text
Assistant(A, B)
ToolResult A
ToolResult B
User(deferred context …)      ← only at the next admitted step
```

even when B physically completes first. Two structures guarantee it:

- result slots are preallocated in model call order and the commit loop walks
  that vector, so completion order only decides *when* a slot's `result` field
  is filled, never *where* it is committed;
- the observation pass walks the same settled vector in the same order, and
  for each settled call invokes the registered observers in logical identity
  order, appending each observation's proposals in the order the observer
  returned them.

The deferred order key is therefore `(canonical ToolCall batch position,
producer identity, proposal FIFO)`. Physical timing and registration order
never appear in the key.

Where those facts land in the next primary step is a **semantic ownership**
question, answered by the producer identity and nothing else:

- `Native { identity: RuntimeToolObservation }` → the native-reserved
  `UserContextLane::RuntimeToolObservation`, immediately after `ClaimedInbound`
  and before every request-time lane, committed with `UserSource::Runtime` and
  `InboundKind::Context(ContextKind::RuntimeToolObservation)`;
- `CertifiedExtension { identity }`, **once resolved against the attempt's
  Context Assembly registration** → `UserContextLane::ExtensionEnvironment`,
  committed with `UserSource::Extension { contributor: key }` and
  `InboundKind::Context(ContextKind::ExtensionEnvironment)` — exactly as if the
  same extension had contributed at request time. An unresolved key rejects
  the batch instead.

Inside one `(lane, contributor)` bucket a deferred fact precedes the same
owner's request-time fact, because it describes the batch that precedes the
step. The accepted `ContextGeneration` records each producer's own identity
once; an extension's deferred fact is never attributed to the native
observation owner. The ordering is a documented total order in the lane
contract, never incidental `Vec` concatenation or map iteration.

The staging buffer is transient by construction: it is **not** canonical
history, not a second transcript, and not a second context ledger, and it is
drained by the very next primary step's assembly.

### Failure and cancellation semantics

| Situation | Outcome |
|-----------|---------|
| policy returns `Reject` | `AttemptFailed(Runtime(PreStepRejected))`; nothing admitted, no snapshot, no request |
| policy returns `Err` | `AttemptFailed(Runtime(PreStepPolicyFailed))`; nothing admitted |
| cancellation while policy pending | evaluation settles; the generic checkpoint wins; `AttemptCancelled`; nothing admitted |
| observer returns `Err` | `AttemptFailed(Runtime(ToolResultObservationFailed))`; the committed Assistant batch keeps its complete canonical result batch; every proposal of the failed pass is discarded and the deferred buffer is cleared; no further provider request |
| observation violates a deferred bound or proposes invalid content | `AttemptFailed(Runtime(DeferredContextRejected))`; rejected at the transaction boundary, so nothing of the pass was ever staged; same batch guarantees |
| deferred proposal names an unregistered extension | the next assembly fails before admission; no lane, no extension provenance, no synthesized generation, no snapshot, no request |
| cancellation observable before a later observer would start | that observer never runs; the whole pass is discarded; `AttemptCancelled` |
| cancellation observable when an observer settles with `Err` | cancellation wins; `AttemptCancelled`, never `ToolResultObservationFailed` |
| cancellation already observable when the batch settles | the observation phase is skipped entirely; `AttemptCancelled` |
| cancellation while an observation is pending | the bounded observation settles; the staged proposals are never admitted; `AttemptCancelled` |

In every case the attempt selects one terminal settlement candidate. When the
required Event Journal append succeeds, that candidate is the one terminal
event and it is last; if the append fails, no terminal event is emitted or
fabricated and the typed durable failure is reported to the owner.
Because the observation pass runs strictly after structural settlement,
observer failure can never prevent a committed Assistant `ToolCall` batch from
receiving its complete canonical `ToolMessage` result batch, and it can never
strand a later sibling's result.

### PreToolPolicy and native HITL (M9.2 / Issue #100)

Pre-tool approval is a typed seam in `AttemptLifecycle`, not a wrapper around
`ToolExecutor`:

```text
model ToolCall
  -> ToolRegistry::preflight
  -> PreparedInvocation
  -> canonical Assistant ToolCall commit
  -> PreToolPolicy(immutable PreToolView)
       Allow
       Deny { reason }
       Ask { reason }
          -> InteractionCoordinator
          -> Runtime Client typed response
  -> existing cancellation/start frontier
  -> exact PreparedInvocation, or one result slot without an executor
```

The attempt always carries one required policy. A runtime-created attempt is
bound to its one concrete, conversation-owned `InteractionCoordinator`; that
native owner is not a replaceable production rendezvous strategy. Standalone
inert execution has no interaction provider and fails `Ask` closed. The
runtime-created policy is derived from the admitted effective `ApprovalMode`
(`plan` / `automatic` / `full_access`; see `docs/permission-modes.md`). The
built-in matrix plus resource overrides decide Allow / Elevate / Review; there
is no per-tool `ToolApprovalPolicy`. The policy sees only the
conversation/attempt/turn, call and resolved tool identities, safe name,
origin, mode, and validated business arguments. It cannot resolve registry
facts, mutate canonical state, dispatch a tool, receive cancellation
authority, or return replacement arguments.

`Ask` passes those facts to the conversation-owned `InteractionCoordinator`;
the coordinator injects conversation identity and the owning execution
supplies attempt identity at that narrow boundary.
The coordinator owns the pending map, non-reused identity, answer/cancel
terminal transition, and waiter; the Agent Loop remains the only owner that
can resume the original invocation. `Allow` is not a start capability: the
loop checks cancellation again at the existing start frontier. A `Deny` is a
normal structural Tool Plane result with `ToolExecutionStatus::Denied`, one
canonical result slot, no `ToolExecutionStarted`, and no executor future.

For a supervised child, the root Runtime Client is only the human-facing
surface. The child coordinator publishes its own request over the reliable
child control lane; the root projects it with an InteractionRef and
Subagent source metadata, then forwards the human response back to that same
child coordinator. The parent Agent Loop and model never see the question,
approval, answer, or child ToolResult, and the route never creates a parent
interaction or changes primary canonical history. A root attachment provides
the route but does not select the child's ask_user_question capability.

Publication has one root admission frontier. Before an exact ephemeral permit,
absence of a capable root human surface is the narrow `Unavailable` case: no
`InteractionRequested` fact exists and Approval/`ask_user_question` can fail closed
through their ordinary product result. After the permit and the coordinator's
requested audit commit, a failed reliable Requested route is not provider
absence. It is a supervised control failure; the interaction is not converted
into an `Unavailable` ToolResult, and the loop cannot take another healthy
model turn. A response follows the same boundary in reverse: the coordinator
selects and commits the terminal outcome, then awaits the reliable Settled
route before waking its waiter. If that route fails, the selected outcome is
preserved as coordinator-owned audit evidence, the waiter receives control
failure, and the loop stops rather than crossing the normal ToolResult or
`ToolExecutionStarted` frontier. Thus an Approved audit is necessary for the
live ordering but is not sufficient to continue after mandatory supervision
loss.

For a parallel batch rustX resolves every policy/interaction decision in
canonical call order before any executor starts. This is intentionally a
strong batch boundary: response timing can neither reorder result slots nor
let one approved sibling start while another sibling is still awaiting its
policy decision. Preflight rejection remains the earlier registry-owned
validation path and never reaches `PreToolPolicy`.

There is one post-evaluation cancellation checkpoint: when
`PreToolPolicy::evaluate()` settles, the Agent Loop checks cancellation before
consuming any `Allow`, `Deny`, `Ask`, or error value. Observable cancellation
therefore produces a normal cancelled slot and publishes no interaction or
denial from that decision. The `Ask` wait has a second post-wait checkpoint;
even `Responded(Allow)` is rechecked before the existing start frontier and
cannot grant execution authority.

The coordinator's response and owner-cancellation paths use one synchronized
pending-state transition. The first terminal winner wakes the waiter exactly
once; later responses are `interaction_not_pending`. Removing the pending
entry is not waiter settlement: a counted lifecycle admission remains with
the waiter until it consumes or drops the outcome, and the Runtime Client
settlement observation is published after that authority is released under a
second counted settlement admission. This composes with M9c drain without a
second lifecycle or shutdown participant framework.

Interaction publication and settlement are also durable-before-release
(Issue #109). The requested audit fact commits before the questionnaire reaches a
client, and `InteractionSettled(Approved)` commits before the Agent Loop can
emit `ToolExecutionStarted`, so the durable order the Journal shows is always

```text
InteractionRequested -> InteractionSettled(Approved) -> ToolExecutionStarted -> side effect
```

That ordering is a consequence of the wait itself: the semantic waiter is not
released until the settled fact is committed, so the post-wait cancellation
checkpoint and the start frontier are both strictly downstream of the durable
decision. The audit is still only evidence — the `Responded(Allow)` recheck
above is what grants execution authority in this process, and a historical
approval read back after a restart grants none.

The distinction is intentional for failures too: a provider refusal before the
publication frontier is a product-level unavailable interaction, while loss of
the reliable supervision route after that frontier is an attempt/control
failure. Neither route failure synthesizes Allow, Deny, questionnaire decline,
cancellation, or a model-visible human-unavailable answer. A physical child
control EOF follows the existing orphan/interrupted lifecycle, and recovery
never reconstructs the waiter from the open Requested audit.

The approval subject the Loop hands the coordinator is derived from the exact
canonical `ToolCall` of the committed Assistant message, not from the pending
invocation alone: it carries the call/tool identity the `ToolCall` froze and
the digest of the `ToolCall`'s own model-issued arguments. The client is still
shown the normalized invocation that will actually run, but the durable
subject pins the value the Message Ledger holds, and the durable authority
refuses a subject that does not match it. This is why the canonical Assistant
message is committed before `resolve_pre_tool_decisions` runs: at the pre-tool
policy boundary the call the approval names is already durable.

The audit fact is pinned to the turn as well as the call. Both the publication
stream (`open_publication`) and the interaction envelope derive their turn
identity from the same `self.turn`, so an approval asked during turn *n*
carries turn *n* and resolves to the publication generation of turn *n*. The
store requires exactly that correspondence, which is what makes "turn 2
approved turn 1's `ToolCall`" — an approval that looks perfect field by field
but describes a call the asking turn never made — impossible to record.

The coordinator does not arbitrate cancellation causes. Each runtime-owned
pending interaction retains an `ExecutionCancellation` observation view, not
the owning attempt's `AgentCancellation` handle. Generic ToolExecutors receive
that owner-observing `ExecutionCancellation` capability only; the native
`ask_user_question` path receives a
crate-private `QuestionnaireRequester` bound to the same attempt and coordinator.
If that authority has already selected a cause before a waiter or client
response reaches the terminal transition, the interaction records the same
`Cancelled { reason }` outcome and the response is `interaction_not_pending`;
it cannot publish `Responded`. Runtime drain is also only a cancellation
contender: after requesting `RuntimeShutdown`, `ConversationRuntime` reads the
active attempt's first-winner reason and propagates it to pending interaction
settlement. `UserRequested` therefore survives a later drain, while
`RuntimeShutdown` is recorded consistently when it wins first.

The interaction domain is provider-independent and bounded to Approval and
Questionnaire in 0.1. Questionnaire is not a pre-tool Agent Loop branch: the
native `ask_user_question` capability is an ordinary foreground-only Tool whose
executor requests one whole questionnaire through the bounded requester and
the same coordinator, then returns an ordinary ToolResult. The
Registry normalizer and canonical schema reject malformed nesting, unknown
fields, empty question lists, duplicate IDs, and duplicate option labels
before consulting an interaction provider. The
executor never revalidates model arguments after preflight. Generic
forms/workflows, provider SDK payloads, argument rewriting, and a generalized
permission language are not part of this seam.

`full_access` is one Issue #544 execution-permission mode, not Tool
availability. It cannot activate disabled or excluded Tools, bypass
execution ownership, grant authority, or auto-answer a pending Approval or
Questionnaire. While an attempt is busy, `desired_approval_mode` changes and
`effective_approval_mode` remains frozen; after terminal settlement the
runtime reconciles the latest desired value before admitting the next attempt.
The Session owns the permission mode. Child executions inherit the invoking
execution’s frozen mode.

Availability, activation, approval, approval mode, execution ownership, and
concurrency are separate facts. No one of them is inferred from another.

### Request Snapshot implications

Accepted deferred context is an ordinary canonical Ledger/Surface fact before
the corresponding `RequestSnapshot` is frozen, so the Issue #55 reconstruction
invariant is unchanged:

```text
ConversationSurface @ revision X + RequestSnapshot X = exact ModelRequest X
```

No historical request needs to rerun a policy, rerun an observer, or consult
the current lifecycle configuration. The `ContextGeneration` frozen in the
snapshot names the deferred-context owner, which is an explanation of the
assembly, never a re-execution handle.

The same snapshot also freezes the optional unresolved-output carryover
source, the exact bounded `RenderedUnresolvedOutputCarryover` admitted after
fit degradation, and its `RequestOnlyInsertionAnchor`. `ModelRequest.messages`
contains `Canonical(MessageBlock)` and, at most for this feature,
`RequestOnly(UnresolvedOutputCarryover)`. The latter has no canonical
`MessageId`. Reconstruction inserts that value at the frozen anchor from the
historical canonical Surface and does not consult pending state or the
Publication Audit. The start transaction commits this snapshot, ordinary
model-start facts, and one-shot pointer consumption atomically.

`RenderedUnresolvedOutputCarryover` freezes a model-input-owned
`UnresolvedOutputSettlement` converted from the source audit's
`PublicationAuditKind`. Its provider-visible runtime record says
`source_settlement=incomplete` or `source_settlement=unaccepted`, and the
settlement survives Full, Reduced, MetadataOnly, and historical snapshot
reconstruction. Only Omitted removes the request-only item.

### Authority matrix

| Phase | Can observe | Can propose/decide | Cannot mutate | Owner |
|-------|-------------|--------------------|---------------|-------|
| `ContextContributor` (#55) | finite immutable `ContributorInputSnapshot` | bounded typed proposals | canonical state, identity, provenance, lanes, ordering | Context Assembly |
| `PreStepPolicy` (#56) | final immutable `AcceptedContext` + attempt/turn/revision identity | `Enter` / `Reject { reason }` | history, Surface, `MessageId`s, tool identity/arguments, cancellation, provider dispatch, terminal state | Agent Loop |
| `PreToolPolicy` (#64) | immutable preflight-resolved `PreToolView` | `Allow` / `Deny { reason }` / `Ask { reason }` | registry resolution, canonical state, tool identity/arguments, cancellation, executor start | Agent Loop / attempt lifecycle |
| `InteractionCoordinator` (#100) | immutable Approval or Questionnaire facts | one typed response/cancellation rendezvous | Agent Loop scheduling, canonical history, ToolCall arguments, executor state | ConversationRuntime |
| `ToolResultObserver` (#56) | immutable finalized `ToolExecutionResult` + canonical `ToolCallId`, batch position, stable `ToolId`/`ToolOrigin`, and the read-only `ObservedToolInvocation` (mode + validated arguments) | bounded deferred `UserMessageProposal`s | the result, the `ToolCall`, `ToolMessage` count, history, cancellation, terminal state, the Effective System Prompt, **and its own provenance/lane/identity** | Agent Loop / tool batch |
| Deferred context staging | ordered transient proposals + their bound producer reference | candidate input of the next Context Assembly | Ledger and Surface directly; the semantics of what it stages; whether a named extension is trusted | Agent Loop |
| Context admission | final accepted context | canonical `User` facts + Surface advancement | arbitrary history | Agent Loop + `ConversationState` |
| `AgentExecutionObserver` (#37) | emitted `RuntimeEvent`s, committed `MessageBlock`s, composed Agent Status | nothing | everything | Agent Loop (projection seam only) |

### Seams intentionally absent

These are absent by decision, not as TODO compatibility hooks:

- **`ToolExecutionWrapper` / `around_tool` / middleware chain** — no concrete
  native requirement that the typed pre-tool seam above cannot express.
- **Post-tool result replacement or retroactive blocking** — a finalized
  result is canonical by the time an observer sees it;
  `ToolResultObservation` is immutable by construction.
- **Pre-tool argument or identity rewriting** — a committed Assistant
  `ToolCall` (`id`, `tool_id`, `name`, `arguments`) is a conversation fact.
- **Generic forms/workflows, generalized permission/risk policy, and
  provider-specific interaction payloads** — Issue #100 deliberately keeps
  Questionnaire bounded and makes `ask_user_question` an ordinary Tool Plane capability.
- **Subagent lifecycle control** — Issue #60 owns the native subagent
  runtime, and the Agent Loop exposes no seam that steers a child's
  lifecycle. Live visibility now exists outside this list as the Issue #178
  observation plane: a read-only, disposable projection folded from the
  child's own `ConversationObservation` stream, forwarded to the parent
  registry's read model, never an Agent Loop control seam and never a
  second authority.
A matching `Stop` hook can request one continuation per Attempt. Native model settlement commits the Assistant and TurnCompleted before running the handlers. Cancellation and eligible Human steering take precedence through the next model-start commit; that commit consumes the queued HookContinuation context.

## 4.4 The publication boundary of a model turn (FND-03 / Issue #108)

Streaming output is released through the durable publication plane, never
through the Event Journal. One model turn traverses three distinct
linearization points in a fixed order:

```text
provider stream begins
    ↓ open_publication_stream          (frozen attempt/turn/request/message identity)
provider stream items
    ↓ assembler.push  +  coalescer     (bytes / oldest-deadline latency / structure)
    ↓ stage_publication_frames         durable staging commit
    ↓ release to the observation seam  ← never before its own commit
provider terminal
    ↓ assembler.finish()               structural acceptance; a rejection here is Incomplete
    ↓ ModelRequestCompleted            P
    ↓ commit_publication_terminal      U — final frame + marker, one transaction
    ↓ release the final buffered payload
    ↓ ToolRegistry preflight           a rejection here leaves the stream Unaccepted
    ↓ commit_canonical_publication     C — Ledger + Surface + event + staging clear
```

The canonical assembler retains the `Completed` event it consumed, including
its finish reason and terminal usage, as the sole successful terminal
authority. `assembler.finish()` accepts no caller-supplied terminal semantic;
it validates that authoritative reason against the complete canonical tool-call
collection and returns both on `AssembledTurn`. The Agent Loop acts only on
that assembled result, so a provider adapter's normalized terminal cannot be
silently replaced or normalized after assembly.

The latency policy is an oldest-payload bound, not a quiet-period debounce.
When the first payload enters an empty coalescer, it creates one absolute
monotonic deadline. Later canonical provider events use only the remaining budget and
cannot restart or extend it; a quiet provider is woken by that deadline. The
coalescer owns both the deadline and the runtime monotonic-clock wake future, so
the Agent Loop does not maintain a second time domain. Byte, structural,
terminal, failure, and cancellation boundaries still follow their normal
precedence, and a successful drain is the only point that permits a new
deadline.

The store also owns the proposal staging state machine. `Started` freezes
`(stream_id, call_id, block_index, tool_id, name)`, argument suffixes require
that exact owner in `Started`, and `Completed` requires the same frozen
identity and advances the owner exactly once. Duplicate, orphan, foreign, or
post-completion frames are rejected atomically by both ordinary staging and U
terminal staging. Audit consolidation proves the owner exists; C validates
proposal ownership in both directions: every canonical Assistant ToolCall
must match one completed owner on call ID, block index, tool ID, and name, and
every completed owner must appear exactly once, with no Started-only owner
left behind. Only then is that owner retained for Tool Plane execution or
recovery. The same Store dependency guard also rejects a dependent event whose
tool ID differs from the frozen proposal or canonical owner, even when its
call ID matches.

`run_turn` is the one mutual-exclusion point of settlement. A turn that
reached canonical acceptance already cleared its stream inside the compound C
transition; every other exit — cancellation, model failure, structural
assembly rejection, preflight rejection, a durable failure — leaves the stream
open and it terminalizes as an audit whose kind the durable store derives from
the P/U evidence. Canonical acceptance and audit terminalization can therefore
never both happen for one stream.

For a terminally unresolved logical step, publication settlement is followed
by the one shared carryover selector, not by a conversation-wide audit query.
The selected source is passed to the same durable terminal transaction in live
execution and recovery. That transaction commits the attempt terminal and
replaces or clears the pending source as one semantic transition. A failed
transaction leaves neither half committed; recovery can repeat the keyed
selection from the last durable request snapshot. A later canonical Assistant
acceptance suppresses all internal retry-generation audits from carryover.

At the next eligible primary start, the loop freezes the selected bounded
audit projection by value in the Request Snapshot and clears the pointer in
that same start commit. FreshInbound anchors the request-only item immediately
before its first canonical inbound message. A continuation with no fresh
inbound anchors it after the existing canonical projection and before newly
staged current context. The representation is request-only and carries no
canonical identity. Cancellation before start leaves the pointer for a later
eligible start; transient retries reuse the frozen value and never reread it.

Each recovery retry starts a new actual provider request inside one logical
turn. The abandoned request's stream never reached canonical acceptance, so the
Agent Loop commits its audit before any retry preparation or next provider
start. This ordering applies to both transient replay and the distinct
overflow compact-and-retry path:

```text
actual request ends with a recoverable failure
    ↓
terminalize old publication as Incomplete (must COMMIT)
    ↓ only after success; transient waits on the monotonic deadline
prepare frozen retry, or compact then prepare the post-compaction retry
    ↓
durably start retry Request Snapshot + ModelRequestStarted
    ↓
invoke retry adapter
    ↓ physical Started
open retry publication stream
```

Exactly one publication stream is open at any instant. If the old audit
transaction fails, the attempt records `DurableFailureKind::Publication` and
fails at the original request: no compaction, retry schedule, retry snapshot,
`ModelRequestStarted`, adapter invocation, or second stream is allowed. The
original stream remains unsettled staging for startup recovery to classify from
its durable evidence.

A publication-plane failure — a stream that cannot open, frames that cannot
stage before release, a terminal that cannot commit, an audit that cannot
terminalize — is a durable-authority failure like any other. The attempt
reports `DurableFailureKind::Publication` and never returns to a healthy
durability state.

The durable store independently enforces the publication contract. Opening
proves the exact Request Snapshot/start-event generation; U and C re-prove
that identity and the exact successful provider outcome; C also proves the
frozen provisional Assistant message and its exact event envelope. The store's
single proposal-dependency transition rejects every dependent Tool Plane
fact for Incomplete or Unaccepted proposals, including execution outcomes,
single/batch/recovery ToolResults, background authorization, and subagent
ownership, and compares every supplied tool ID with the accepted owner. Agent
Loop order is therefore a necessary sequencing rule, not the only protection.

## 5. Usage

`ModelRequestCompleted.usage` reports the canonical final usage of the
completed request: terminal `Completed.usage` when present, otherwise the
latest `UsageUpdate`, otherwise `None`. `ModelRequestFailed.usage` reports the
latest trustworthy cumulative `UsageUpdate` observed before that exact
request failed, or `None` when no such evidence exists. Cumulative snapshots
from one request are never summed, missing counters are never fabricated, and
failed requests retain their own usage evidence for any higher-level
per-request accounting.

## 6. Terminal state guarantee

Normally exactly one terminal `RuntimeEvent` settles an attempt:
`AttemptCompleted`, `AttemptCancelled`, or `AttemptFailed`. The terminal
event is the last recorded event when its durable append succeeds, the
platform outcome maps one-to-one from it
(`AttemptOutcome::from_terminal_event`), and the loop structure makes later
events impossible. The execution state machine is settled immediately before
the terminal event append is attempted. A failed append leaves the machine
terminal and the execution result with its settlement candidate, but no
terminal Journal fact or observer event.

## 6.1 Workflow Agent terminal protocol (Issue #83)

A Workflow Agent is an ordinary named Subagent child with one additional
frozen terminal contract supplied by `WorkflowRuntime`: the Agent Loop adds
the reserved `workflow_output` declaration to the child request. The canonical
Tool registry rejects that model-facing name for every ordinary Builtin
or MCP capability, so the child request contains exactly one provider-
visible definition with that name. The model
may submit exactly one successful protocol call containing the
schema-bound value. The Loop consumes that call before ordinary Tool Plane
preflight or dispatch, so it allocates no ordinary `ToolExecutionId`, runs no
business tool, and does not create a normal child ToolResult followed by
another model turn.

The protocol call must be the sole tool-shaped call in its Assistant turn.
Mixed ordinary calls and `workflow_output`, duplicate protocol calls, invalid
JSON/schema values, and a normal final Assistant message without the protocol
are all nonterminal protocol outcomes. The Loop executes no ordinary side
effect for those turns, commits no Workflow value, emits bounded feedback in
the next model request, and lets the child continue while its ordinary model,
turn, and retry budgets permit. A valid value is checked against the frozen
Agent output schema and commits exactly once; the first successful terminal
transition wins.

The output latch is linearized against the existing child cancellation
authority. Cancellation winning first makes later output stale; a valid
output commit winning first leaves the child completed and prevents later
cancellation from rewriting it. The child transcript and protocol feedback
remain child-local. WorkflowRuntime receives only the committed structured
fact through the native child settlement boundary, and the parent receives
only the bounded Workflow ToolResult.

## 7. Cancellation

Cancellation is observed at deterministic check points (before each model
event, between tool calls, and before every model turn begins — the first
turn and every continuation) and races every tool execution: the loop
`select`s between the tool future and the attempt cancellation signal
(biased toward cancellation, so cancellation wins deterministically once
observable). Every model invocation observes a child signal of the
attempt signal through the shared runtime `CancellationSignal`, so an
in-flight generation terminates with `Failed(Cancelled)` and is converted
into `AttemptCancelled`. Cancellation is always terminal failure — never
completion.

M5 strengthens the cancellation settlement of a committed tool-call batch
(see section 7.1): the loop never drops a pending tool future while
external work keeps running. In-flight cancellable foreground executions
observe the attempt signal in their execution context and physically
settle; unstarted calls receive cancelled result slots; and the complete
result batch commits in original model call order before the attempt
settles cancelled exactly once.

### 7.1 Tool-call batch scheduling and structural settlement

The final cross-executor contract and conformance audit are in
[Tool lifecycle](tool-lifecycle.md).

Every valid committed Assistant tool-call message is preflighted before commit
(see section 3). Once committed, its entire tool-result batch is settled
structurally exactly once:

- The loop authorizes each preflight-ready call independently. `Allow`
  preserves the original `PreparedInvocation` and that call may start without
  waiting for unrelated Ask/Review siblings; `Deny` or an unavailable/cancelled
  `Ask` settles that call's result slot without creating an executor future
  (Issue #544 P15).
- Result slots are preallocated in model call order, so completion timing
  can never influence message identities or canonical ordering.
- Tool-level Sequential/Parallel authoring is removed. Independent authorized
  calls may execute concurrently; domain owners (notably `todo_write`) keep their own
  exclusive barriers. The complete ToolResult batch still commits atomically in
  original call order.
- A background call is settled for the originating attempt when its
  background dispatch is accepted (`exec_N` + `state: starting`), never
  when the detached work terminates.
- Foreground executions receive an `ExecutionCancellation` view in their
  context and derive child signals for subordinate work. When attempt
  cancellation wins during a batch:
  in-flight cancellable foreground work physically settles, unstarted
  calls receive cancelled result slots, committed background executions
  stay conversation-owned, prepared-but-uncommitted dispatches roll back,
  the complete batch commits in call order, and no next model turn starts.
- Physical completion order may differ from canonical order; canonical
  `ToolMessageBlock` values and the next model request always observe
  model call order.
- After the structurally complete batch commits, the attempt settles
  cancelled exactly once with one terminal event last.
- The batch's **structural settlement point** is the atomic
  `commit_tool_result_batch`: all sibling results commit together. The Issue #56 `ToolResultObserver` pass
  runs strictly after that point (see section 4.3), so an observer failure
  can never split the batch or prevent a committed Assistant tool-call
  message from receiving its complete canonical result batch.

#### 7.1.1 Typed cancellation phase (Issue #136)

Issue #136 extends the existing batch contract with one closed canonical
status shape:

```rust
ToolExecutionStatus::Cancelled {
    reason: CancellationReason,
    phase: ToolCancellationPhase,
}
```

`ToolCancellationPhase::BeforeStart` means that the ToolCall had already
become canonical and owned a result slot, but its per-call executor-start
frontier was never crossed: no executor future or physical operation was
started. `ToolCancellationPhase::DuringExecution` means that the frontier
was crossed and cancellation won before ordinary completion. It does not
claim rollback, transactional execution, or absence of partial side effects.
The reason and phase are independent; `UserRequested`, `RuntimeShutdown`,
and `ParentCancelled` can each be paired with either phase.

The frontier is the existing `CallSlot.executor_started` fact in
`AgentExecution::execute_tools_staged`. The Agent Loop sets it immediately
before publishing `ToolExecutionStarted`, and only started slots receive an
executor future. The loop chooses the phase at that frontier/settlement
boundary. Executors continue to own physical work and cleanup and may report
a provisional physical cancellation status, but they do not classify the
canonical cancellation phase. Provider adapters and Runtime Client/TUI
projection consume the typed result and never infer it from output or timing;
the background registry owns the equivalent classification for detached work.

Physical completion and cancellation remain one race and one terminal slot
assignment. A completion that wins remains the real result. If cancellation
intent wins, physical settlement evidence still selects the result: known
outcomes survive, confirmed cancellation of a started call is
`DuringExecution`, and unprovable external outcome is `OutcomeUnknown`.
Calls that never crossed the start frontier are filled as `BeforeStart`,
and canonical ToolMessages are committed atomically once, in model
call order. The model-facing rendering states the reason independently,
explicitly says that rustX did not start a `BeforeStart` call, and warns that
partial side effects may exist for `DuringExecution`.

This is a bounded canonical-contract refactor. Issue #136 preserves the
existing cancellation state machine, preflight/approval ordering, foreground
attempt ownership, exactly-once structural batch settlement, and the
no-follow-up-model-turn terminal behavior; it does not introduce a second
foreground lifecycle or a background execution redesign.

#### 7.1.2 Execution liveness deadlines (Issue #204)

Every started foreground execution is bounded by the shared native lifecycle's
resolved `ToolExecutionDeadlinePolicy`: the attempt-frozen ordinary leaf policy
or a trusted registration's frozen composite total policy. It is never visible
to executors as a mutable runtime handle. The policy owns two deadlines per
started call, both measured from the call's executor-start frontier:

- the **hard deadline** — the immutable total execution lifetime. Progress
  never extends it.
- the **idle-liveness deadline** — present only when the policy configures
  an idle window **and** the admitted executor declared
  `ToolProgressCapability::Meaningful` at invocation resolution (the
  capability is frozen into the prepared invocation, so a running call's
  liveness contract never changes). Every executor progress report through
  the existing `ProgressReporter` seam starts a fresh window. Executors that
  cannot produce honest progress declare `ToolProgressCapability::None`,
  run under the hard deadline only, and never fabricate heartbeat reports.

The lifecycle of one started call is:

```text
Started (executor-start frontier; ToolExecutionStarted)
  -> Running
       |-- physical completion won --------------> executor's terminal result
       |-- hard deadline fired (intent) ----------.
       |-- idle deadline fired (intent) ----------+--> request physical
       |-- attempt cancellation (intent) --------'    cancellation of exactly
                                                     this call's signal
                                                     -> await the executor's
                                                        settlement authority
                                                        (the handle's
                                                        independent
                                                        cancellation/
                                                        settlement control
                                                        plane)
```

The `ToolExecutor` boundary splits one started execution into two planes:
`start` returns a `ToolExecutionHandle { completion, settlement }` — the
physical completion plane plus the independent cancellation/settlement
control plane, both executor-owned. One biased `select!` in `ForegroundInvocation::execute`
is the single winner-arbitration point with the contractual readiness order
attempt cancellation > hard deadline > idle deadline > physical completion;
the winner freezes provenance. While no intent has won, the lifecycle drives
`completion`. Once a deadline/cancellation intent wins, the lifecycle awaits
ONLY the executor's settlement authority — the normal settlement mechanism,
awaited without a timeout of its own — and never polls `completion` again.
Cancellation *intent* (the deadline or attempt winner) belongs to the
lifecycle; physical cancellation is executor-owned: the intent is delivered
through the execution's `ExecutionCancellation`, and the executor's
settlement plane resolves only after it observed the request and ran its
physical cancellation path to its end — including all rustX-owned local
cleanup (kill, wait, reap, join) — returning typed `ToolSettlement`
evidence: `Confirmed(result)` for proven physical terminality, or
`Unconfirmed { detail }` when local rustX execution ownership reached its
terminal cleanup boundary (no rustX-owned task or process remains) but
terminality past the external-effect frontier cannot be proven — for
example a dispatched remote MCP call. The settled evidence selects the
canonical status under the Issue
#202 outcome-certainty contract:

- executor-proven cancellation settlement after a **deadline** winner →
  `TimedOut` (proven terminal because the deadline expired);
- executor-proven cancellation settlement after an **attempt-cancellation**
  winner → `Cancelled { reason, DuringExecution }` with the attempt's
  absorbing reason;
- **`Unconfirmed` settlement evidence** → `OutcomeUnknown`: the call crossed
  the external-effect frontier and terminality cannot be proven — a deadline
  can never manufacture `TimedOut` from it;
- any executor-proven normal outcome (`Success`/`Failed`/`Denied`) that won the
  physical race survives untouched;
- **settlement control-plane guard expiry** → `OutcomeUnknown`:
  `TOOL_SETTLEMENT_CONTROL_GUARD` exists ONLY as protection against a broken
  executor whose settlement plane never returns after observing the
  cancellation request. Its expiry is a settlement control-plane failure (an
  executor settlement-contract violation), never settlement evidence — it
  never implies the physical operation stopped — so the lifecycle never
  reports `TimedOut` it cannot prove.

Executor-returned `Unconfirmed` and guard expiry stay type-distinct
lifecycle facts, never collapsed: the executor's `ToolSettlement` is
settlement evidence returned by the executor's authority, while
`SettlementAuthorityOutcome::ControlPlaneFailed` is generated by the
lifecycle itself when that authority violated its contract. Both select
`OutcomeUnknown`, but the journal records them differently (below).

`OutcomeUnknown` comes from executor outcome evidence (including contained
operation failure with unprovable effects), explicit `Unconfirmed` evidence,
or from the guard — never from "the execution future did not return", and
never from dropping a future. Dropping the completion plane after the
settlement transition abandons nothing: with
`ToolExecutionHandle::settled_by_operation` the operation's ownership moved
to the settlement plane, and in any conforming executor the completion
future is by then an empty poller shell. A conforming executor never spawns
unmanaged rustX-owned local tasks or processes outside its handle futures,
so on the guard path dropping the handle consumes all remaining local
execution ownership; external systems may remain unknown, but no
rustX-owned local execution outlives it. The committed terminal result is
absorbing: the closed call slot guarantees that no late physical completion,
no residual executor-owned physical cleanup, and no repeated intent can
publish a second result, a post-terminal progress/cancellation/settlement
fact, or rewrite canonical history — the call's slot never reopens.

A deadline cancels only its own call's child signal: batch siblings settle
exactly once each and the batch commits in canonical model call order.
Per started call the Event Journal records, in order:
`ToolExecutionStarted`, the retained `ToolExecutionProgress` facts,
`ToolExecutionDeadlineFired { kind }` when a deadline fired,
`ToolExecutionCancellationRequested { cause }` when a non-physical winner
drove the settlement phase, then exactly one settlement fact —
`ToolExecutionSettlementObserved { certainty }` when the executor's
settlement authority returned typed evidence, or
`ToolExecutionSettlementControlFailed { reason }` when the settlement
control-plane guard expired without the authority ever returning — and the
terminal `ToolExecutionCompleted` last.
The journal is observational evidence, and the canonical ToolResult remains
the only outcome authority.

### 7.2 Runtime drain composition (M9c)

The Agent Loop remains the owner of foreground tool-batch structure and the
current attempt's terminal settlement. `ConversationRuntime::shutdown()`
owns the lifetime boundary around it:

```text
Running -> Draining
    request RuntimeShutdown on current AgentCancellation
    -> Agent Loop cancels/settles model and foreground tools
    -> finish_attempt clears the current-attempt slot
    -> runtime drain may continue toward Quiescent
```

The M9b `arbitrate_model_turn_start` gate is unchanged. If runtime drain
wins before the durable start commit, there is no provider request,
`ModelRequestStarted` fact, or request snapshot. If the start commit already
won, the provider request is an owned started operation and the Agent Loop
waits for its native settlement before `finish_attempt` returns. The first
cancellation authority wins the absorbing cause, so runtime drain reports
`RuntimeShutdown` rather than relabeling a user cancellation.

For a parallel foreground batch, cancellation closes the start frontier: no
not-yet-started sibling receives a start fact or execution future. Started
siblings receive the shared signal, settle through their native executor
contract, and retain one result slot each. Canonical tool messages still
commit in model-call order; the runtime does not add a second tool state
machine.

Drain waits for the attempt's *canonical* settlement of each started
foreground execution, and that settlement now awaits the executor's
settlement authority (§7.1.2): a `Confirmed` report, an `Unconfirmed`
report, or the settlement control-plane guard. An executor-returned
`Unconfirmed` carries the local-ownership invariant — all rustX-owned local
execution ownership of the call already settled, only the external effect
beyond rustX's ownership domain remains uncertain — so drain may complete
past it: external uncertainty never blocks local quiescence, while residual
rustX-owned local cleanup always does (the settlement plane stays pending
until the cleanup completes). On the guard path the lifecycle drops the
handle, which for a conforming executor consumes all remaining local
execution ownership, before drain can reach quiescence. The closed call
slot seals the settled call from canonical history: no late state can ever
publish a canonical fact after drain returns.

Background dispatch ownership is separate from the attempt. Once the
registry's prepared-to-committed boundary wins, attempt cancellation does not
reclaim the execution. Runtime drain does: it cancels every active
conversation-owned record and waits for the registry's explicit terminal
state. Terminal visibility follows the durable terminal Pending Inbound
acceptance, so an inbound notification already accepted before drain remains
durable even though no new attempt adopts it during shutdown.

Cancellation requested, operation settled, and runtime quiescent are distinct
observations. `ConversationRuntime::shutdown()` completes only after the
current attempt, foreground tools, background terminal publication, counted
capability/environment preparation, retained MCP process closure, owned
process terminality, and the admission worker have settled. A stale callback
after `Quiescent` cannot mutate the conversation; an unproven owned process
settlement is returned as a shutdown failure instead of being called
quiescent.

### Generic Agent Loop cancellation

Observable cancellation is checked **before every model turn begins**, for
every execution, regardless of mailbox attachment, mailbox contents, or
provider protocol. This is an intentional pre-1.0 Agent Loop contract
refinement, not a mailbox feature: the mailbox only adds its own
safe-boundary selection rule (below); it does not control generic
cancellation timing.

When cancellation wins at the generic checkpoint:

```text
no TurnStarted
no ModelRequestStarted
no adapter invocation
AttemptCancelled
```

The checkpoint applies before the first model turn, before a continuation
after a foreground tool turn, and before a continuation caused by a drained
inbound batch. It never replaces a terminal outcome already selected at a
mailbox safe boundary: a successful no-tool turn whose empty mailbox
snapshot settled the attempt as `Completed` settles normally, and a later
cancellation or enqueue never reopens or reclassifies that completed
attempt. Likewise, with no mailbox attached, a successful no-tool turn
settles directly because no next model turn is being started.

## 8. Deterministic execution

Given identical model events, identical tools, and identical input, the
loop produces an identical ordered `RuntimeEvent` stream and an identical
terminal outcome: the trace is a pure function of the attempt request, the
model stream, the tool results, the cancellation signal, the pinned
capability snapshot, and the mailbox state observed at each safe boundary.
Tool calls of one turn execute in block order; there is no hidden
concurrency, no hidden retry, and no hidden state.

### 8.1 Attempt capability lease (M6)

One `AgentExecution` structurally holds one RAII attempt capability lease
for its complete lifetime (`AgentExecution::new(..., capability, ...)`);
there is no capability-free constructor. Every model/tool cycle inside the
attempt uses exactly the pinned immutable `CapabilitySnapshot`:

- the ToolRegistry handle (preflight, executor resolution, model
  definitions);
- the immutable Skill snapshot used to produce request-time Skill system
  guidance once per admitted primary step;
- the effective `ToolEnvironment` for foreground executions;
- the effective environment and immutable Skill resource map captured into
  every background dispatch at `prepare_dispatch`, before the background
  ownership commit. The detached runner owns those values and does not query
  a later capability revision.

No model turn re-discovers Skills or re-queries the conversation capability
pointer. The Skill catalog is re-rendered from the same pinned snapshot for
each primary request and is never deduplicated against canonical history. A
capability commit while the attempt lease is active is rejected
as busy; the lease is moved into `AgentExecution` and releases when the
consumed execution is dropped after settlement (or when construction fails).
The lease owner is structurally bound to the `ConversationId` and canonical
Workspace root of the corresponding `ConversationToolRuntime`; a mismatch is
rejected before any model request or tool execution begins.

Normal rustX agent composition always contains canonical native Read; optional
tool activation cannot remove it. Skills are trusted instruction packages in
the current rustX threat model, so the pinned Skill snapshot's model-visible
projection is filtered by Skill metadata such as
`disable-model-invocation`, not by a downstream optional-Read predicate.

For M7 the pinned snapshot also owns the exact composed registry. Its MCP
executors retain their `McpServerRuntime` — a managed Python tool's executor
included, since its synthesized server is one such runtime.
`tools/list_changed`
only invalidates future preparation and never changes the tools visible to an
active attempt.

## 9. Conversation inbound mailbox (Issue #22)

The conversation inbound mailbox (`src/runtime/inbound.rs`) is a narrow
runtime-owned coordination contract: a per-conversation in-memory queue for
asynchronous user-role messages arriving while an attempt is running. One
conversation owns one canonical mailbox, held by the conversation tool
runtime (`ConversationToolRuntime`); the loop drains exactly
`tool_runtime.mailbox()` at every safe boundary, so background terminal
notifications always enter the same mailbox the Agent Loop drains, and no
second mailbox injection API can split the ordering domain. An
`AgentExecution` whose request conversation differs from the tool runtime's
conversation is rejected structurally at construction. The mailbox adds the
safe-boundary rules below; generic cancellation timing is unchanged.

Ownership model:

```text
mailbox          = coordination
  Message Ledger + Surface = conversation truth
Request Snapshot = exact non-history inputs for one model request
Event Journal    = execution facts
```

- `ConversationStore` owns one shared inbound sequence domain
  (`InboundSequence`). The first successful acceptance receives `1`; sequences
  advance strictly monotonically with checked arithmetic and never come
  from the Event Journal sequence. Sequence allocation and the pending row
  commit in one SQLite transaction before the mailbox publishes its
  process-local wake. Enqueue accepts only ordinary messages
  (`InboundKind::Message`) carrying their persisted UTC timestamp; a runtime
  compaction summary is derived history, not new asynchronous work, and is
  rejected, as is an ordinary message without a timestamp. Human, Runtime,
  Agent, Fleet, and ExternalSystem producers share the one sequence domain.
- At a safe boundary the loop performs exactly one finite selection
  (`PendingBatch`): the store establishes a watermark from the pending rows,
  returns the selected items without consuming them, and adoption later
  removes exactly that committed prefix. A post-watermark arrival waits for
  the next batch; the boundary never re-inspects the queue for newly arriving
  items.
- Every item of the selected batch is appended as its own canonical
  `UserMessageBlock` in inbound sequence order before the next model
  request. Messages remain separate blocks — never concatenated and never
  an intermediate single-message request. Adoption removes the pending rows
  only in the same transaction as Ledger and Surface advancement, so a crash
  exposes either the complete pending batch or the complete canonical
  adoption; the process-local batch is never the authority.
- The whole drained batch becomes one `FreshInboundTurn`, so the next model
  request reaches at most one Agent Status preparation. That preparation
  samples the clock once, freezes one finite Pre-Status Surface view through
  the Surface head and keyed Ledger hydration, and captures one authoritative
  active-Background snapshot and, when the Todo extension is composed, the
  bounded read-only presentation its owner derives from its committed list.
  Time, Background, Todo, and Code Mode evaluate frozen inputs against one
  finite opportunity set. A
  complete sibling-tool batch marks the independent attempt-local
  `PostToolBatch` member only after its canonical ToolResult batch commits;
  FreshInbound and PostToolBatch may therefore coexist in the next already-
  existing model step. Time refreshes when no visible typed Time generation
  remains or the latest one is at least 30 minutes old; Background refreshes
  when active work exists and no visible typed Background generation remains
  or eight non-AgentStatus model-visible messages follow it. Todo emits only
  when the Todo extension is composed and its committed work is actionable. Its stable key is `active_actionable`, its
  fingerprint is the SHA-256 of the bounded structured presentation, and an
  identical fingerprint is suppressed while fewer than four later newly
  committed first requests of logical primary model steps follow the
  reminder's store-assigned `logical_step_sequence` origin; it is eligible
  again at exactly four, while changed state is eligible at the next
  opportunity. One successful `retry_number == 0` model-turn start advances
  that sequence once. Same-start context/status, RuntimeToolObservation,
  Time, Background, compaction, overflow retries, cancellation, and failed
  starts do not advance it. These conditions only affect the next
  already-existing opportunity: they never schedule or create a model
  request. The canonical Agent Status message carries its generated-at
  instant and admitted module membership as typed durable metadata, so Surface
  reconstruction never parses renderer text.

### Safe boundaries

A safe boundary occurs only after the current turn is structurally complete
(`TurnCompleted`), never between tool results of one turn:

```text
assistant tool call(s)
  ↓
execute every foreground call in existing deterministic order
  ↓
commit the complete canonical ToolResult batch in model call order
  ↓
mark attempt-local PostToolBatch
  ↓
TurnCompleted
  ↓
SAFE BOUNDARY / exactly one mailbox snapshot
```

The frozen event/history boundary is: complete the turn, emit the existing
`TurnCompleted`, snapshot/drain the mailbox, append the drained inbound
messages, then the next normal `TurnStarted` from the next model turn. No
synthetic `TurnStarted` is invented for the drain, and drained messages
never retroactively join the preceding model/tool turn.

### Stop with pending inbound

A successfully assembled model turn with no tool calls does **not**
settle the attempt immediately. After `ModelRequestCompleted`,
`AssistantMessage` commit, and `TurnCompleted`, the safe boundary snapshots the
mailbox:

```text
mailbox empty → existing successful Terminal::Completed → attempt settles
mailbox batch → append the complete batch → do NOT settle → next model turn
```

The final successful model turn's finish reason remains the finish reason
carried by the eventual `AttemptCompleted`. After a tool turn the attempt
already needs another model turn: an empty mailbox takes the existing
tool-result continuation directly (no synthetic user message), and a
present batch is appended before the continuation so the next request sees
tool results plus the inbound messages.

### Cancellation and failure ownership

Attempt cancellation is separate from mailbox ownership, and mailbox
attachment is separate from generic cancellation timing. The mailbox adds
exactly one cancellation rule of its own — **cancellation before selection**:
at a safe boundary, if cancellation is already observable before batch
selection, no drain happens, all pending items stay in the mailbox, and the
attempt settles cancelled. Once a batch has been atomically drained it is
appended synchronously in full — never partially consumed and never requeued
merely because cancellation becomes observable afterwards; the batch stays
canonical exactly once, the mailbox no longer contains it, and the generic
pre-next-turn checkpoint prevents any further model turn. A successful
no-tool turn whose empty snapshot already settled the attempt as
`Completed` is never reopened or reclassified by a later enqueue or
cancellation. Terminal failures (model request failure, malformed tool-call
limit, malformed stream, cancellation before the boundary) settle directly without
draining: pending items remain in the conversation mailbox for later
conversation processing. Idle attempt creation for such later messages is
not implemented in Issue #22.

### Continuation and compaction

An ordinary inbound drain does not clear the pending provider continuation.
Successful incompatible Surface replacement is the only continuation
invalidation boundary: it retires the continuation-owning turn and clears the
continuation exactly once after the semantic commit. A drained batch enters
the Ledger and current Surface before the next projection/compaction, so the
request corresponding to a selected batch always contains that batch.

## Durable child Agents and finite activations

The parent `SubagentRegistry` owns durable child identity and zero-or-one current
activation. An activation uses the ordinary Agent Loop and canonical child
ConversationRuntime. Native `send_message` input follows the same durable inbox
and legal loop boundaries as ordinary input; it is not a second message/result
channel. Before a successful activation seals guidance, `SealRequested` arbitrates
with parent admission under the registry lock, changes the Agent to Stopping and
drains already-admitted FIFO messages before `SealGranted`. If draining reveals
more work, `SealOpen` reopens admission under the owner mutex; the child waits for
`AdmissionReopened` before advancing its next turn. Cancellation prevents reopening.
Active therefore always means message admission remains open. Inactive resumes
through one durable owner reservation with fresh activation identity and the same
frozen child authority. The Admitting phase covers staging until activation control is installed.
`send_message` additionally awaits `DelegateAccepted`, sent after durable child inbound commit, which
proves delivery. A lost acknowledgement reports unknown delivery without replaying
input. Unproven precommit rollback retains the exact reserved target as Unavailable,
including after recovery; it cannot grant a fresh physical activation.
Only `AttemptTerminal::Completed` may seal and reopen one native activation.
Workflow-owned, orphaned, Cancelled and Failed attempts (including TimedOut and
LimitExceeded) finish at their first terminal. FIFO guidance that won parent
admission is durably accepted before closure; pending guidance after failure
belongs to the child inbox for a later explicit activation, not another turn of
the failed activation. The pre-activation turn gate in
`into_subagent_child_with_route()` closes turns before `activate()`; historical
guidance cannot start a request before Delegate supplies this activation's input.

See [Jobs and continuable Agents](jobs-and-agents.md) for exact boundaries.

## 10. Unsupported behavior (non-goals)

The M3 loop does not implement: multi-agent execution, agent delegation,
long-term memory, RAG, provider fallback routing or load balancing,
workflow/DAG engines, scheduling, distributed execution, a persistent
event store, plugin marketplaces, conversation summarization, parallel tool
scheduling, idle-conversation attempt scheduling, mailbox persistence, or
background execution. Anthropic server-side fallback blocks remain
unsupported at the adapter boundary and surface as a terminal `Unsupported`
model failure.

## Trace is downstream presentation

The optional [native Trace projection](trace.md) reads the Ledger, immutable
Request Snapshots and execution facts after their owners commit them. Logical
Steps and actual request ordinals come from native `RequestIdentity`. Trace is
never consulted by the Agent Loop, recovery, cancellation, Tool dispatch or
settlement. Removing the Web Trajectory view removes only presentation.

### Historical generation timing

The Agent Loop deliberately pairs a monotonic reading with the exact UTC value
supplied to `commit_model_turn_start` inside cancellation/start arbitration,
immediately before the transaction. Successful commit makes the start fact
exist; the supplied timestamp defines its timeline origin. Only a newly committed
start retains that pair. An idempotent receipt never gets a new timing origin.
The immutable Request Snapshot and start event still commit atomically, and
provider dispatch still follows commit and durable reconstruction/verification.

Each dispatched request owns `GenerationTiming` from its adapter dispatch
frontier. It measures `dispatch_after_start_ms` from the retained start origin,
then first/last non-empty normalized output and provider terminal offsets from
dispatch. Empty deltas, usage and framing do not count as output. Completion or
failure observations freeze the terminal offset before stream draining or
publication; failures without such an observation use native failure settlement.
The accumulator is taken once and persisted as compact request-owned
`GenerationEvidence` with that request's terminal fact. Retries own new evidence.
No per-token Journal, canonical Assistant timing or recovery authority is added.

TTFT is **dispatch → first output**, generation is **first output → provider
terminal**, and request duration is **paired durable start → provider terminal**.
Throughput requires output usage and a positive first-output-to-terminal interval.
Canonical Assistant acceptance remains a distinct later commit. Trace projects
request-relative phase offsets only when the measured start/dispatch bridge
exists; the browser never stretches dispatch-origin metrics onto a Journal wall
span. Missing evidence stays unknown after reopen; current clocks are irrelevant.

This is a deliberate deviation from pinned Harness TTFT (**step start → first
token**). rustX keeps its stronger dispatch-origin metric because durable start,
reconstruction and actual dispatch are separate native boundaries. See
[the exact timing contract](trace.md#generation-clock-contract).

### Parent death and physical containment

Parent loss does not authorize another child turn or fabricate a human interaction
outcome. Pending interaction waiters receive ControlLost before runtime shutdown
cancels and settles the enclosing native owners. A Quiescent child may leave an
exact incarnation receipt; recovery combines it with exclusive lease release and
durably records physical proof. The logical Interrupted outcome remains unknown.

## Final semantic request admission

`finalize_model_turn` is the mandatory adapter preflight boundary for each new logical
input version: initial input, post-compaction input, overflow recovery and semantic
correction all pass it. Preliminary `stage_model_turn` reconciles native continuation
coverage on a detached request, but has no start or dispatch authority. Finalization
validates the complete deterministic translation after all media and carryover changes,
then freezes exact input and preserves compiled occurrence associations. A retired
continuation installs in hot state only after replay validation and freeze succeed.
Canonical signed/encrypted output is never changed to satisfy replay.

A deterministic incompatibility settles as an explicit runtime compatibility failure,
without a started Snapshot, `ModelRequestStarted`, provider invocation, canonical
Assistant output or partial request-owned Context. An already committed compaction
remains independently valid if the subsequent request is incompatible. The existing
cancellation start gate remains the sole request-start arbitration point.

`retry_frozen_model_turn` bypasses semantic finalization: it reuses the current validated
input, assigns distinct physical request/snapshot/publication identities, and changes
neither contributors nor media nor continuation. Authorized semantic recovery finalizes
its new input through the same preflight boundary before replacing the current version.

Wire Tool correlation is adapter-owned encoding of deterministic request-local occurrence
labels. The shared correlation encoder and frozen associations use `wire_labels`;
canonical IDs and physical execution occurrences remain unchanged. Older repeated generic
calls may receive synthetic labels, while the latest accepted output retains its native
ID for continuation. A complete encrypted native output that would need editing is
rejected before start. Stored Responses transmits the uncovered suffix; covered input
associations remain historical evidence, rather than claims of retransmitted fields.

Responses continuation coverage is also part of adapter-owned wire planning. Fully
covered associations have no explicit wire ID in the new request (`wire_id: null`).
Stored continuation associates transmitted results with the accepted output's native
IDs; stateless continuation labels only the replayed output and uncovered tail. Full
explicit history uses the complete label plan. Snapshot freezing/reconstruction validates
this same neutral adapter plan. Duplicate unresolved raw IDs cannot be disambiguated by
serialized protocol fields and fail before encoding or request start. The nullable
observation field requires App Server v49 / Runtime Client v70; no old reader is retained.
