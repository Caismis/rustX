# Reading and settling a question

The clients read a request by its Conversation and Interaction ID, reply by
callback ID and recover a committed answer by tool occurrence.

| Identity | Reader or writer | Lifetime |
| --- | --- | --- |
| Conversation and Interaction ID | `item/interaction/valueRead` selects the immutable request through the current root or child route. | The coordinator must still own the request. A display checkpoint can expire independently. |
| JSON-RPC callback ID | The subscriber replies once to that delivery. A late resolution can retire only that ID. | Disconnect, replacement or resolution retires the delivery. The server offers still-live requests to a new subscriber. |
| Original tool occurrence | [Native wait](../../../src/runtime/interaction.rs) and [SQLite transaction](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/wait.rs) commit the questionnaire decision and task state together. | Re-entering the same executable occurrence can consume the committed answer. An approval audit cannot restart an effect. |

[Roam](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/apps/roam/src/things/request-store.ts#L249)
stores the question under a request ID. Its
[delivery](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/apps/roam/plugins/sessions/request-delivery.ts#L102)
uses a stable submission key with
[Pi Durable](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/submissions.ts#L230).
rustX already has a durable occurrence for an executable question.
Answering it creates no new user message or delivery queue.
[Codex](https://github.com/openai/codex/blob/968b7400427309832ef8574308d3b51673a34d49/codex-rs/app-server/src/request_processors/thread_lifecycle.rs#L1415)
replays outstanding requests to a connection. This repairs delivery while
the runtime still owns the wait.

## Read cost

The [baseline](baseline.md) alternated between two bodies and still lacked
one after eight reads. Run the [simulated client](../../../web-console/test/session-cost.test.ts)
with the command in the [measurement guide](README.md). Each visit issues
two concurrent demands for the same body. All fixtures fit in one range.

| Deferred questions per session | Sessions | Visits | Page calls | Value calls | Sessions with every body |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 8 | 0 | 1 | 1 |
| 2 | 1 | 16 | 0 | 2 | 1 |
| 3 | 1 | 24 | 0 | 3 | 1 |
| 2 | 50 | 800 | 0 | 100 | 50 |

The last row runs independent simulated sessions in sequence. Client time
at p95 was 0.172 ms per visit on the development host. It excludes the
network, browser layout and runtime. The original #776 probe spent 400 page
calls and 400 value calls across 50 sessions with eight selection rounds.
That probe stopped each round at the first missing body.

The shared client reader retains at most 16 MiB of encoded deferred bodies
per connection, charged by the actual wire source length. This bound excludes
drafts, inline callbacks, decoded object overhead and in-flight reads.
Two bodies just above 8 MiB evict the colder one. Reopening starts at byte
zero under the same request identity. Revocation during a range drops the
partial result. The 4096-byte inline threshold applies to small
questionnaires. Larger reads advance by at most 65,536 bytes per call.

An approval above the cache budget opens one range at a time. A replay of
the [native large argument](../../../src/runtime/interaction/source.rs)
with three million repetitions of `α🙂` took 275 data ranges for 18,000,631
bytes. The reader checks execution, mode, approval mode and tool ID against
the source once at the start of this paged read. This cost four extra field
reads. The 15,000,631-byte case used 229 data ranges and zero extra reads.
Concatenating the decoded pages reproduced the source byte for byte. Neither
client retained the whole approval. Web offers the next range and a return
to the start. The terminal also reads individual fields.

## Failure checks

- [Web](../../../web-console/test/interaction-reading.test.tsx) switches
  among three forms, delivers replies in reverse order, retires a request
  halfway through a read and checks explicit retry after an error. It
  restores focus, the text selection and the unsent draft after releasing
  a background view or reconnecting to the same question.
  Sending a callback reply leaves it pending without a checkpoint refresh.
  [Reconnect](../../../web-console/test/client.test.ts) covers both a still
  pending callback and a committed answer whose resolution was lost.
- [TUI](../../../tui/test/hitl.test.ts) keeps the draft across body eviction
  and [dismissing a sibling](../../../tui/test/composer-app.test.ts).
  Paging a four-request queue at 80 by 16 reaches all 37 detail rows.
  Esc dismisses a workflow review without submitting it. A sent approval
  stays disabled when the user reopens the same delivery.
  A new delivery of the same ref starts with a fresh draft and a default
  Deny choice. [Callbacks](../../../tui/test/server-callbacks.test.ts) reject
  a second reply and retain the replacement after a late resolution.
- [Installed App Server](../../../tests/process/app_server/code_mode_permissions/contracts.rs)
  reads a deferred UTF-8 question in 997-byte ranges while a second subscriber
  connects. Two distinct answers race. The result contains one winner, and
  a later read reports `interaction_not_pending`. The same suite restarts
  parked and direct calls and checks their sibling writes and results.
- [Process death](../../../tests/boundary/durable/process_death/conformance.rs)
  distinguishes a decision rolled back before commit from one recovered
  after commit. A separate approval witness forbids historical permission.

The body path no longer uses `conversation/checkpointPage`,
`conversation/checkpointValueRead`, a selected offset, or a single detail
slot. Display summaries can still list pending headers. Background attention
and replacement of the display stream are tracked in #780 and #777.
