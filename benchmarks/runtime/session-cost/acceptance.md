# What survives a lost connection

A client that loses a reply can look up a committed input, read a settled
tool result or rejoin a live question without receiving another display
event. A JSON-RPC ID only pairs a reply with a request on one connection.

## Commands and receipts

The [connection](../../../src/app_server/connection.rs) checks the attachment,
Conversation and runtime incarnation. [Admission](../../../src/app_server/connection/runtime.rs)
checks control authority again after asynchronous input checks. A new
attachment must use its own target to recover a receipt.

| Command and authority | Durable key and commit | Reply, publication and restart |
| --- | --- | --- |
| Session submission intent | The [runtime manager](../../../src/local_runtime/session_runtime_manager/lifecycle.rs) registers the first submission time for the chosen node. | This starts the discovery budget. Only the [inbox](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/inbox.rs) can acknowledge input. |
| Start, steer and queue | `submissions` has a unique Conversation, channel and correlation. `app-server:<inputId>` selects one input. Acceptance fixes its message ID, sequence, source, intent and body. Immediate attempt admission can share the transaction. | Queue returns the receipt. Start and steer also wait for the attempt ID and report its disposition. A lost reply or timeout requires `inbound/submissionLookup`. Adoption commits the selected rows, transcript and answer obligation together. |
| Input hooks and queue changes | [Hook submissions](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/src/runtime/conversation_runtime/hook_input.rs) keep the original input or edit key. Edits, removals and individual promotions compare sequence and revision. Bulk promotion stops at the observed watermark. | Query the gate separately from acceptance. Recheck the current row after uncertainty. A removed or adopted row cannot be promoted into a second message. |
| Cancel and Goal | The [coordinator](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/src/runtime/conversation_runtime/attempt.rs) selects the exact attempt under its lock. The runtime stops admission. When the turn belongs to the current Goal, it tries to pause that Goal before signalling cancellation. | A successful reply identifies the attempt. A persistence failure returns an error even if cancellation was signalled. Read the terminal record for settlement. A stale cancel cannot stop the next attempt. |
| Question, approval or tool reply | The [native wait](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/wait.rs) uses attempt, call and occurrence or the programmatic invocation. A questionnaire decision commits with its task. | One claimant wins. A terminal task supplies evidence to the original occurrence. Only an outstanding dependency can be claimed. [Questionnaire witnesses](interactions.md) cover settlement, reconnect and death. |
| Model, tool and script execution | The [recovery plan](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/recovery.rs) reads request and tool occurrences from entries and tasks. Intent precedes dispatch. Each completed result belongs to that occurrence. | Reuse committed results. A missing outcome after external dispatch remains unknown. An adopted turn can continue if its answer is still owed and no unknown effect blocks it. [Script receipts](../../../tests/boundary/durable/process_death/script.rs) separate admission, VM delivery and canonical commit. |
| Scheduled work and routed messages | A [scheduler dispatch](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/scheduler/store.rs) pins its target. The destination commits a correlated receipt in its own store. Fleet and peer deliveries also use stable producer keys. | Repair the sender from that receipt after an acknowledgement loss. [Schedule](../../../tests/scripted/app_server/schedule.rs), [peer](../../../src/local_runtime/session_runtime_manager/execution/tests/managed/peers.rs) and [Fleet](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/inbox/tests.rs) tests check the original delivery. |
| Compaction and terminal results | Compaction commits its receipt with the replacement context. Terminal job and child delivery use the event identity and correlated inbox entry in the same store. | Reopen the committed context or producer receipt. [Compaction](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/src/runtime/conversation_runtime/compaction/tests.rs) and [death tests](../../../tests/boundary/durable/process_death/conformance.rs) cover missing acknowledgements and terminal publication. |

