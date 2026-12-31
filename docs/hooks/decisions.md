# Lifecycle hook architecture decision records

These decisions extend the [lifecycle hooks](../configuration.md#lifecycle-hooks) of a rustX Conversation. Both phases are pending implementation. The configuration reference describes the phases available today.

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
    Done --> After[AfterRun]
```

The diagram follows a successful Attempt. Cancellation and failure bypass `AfterRun`. A retry gets its own request snapshot even when it shares the preceding request's context.

## ADR 001 · BeforeModelRequest supplies temporary context for a logical model step

**Accepted · 2026-12-31 · Request preparation · Pending implementation**

A tool can change the environment after the Human submits a prompt. The next model step may need a fresh project constraint or a relevant memory. Appending each lookup to conversation history would keep obsolete values in later turns. Running the lookup again on transport retry could change the answer to the same question halfway through a step.

Add **`BeforeModelRequest`** during preparation of each new primary logical model step, including a step following a tool batch or a `Stop` continuation. A handler may supply bounded text for that step or contribute nothing. It has no authority to block execution, rewrite messages, alter tools or system instructions, or schedule another request.

The [Context Engine](../context-engine.md#exact-frozen-input-and-composed-retries) owns attribution, ordering, placement and budget. Keep accepted text as request-only data outside canonical conversation history. Freeze the exact model-visible contribution and its position in the request snapshot so historical inspection can reconstruct the request without calling the handler. A failed optional lookup leaves a diagnostic and contributes nothing. Existing cancellation, validation and durable commit rules still apply.

Pi Roam [registers hooks on the generation task](https://github.com/earendil-works/pi/blob/58ac65df2476a35430267a9d0c77fb9f9cb9a5a4/apps/roam/plugins/providers/cache-warming.ts#L140-L153). Pi Durable's [beforeRequest](https://github.com/earendil-works/pi/blob/58ac65df2476a35430267a9d0c77fb9f9cb9a5a4/packages/durable/src/harness/types.ts#L1179-L1185) lets a plugin transform the messages for one request attempt, including recovery. Its [generation task](https://github.com/earendil-works/pi/blob/58ac65df2476a35430267a9d0c77fb9f9cb9a5a4/packages/durable/src/harness/generation.ts#L311-L329) keeps the original conversation view separate. Adopt that separation. In rustX, the [logical step](../native-context-contributions.md#ownership-and-boundaries) owns the accepted contribution. Retries, overflow compaction and recovery of an admitted step reuse it. A new step may sample fresh data.

For example, if a lookup returns revision 7 and the provider times out, the retry still sees revision 7. A subsequent step after a tool call may see revision 8. Neither lookup creates a Human message.

## ADR 002 · AfterRun observes a completed Attempt

**Accepted · 2026-12-31 · Completion · Pending implementation**

A memory service needs the final exchange. The Assistant message alone is insufficient evidence of completion because `Stop` may request another turn and Human steering can still win. Publishing that intermediate answer as the outcome could produce two conflicting memory entries.

Add **`AfterRun`** for one successfully completed Conversation Attempt. A run here means one Attempt, which may span several model turns and tool batches. The durable `AttemptCompleted` commit establishes eligibility. A Session can have many such completions. A Fleet Run has its own lifecycle.

`Stop` retains the decision to request continuation. `AfterRun` observes the committed outcome for work such as recording a memory or updating usage statistics. It cannot inject context, continue the Attempt, change its outcome or undo completion. Record handler failures separately. A failed or cancelled Attempt produces no `AfterRun` occurrence.

Follow Pi Durable's [afterRun contract](https://github.com/earendil-works/pi/blob/58ac65df2476a35430267a9d0c77fb9f9cb9a5a4/packages/durable/src/harness/types.ts#L1223-L1231) for the distinction between an answer that continues and a settled run. Pi Roam uses this boundary to [archive a marked Session once its run has answered](https://github.com/earendil-works/pi/blob/58ac65df2476a35430267a9d0c77fb9f9cb9a5a4/apps/roam/plugins/sessions/archive-own.ts#L99-L117). Pi Durable [tracks requested child tasks](https://github.com/earendil-works/pi/blob/58ac65df2476a35430267a9d0c77fb9f9cb9a5a4/packages/durable/src/harness/generation.ts#L389-L411) while the conversation remains busy. Whether rustX waits for that work before accepting the next Attempt remains open.

For example, an answer followed by `continue_once`, a revised answer and successful completion produces one `AfterRun` occurrence per matched rule. Recovery must preserve that occurrence's identity. An external service may still need to deduplicate writes if the process stops after sending a request and before recording its result.

## Open decisions

- Define the bounded event fields, reply schemas, budgets and Trace presentation for both phases. Decide which execution scopes can enable them and what conversation data each handler may read.
- Specify `AfterRun` delivery, recovery of uncertain external outcomes, shutdown and ordering relative to queued input.
- Consider persistent keyed context, changes to existing hook replies and memory storage separately. These records commit only to the two lifecycle phases above.
