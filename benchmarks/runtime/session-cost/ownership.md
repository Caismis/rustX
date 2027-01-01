# Multi-session ownership

Each row names the owner that must answer a read or decide a write. A
display update can advertise a change without granting access to its source.

| Fact | Authority and identity | Commit and reader | Invalidation and restart |
| --- | --- | --- | --- |
| [Committed history](history.md) | SQLite lineage and entry or ledger position in the original conversation, scoped to the selected branch prefix | The committing transaction fixes the prefix. History and trace readers resolve the authorized branch before reading an occurrence and block. | A new entry leaves old bytes intact. Recheck access and existence on a new request. Rebuild pages from the store. |
| [Frozen request](long-context.md) | Request ID, saved branch range, checkpoint and explicit input items | The start transaction binds the ordered input to the journal event. Snapshot and archive readers verify its bytes. | A new activation, shorter cut or epoch change discards the active history digest. Reopening uses the original activation. |
| [Request inspection](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/observation_request/frozen_read.rs) | The frozen request and the outcome visible at the caller's cut | An authorized reader resolves a message range or materializes one complete detail. | A different conversation, database or write invalidates the reader's reusable prefix and rendered ranges. Every fragment still checks the start and access. |
| [Submitted input](acceptance.md) | Conversation, channel and correlation in SQLite submissions | Acceptance records message identity and sequence. An authorized client reads the receipt by input ID. | Reconcile a lost reply without resubmitting. A different payload cannot take over an accepted ID. |
| [Questionnaire](interactions.md) | Native pending wait and its original invocation | The native questionnaire transaction selects one decision. The client reads a bounded header and the specific body. | Retire that body's controls on settlement or replacement. Reopen the original executable wait from durable state. |
| [Effects](acceptance.md) | Native execution owner, task and recorded outcome | Authorize each actual invocation. Persist effect intent before dispatch and record the outcome at settlement. | Detach changes no execution. Recovery reuses known results and blocks unknown external outcomes. An audit row cannot authorize another execution. |
| Attention | Current thread status and session directory | The residency owner publishes changes for the affected identity. The directory reader refreshes after a gap. | Retirement ends the old observer. A delayed result must match the current instance. |
| [Navigation](visibility.md) | User selection, draft, reading anchor and pin | The client stores navigation independently of runtime ownership. | Losing a registration discards its display. Keep drafts and pending actions within the same authority. |
| Tool provider | A connected handler opts into one running Thread incarnation. | The broker shares the same Host Tool delivery with the display on this connection. | Detaching the display keeps the provider. Retirement or a change of server authority ends it. No display or provider pins work after disconnect. |
| [Live display](views.md) | Current authorized branch, runtime incarnation and stream | Register and capture coherently. A viewer can read the current bounded view and exact stream ranges. | Replace obsolete progress. Rejoin from the current state after a gap. Retire superseded streams and preserve committed history. |

At the #765 baseline, live page admission still checks display retention,
the Web client stores one deferred interaction body, inactive controllers
can survive an eviction, and each status observer follows the registry.
The owning issues are #775, #776, #780, #781 and #777. Issue #778 covers
durable acceptance and recovery. The [baseline](baseline.md) records the
observable failures before those changes.