[Pi Durable](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/submissions.ts#L230)
can return the prior submission for a request of the same kind. rustX keeps
its stricter [public contract](../../../docs/app-server/shared-control.md).
A second input with the same ID is refused even if the text matches.
A lookup proves acceptance only. It cannot prove that a new body matches or
that execution succeeded. Correlated receipts have no display TTL. They
survive adoption and removal in the stored Conversation. Deletion or loss
of access ends lookup.

Editing a queued message used to replace the body used for internal retry
checks. Replaying the original draft then returned `CorrelationConflict`.
The first edit of a correlated human input now stores a digest of the
original content blocks in the same row. [Adoption](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/final_settlement.rs)
retains that digest. An internal retry must match the original blocks,
source, intent and timestamp. It returns the accepted ID with the current
message. No retry can undo the edit. Edits made before this change have
no recoverable original digest. Their existing receipts remain readable.

## Commit and failure boundaries

[Session SQLite](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/schema.rs) uses WAL
and synchronous NORMAL. The scheduler uses WAL and FULL. The tests cover
process death with the filesystem intact. They make no power-loss guarantee.
The [session writer](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/writer.rs) groups
local mutations, isolates refused operations with savepoints and releases
replies after commit. It holds no transaction while waiting for a person,
provider or tool. A rejected commit rolls back the group. A [busy or failed
writer](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/tests/writer_recovery.rs)
can serve the next group. The hot-writer test in the schedule suite holds a
SQLite write lock while another session makes progress.

Only the uncommitted suffix of [streamed progress](../../../src/agent/execution/publication.rs)
may disappear after display. The first held frames schedule persistence
within one second. This is a scheduling target, so a blocked writer can
extend the interval. The next write or phase settlement persists held
frames. [Retirement](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/publication/held.rs)
waits for commit. [Publication tests](../../../tests/scripted/agent/publication.rs)
cover the injected clock, cancellation and a failed terminal transaction.

## Ownership and restart checks

[Codex](https://github.com/openai/codex/blob/968b7400427309832ef8574308d3b51673a34d49/codex-rs/thread-store/src/store.rs#L275)
keeps acquisition alive through cancellation and separates a live writer
from queue revisions. Here the manager owns the loading task and terminal
guard. It reacquires node metadata before composing the runtime. [Load](../../../tests/scripted/app_server/load.rs)
races archive, cancellation and drain with startup. [Replacement](../../../tests/scripted/app_server/replacement.rs)
checks that old clients lose control and failed initialization releases
its slot. A failed shutdown retains the slot until the old writer is known
to be gone. [Session claims](../../../tests/scripted/app_server/session_claim.rs)
exercise disconnects at admission and drain at each initialization phase.

[Pi tool recovery](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/tool.ts#L274)
requires both stored and current replay policies to permit another run.
rustX blocks automatic replay when the external outcome is unknown. Historical
approvals cannot grant a new dispatch. The [process-death suite](../../../docs/process-death-conformance.md)
also distinguishes completing an admitted script from repeating a dispatched call.

The following tests cover [#778](https://github.com/Caismis/rustX/issues/778).

- [Two SQLite connections](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/inbox/tests.rs) race equal and conflicting drafts. Reopening before and after adoption yields the same receipt and one canonical message. A separate test edits a two-block input twice, rejects a concatenated block and each replacement as retries, then repeats the checks after adoption.
- [WebSocket peers](../../../tests/conformance/app_server_host.rs) race the same start. A third peer looks up the committed message while the provider is held. Each model request contains the accepted messages in order, once each. An unattached peer cannot use the third peer's target.
- [A committed input](../../../tests/boundary/durable/process_death/conformance.rs) loses its reply when the process dies after commit. Two reopens recover its message ID and sequence by correlation while the message is still pending.
- [An external append](../../../tests/boundary/durable/process_death/conformance.rs) writes one byte to a separate file. The parent kills the child at each boundary and reopens twice. Both the byte count and canonical outcome must agree after each restart.

| Kill point | File bytes after either restart | Canonical tool result |
| --- | ---: | --- |
| Before start commit | 0 | None |
| After start commit, before dispatch | 0 | Unknown |
| After the append, before result commit | 1 | Unknown |
| After result commit | 1 | Success |

Independent [Host Tool handlers](../../../docs/app-server/shared-control.md)
can both act before the first reply wins. The business operation needs its
own idempotency key in that case. The test counts local file writes across
process death. It makes no claim about independent remote handlers.

The [existing tables](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/records/sql.rs)
already support the optional digest. The protocol and schema are unchanged.
Edits and individual promotions now check the revision on the pending row
they read in the transaction. Both dropped a separate query for that revision.
