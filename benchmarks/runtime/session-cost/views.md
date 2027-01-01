# Current conversation views

A display registration needs the newest state for its branch. A missed
frame can hide a few intermediate tokens. It cannot decide whether a tool
ran, a message was accepted or a question was answered.

| Consumer | What it can skip | How it catches up |
| --- | --- | --- |
| Web, TUI and native root subscriptions | Interim display states | Apply the newest authorized view. Reconnect with a fresh checkpoint and subscription. |
| Child inspection, including nested agents | Interim child progress | Match the child conversation and activation. Read the current child state and its durable history. |
| Transcript, Trace, workflow inspection and tool details | Display frames between two reads | Read committed entries by position within the authorized prefix. Use the original occurrence for a tool. Follow explicit continuations across a history gap. |
| Live text and foreground activity | Smaller prefixes from the same stream | Read the missing suffix. A replacement or truncation retires outstanding reads. The committed message takes over by identity. |
| Jobs, agent lists, workflows, model, context and configuration | Intermediate projections | The source owns its current version and pages. A change to a different collection cannot evict the requested page. |
| Pending control and external effects | No accepted work | Read [the pending wait](interactions.md), [receipt or outcome](acceptance.md). Only the native execution owner can settle it. |
| Auxiliary output and client-provided tools | No delivery through a disposable frame | The auxiliary channel and tool broker retain their own correlation, admission and teardown. |

## Publication and delivery

[Pi Durable](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/docs/spec.md#L6724)
separates conversation views from execution. The [Roam window merger](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/apps/roam/plugins/transcript/conversation-model.ts#L56)
combines visible history. [Codex resume](https://github.com/openai/codex/blob/968b7400427309832ef8574308d3b51673a34d49/codex-rs/app-server/src/request_processors/thread_lifecycle.rs#L1105)
rejoins an existing thread. Here the [projection](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/src/runtime_client/projection/publication.rs)
publishes one immutable seed. [Registration and selection](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/src/runtime_client/projection/subscription.rs)
share its lock. A reader selects the latest version and advances its own
cursor to the selected version before releasing the lock. A racing commit
remains visible to the next poll. Readers share the materialized view.

The [App Server](../../../src/app_server/registration.rs) hands off one view
per registration at a time. After the first accepted view, a fixed 33 ms
interval lets multiple updates share the next display frame. New arrivals
cannot postpone the deadline. A blocked writer retains one candidate.
The connection queue holds at most 32 records of up to 1 MiB each. A write
has a ten-second deadline. The display target is 768 KiB.

The server dropped the display ring, contiguous replay, retained base
cursors, live page revision index, transition copies and relative list edits.
Both clients dropped their pending registration buffers. The current
registration and execution identity fence obsolete deliveries before the
clients examine the version. A failed publication wakes its readers for a
new view or ends the observation explicitly.

## Bounds and checks

The transcript caches hold at most 512 committed items and 8 MiB per active
history. The TUI reserves a separate place for the active response. It reads
up to 64 KiB per live block automatically, 128 KiB across blocks.
Web keeps at most 32 recently hidden transcripts, 1 MiB each and 16 MiB
combined. The shared byte reader limits all its caches in one client to
64 ranges of 64 KiB, four running reads and 32 waiting reads.

- The [projection tests](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/src/runtime_client/projection/tests.rs)
  hold a stalled reader across 4,100 updates. The healthy reader sees the
  latest view, intermediate owners are released and the stalled reader
  needs one wake to catch up.
- The [connection tests](../../../tests/scripted/app_server/protocol/attachment.rs)
  gate a provider, withhold the first delivery through settlement and cancel
  two polls during the display interval. The final view matches the quiet
  native checkpoint. The [full queue test](../../../tests/scripted/app_server/outbound_backpressure.rs)
  fills the transport with mandatory notifications and checks cancellation
  and a second conversation on the same connection.
- The [cross-client test](../../../web-console/test/bounded-observation-native.test.ts)
  compares original bytes and settlement through two connections. The
  [Web](../../../web-console/test/deferred-content.test.tsx) and
  [TUI](../../../tui/test/bounded-observation.test.ts) tests exercise
  truncation, replacement and range limits. The [render measurements](../../../docs/performance-current.md)
  record bytes, reads, row identity and scroll behavior.

## Holding a page through 32 turns

Run the [held read](README.md) with one session, 32 turns and the ordinary
binary. The driver keeps the initial empty interaction page and reuses its
source after the last turn. Neither run changed the interaction collection.

| Run | First read after settlement | Notifications | Wire bytes | Server CPU | Elapsed |
| --- | --- | ---: | ---: | ---: | ---: |
| [Baseline](baseline.md) | `read_cut_expired` | 535 | 1,132,307 | 2.93 s | 2.99 s |
| Current views | Success | 211 | 2,088,777 | 2.75 s | 3.51 s |

Both runs issued 32 provider requests. The new client read the original page
at view 401 without retrying. It also recovered the original 36 message bytes
and 13,454 request bytes and checked eight detail fields. The first prototype
sent 17,085,056 bytes. Removing duplicate binding lists and tool schemas and
sharing one display frame across nearby updates brought that down to 1.84
times the baseline. Self-contained views still cost more wire bytes. These
are single local samples and the timings include scheduling noise.

## Client pressure

With 3,200 request records and no conversational messages, one Web gesture
fetched 99 pages and kept all 3,200 summaries (3,800,281 JSON bytes). The
same gesture now reads four older pages and keeps 160 records including
the original page (190,456 bytes). The reader can continue from the oldest
position. A [gap test](../../../web-console/test/trace-cache.test.ts)
exercises eviction, a live append and a later fill. The [TUI test](../../../tui/test/native-views.test.ts)
pages backward to 512 committed items during an active reply. It checks
that the reply stays visible and evicted history remains reachable.
