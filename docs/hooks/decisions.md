# Lifecycle hook architecture decision records

These decisions extend the [lifecycle hooks](../configuration.md#lifecycle-hooks) of a rustX Conversation.

```mermaid
flowchart TD
    Input[Accepted input] --> Step[New primary logical model step]
    Step --> Before[BeforeModelRequest]
    Before --> Prepare[Prepare request and freeze snapshot at model start]
    Prepare --> Model[Call model]
    Model -->|Retry within this step| Reuse[Reuse accepted context]
    Reuse --> Prepare
    Model -->|Tool calls| Tools[Settle tool batch and run PostToolUse]
    Tools --> Step
    Model -->|Final answer| Answer[Commit Assistant and TurnCompleted]
    Answer --> Stop{Stop and completion decision}
    Stop -->|Continuation or accepted steering| Step
    Stop -->|Complete| Done[Commit AttemptCompleted]
    Done --> After[Run matched AfterRun handlers]
    After --> Ready[Release next Attempt for admission]
```

The diagram follows a successful Attempt. Cancellation and failure bypass `AfterRun`. A retry gets its own request snapshot even when it shares the preceding request's context.

## ADR 001 · BeforeModelRequest supplies temporary context for a logical model step

**Accepted · 2026-12-31 · Request preparation**

A tool can change the environment after the Human submits a prompt. The next model step may need a fresh project constraint or a relevant memory. Appending each lookup to conversation history would keep obsolete values in later turns. Running the lookup again on transport retry could change the answer to the same question halfway through a step.

Add **`BeforeModelRequest`** during preparation of each new primary logical model step, including a step following a tool batch or a `Stop` continuation. A handler may supply bounded text for that step or contribute nothing. It has no authority to block execution, rewrite messages, alter tools or system instructions, or schedule another request.

The [Context Engine](../context-engine.md#exact-frozen-input-and-composed-retries) owns attribution, ordering, placement and budget. Keep accepted text as request-only data outside canonical conversation history. Freeze the exact model-visible contribution and its position in the request snapshot so historical inspection can reconstruct the request without calling the handler. A failed optional lookup leaves a diagnostic and contributes nothing. Existing cancellation, validation and durable commit rules still apply.

Pi Roam [registers hooks on the generation task](https://github.com/earendil-works/pi/blob/58ac65df2476a35430267a9d0c77fb9f9cb9a5a4/apps/roam/plugins/providers/cache-warming.ts#L140-L153). Pi Durable's [beforeRequest](https://github.com/earendil-works/pi/blob/58ac65df2476a35430267a9d0c77fb9f9cb9a5a4/packages/durable/src/harness/types.ts#L1179-L1185) lets a plugin transform the messages for one request attempt, including recovery. Its [generation task](https://github.com/earendil-works/pi/blob/58ac65df2476a35430267a9d0c77fb9f9cb9a5a4/packages/durable/src/harness/generation.ts#L311-L329) keeps the original conversation view separate. Adopt that separation. In rustX, the [logical step](../native-context-contributions.md#ownership-and-boundaries) owns the accepted contribution. Retries, overflow compaction and recovery of an admitted step reuse it. A new step may sample fresh data.

For example, if a lookup returns revision 7 and the provider times out, the retry still sees revision 7. A subsequent step after a tool call may see revision 8. Neither lookup creates a Human message.

## ADR 002 · AfterRun observes a completed Attempt

**Accepted · 2026-12-31 · Completion**

A memory service needs the final exchange. The Assistant message alone is insufficient evidence of completion because `Stop` may request another turn and Human steering can still win. Publishing that intermediate answer as the outcome could produce two conflicting memory entries.

Add **`AfterRun`** for one successfully completed Conversation Attempt. A run here means one Attempt, which may span several model turns and tool batches. The durable `AttemptCompleted` commit establishes eligibility. A Session can have many such completions. A Fleet Run has its own lifecycle.

`Stop` retains the decision to request continuation. `AfterRun` observes the committed outcome for work such as recording a memory or updating usage statistics. It cannot inject context, continue the Attempt, change its outcome or undo completion. Record handler failures separately. A failed or cancelled Attempt produces no `AfterRun` occurrence.

Follow Pi Durable's [afterRun contract](https://github.com/earendil-works/pi/blob/58ac65df2476a35430267a9d0c77fb9f9cb9a5a4/packages/durable/src/harness/types.ts#L1223-L1231) for the distinction between an answer that continues and a settled run. Pi Roam uses this boundary to [archive a marked Session once its run has answered](https://github.com/earendil-works/pi/blob/58ac65df2476a35430267a9d0c77fb9f9cb9a5a4/apps/roam/plugins/sessions/archive-own.ts#L99-L117). Pi Durable [tracks requested child tasks](https://github.com/earendil-works/pi/blob/58ac65df2476a35430267a9d0c77fb9f9cb9a5a4/packages/durable/src/harness/generation.ts#L389-L411) while the conversation remains busy. ADR 005 adopts this ordering for the Conversation's next Attempt.

For example, an answer followed by `continue_once`, a revised answer and successful completion produces one `AfterRun` occurrence per matched rule. Recovery must preserve that occurrence's identity. An external service may still need to deduplicate writes if the process stops after sending a request and before recording its result.

## ADR 003 · Expose a bounded view of the current Attempt to Root hooks

**Accepted · 2026-12-31 · Scope and protocol**

Enable `before_model_request` and `after_run` for the primary Agent Loop of a Root Conversation. Keep the [existing child selection](../agent-profiles.md), Workflow, auxiliary execution and Summary paths unchanged. An internal retry, replay, Trace read or historical fork creates no new occurrence. A new Attempt in a fork uses its own rules. This scope keeps a parent’s hook from receiving a child’s private exchange or recursively running during compaction.

Use the existing [rule order, Command and MCP transports, deadlines and Workspace grants](../configuration.md#lifecycle-hooks). Both phases accept exact phase selection only. Reject `tool_id`. Freeze enabled rules and targets for each occurrence, and recheck authorization before dispatch. A disabled rule or changed authority cannot dispatch a pending handler. Every handler sees the same event data apart from its own run identity. MCP arguments may reference only the fields of that phase.

| Version 1 event fields | Meaning |
| --- | --- |
| `version`, `phase`, `conversation_id`, `attempt_id`, `turn_id`, `run_id` | Version `1`, phase name and opaque string IDs. `turn_id` identifies the logical step or final turn. `run_id` is the stable Hook run ID for this rule. |
| `user_message_id`, `user`, `user_truncated` | Latest Human message selected for this Attempt at the boundary, including steering adopted for this step. Supply its ID, text prefix and truncation flag. With no such message use `null`, `""`, `false`. |
| `assistant_message_id`, `assistant`, `assistant_truncated` | `after_run` only. Final committed Assistant ID, text prefix and truncation flag, following `Stop` conventions. Use the same empty values if no final message exists. |
| `finish_reason` | `after_run` only. Use `stop`, `tool_calls`, `length`, `content_filter`, `refusal` or `other`. Omit provider-specific detail. Completion records how execution ended and implies no technical success. |

Select the Human message by native source and adoption order. Use the selected revision even when its text equals a previous submission. Never fall back to another Attempt. Include only plain text blocks in source order, concatenated without separators. Limit each prefix to 8 KiB of UTF-8 on a character boundary, as in [Stop](../../src/agent/execution/stop_hooks.rs). Exclude queued input, other messages, attachments, tool data, reasoning, instructions and previous hook contributions. The event limits what rustX sends. A command still has the execution access of its authorized Client.

Both phases accept the following acknowledgment. Only `before_model_request` may also return one `additional_context` string inside `result`.

```json
{"version":1,"result":{"decision":"observe"}}
```

```json
{"version":1,"result":{"decision":"observe","additional_context":"Project revision 7 requires a second review."}}
```

An absent or blank string contributes nothing. Reject unknown fields, wrong types, other decisions and unsupported versions as handler failures. An invalid reply, an unavailable target or a timeout contributes nothing and leaves later rules eligible within the shared budget. The same restrictions apply to Command stdout and MCP `structuredContent`.

## ADR 004 · Budget and trace the context actually sent to the model

**Accepted · 2026-12-31 · Context and observability**

Apply the existing 64 KiB [transport bound](../../crates/execution-protocol/src/process.rs) to each serialized event, resolved MCP argument object and reply. An oversized event or argument prevents dispatch. An oversized reply fails the handler. Preserve the existing separate stdout and stderr bounds. Keep the phase default of 30 seconds. Each handler gets the minimum of its own deadline, the remaining phase budget and one hour. Start the phase clock at reservation and charge downtime on recovery.

Treat the contributions as optional, untrusted data. Render each with its scoped rule ID in the request-only portion at the end of the assembled primary input, after complete tool batches and existing native context. Give it no canonical message ID or instruction authority. Use the frozen model's token accounting, including the source label and framing. Adopt the following initial limits to bound the cost of repeated lookups.

- Allow up to 2,500 tokens per contribution and `min(8000, floor(H / 10))` tokens across the step, where `H` is the [hard input limit](../context-engine.md#default-summary) after output reserve and safety margin.
- Fit the ordinary request first. Admit whole contributions in rule order from remaining capacity. Skip one that exceeds a limit and try the next. Never evict history, displace required input or trigger compaction to fit optional text.
- Freeze accepted text once per logical step. A transport retry reproduces the same projection. If authorized compaction or correction reduces available space, drop whole contributions from the end until the request fits. Freeze that projection for its retries. Never resample or add previously omitted text within the step.

Use the existing [Hook Trace](../trace.md#lifecycle-hooks) record for phase, rule, run ID, timing, backend outcome and disposition. Link it to the Attempt and turn. Link every committed request snapshot to the run IDs it considered, reporting inclusion or omission, reason, rendered bytes and token cost per contribution. A result recorded before cancellation has no request link unless model start committed. Show exact sent text through bounded request inspection and keep raw backend evidence in its existing field reads. `AfterRun` links to completion and has no model input cost.

## ADR 005 · Settle AfterRun before starting the next Attempt

**Accepted · 2026-12-31 · Delivery and recovery**

A new request may read the memory that the previous answer just produced. Follow Pi Roam's ordering in ADR 002. Publish the completed answer promptly and keep only that Conversation busy until its matched handlers settle. Preserve explicit queue operations and their order. Do not steer a completed Attempt or start a new one while this work is pending. A caller that requires immediate start or steering receives the existing busy or closed response. Other Conversations proceed independently.

Reserve the frozen `after_run` plan and start its budget in the same durable transaction that commits `AttemptCompleted`, including completion through `Stop`. No completion means no reservation. Run handlers in rule order outside the transaction. With no eligible rules, release the Conversation immediately. A handler failure cannot roll back the answer. A store failure retains the existing durability failure behavior.

```mermaid
sequenceDiagram
    participant A as Agent Loop
    participant D as Durable Store
    participant H as AfterRun handler
    participant Q as Conversation queue
    A->>D: Commit completion and reserve AfterRun together
    D-->>A: Publish completion
    Q->>Q: Hold queued input for the next Attempt
    A->>D: Claim the rule before dispatch
    A->>H: Send frozen event with run_id
    H-->>A: Observe
    A->>D: Record outcome and settle the rule
    A->>Q: Admit next Attempt after all rules settle
```

Use the existing [durable claim states](../../crates/rustx-durable/src/hooks.rs) for both phases. Reserve `before_model_request` once per Conversation, Attempt and logical turn before handler dispatch. Reserve `after_run` once per Conversation and Attempt. The frozen rule ordinal identifies one run within its occurrence. External consumers can deduplicate by `(conversation_id, run_id)`.

For `before_model_request`, keep successful contributions in `ResultRecorded` until the model-start transaction commits their dispositions with the first request snapshot. A rollback leaves the recorded results available if the same step resumes. If cancellation or replacement wins before start, settle them as displaced without creating a snapshot. After start, reconstruct input only from the frozen snapshot.

| State on recovery | Action for a still eligible occurrence |
| --- | --- |
| `Pending` | Dispatch only within the original remaining budget and current authorization. Otherwise settle with the reason for skipping. |
| `DispatchClaimed` | Fence the old owner and record `OutcomeUnknown` under the [existing recovery rule](../../crates/rustx-durable/src/sqlite/hooks.rs). Never resend the external call. |
| `ResultRecorded` | Reuse the recorded result and finish settlement without dispatch. |
| `Settled` | Preserve the disposition and skip dispatch. |

This policy permits a missed external write if a crash follows a claim. It avoids silently duplicating a write when the reply was lost. There is no automatic retry of a failed or uncertain handler. Abandon outstanding request preparation when its step is displaced or cancelled. Preserve an already committed completion and its `AfterRun` obligation through restart.

On shutdown, stop new claims, cancel active handlers and drain their execution owners using the existing Command and MCP cleanup paths. Record known outcomes or uncertainty. Unclaimed work survives an ordinary close and is reconciled before the next Attempt on reopen. Explicit Session deletion retires pending work without dispatch and follows [owner retirement](../session-deletion-ownership.md). An expired budget or unknown remote outcome never substitutes for local cleanup.

## Verification

The [Agent Loop tests](../../src/agent/execution/observers/tests.rs) capture requests across a timeout and a Stop continuation. The [queue test](../../src/runtime/conversation_runtime/attempt/tests/observers.rs) holds the external write open after publication. The [SQLite completion tests](../../crates/rustx-durable/src/sqlite/final_settlement_tests.rs) and [claim tests](../../crates/rustx-durable/src/sqlite/hooks/tests.rs) exercise rollback, fencing, and reopen. The [process-death tests](../../tests/boundary/durable/process_death/conformance.rs) kill a writer before and after dispatch claims and after result recording. The [Trace tests](../../crates/rustx-durable/src/sqlite/observation_request/input_tests.rs) compare run IDs, dispositions and frozen text. The [budget tests](../../src/context/hook_context.rs) check whole-item limits. See [Trace](../trace.md#lifecycle-hooks) for the recorded evidence.

## Scope of these decisions

Keep the five existing hook reply contracts unchanged. Persistent keyed prompt sections and a built-in memory store are outside this change. An authorized handler may use an external memory service. No new phase can rewrite the transcript, select a model role or grant tool access.
