# Committed history

The selected Session node authorizes access. Its lineage bounds the visible
part of each ancestor. Within that prefix, the original conversation and
position identify the data. A later inbox edit can change a pending question
without changing a single byte of a committed message.

| Record | Identity and authority | Read and lifetime |
| --- | --- | --- |
| Turn outline and transcript | SQLite journal, transcript frontier, native Turn ordinal and message or ledger position | `session/turns` and `session/history` use the selected node. A resident supplies the published upper bound. A cold read opens the store without starting an executor. The outline cut travels with the selected ordinal. |
| Request, response and Tool detail | Original journal position, field path and item offset. An assistant message and block identify a Tool occurrence even when call IDs repeat. | `session/traceHistoryDetail` supplies a summary. `session/tracePage`, `session/traceValueRead` and `session/traceContentRead` read bounded ranges. An empty path selects the whole original value. |
| Frozen message and Code Mode results | Original entry prefix, canonical ledger position, block and child occurrence | `session/historyPage`, `session/historyValueRead` and `session/historyContentRead` resolve the prefix under the authorized node. A continuation supplies the same locator and its next byte offset. |
| Artifact and delivery | Committed block or delivery locator and managed file identity | The content or delivery reader verifies the referenced source. Missing bytes, invalid ranges and unavailable files remain errors. A preview cannot replace the file. |
| Child transcript and details | Registered parent, child identity, activation and child store | Agent routes check parent ownership and use the same native window and committed field readers. Replacing the parent or activation revokes the old reader. |
| Inherited, inactive and search results | Selected node, origin conversation and visible ancestor prefix | The index supplies candidates. Canonical visibility decides whether a hit can open. An explicit node keeps its identity when another client switches branches. |

Clients load only the selected fields. A partial field carries a continuation.
A complete empty value has none. During initial load a full history window
keeps the newest entries. The reader can still page back to the first entry.
A failed read leaves the last valid presentation intact. Closing a view
drops its requests. Reopening resolves the original locator against the
current authority. A foreign branch, deleted source, invalid block or
future frontier cannot broaden the prefix.

The [Pi Durable transcript](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/durable/src/harness/transcript.ts#L43)
retains committed entries across window changes. [Roam](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/apps/roam/plugins/transcript/run-source.ts#L39)
keeps run steps separate from live state. Codex reads
[stored items](https://github.com/openai/codex/blob/968b7400427309832ef8574308d3b51673a34d49/codex-rs/app-server/src/request_processors/thread_processor.rs#L4073),
distinguishes [loading states](https://github.com/openai/codex/blob/968b7400427309832ef8574308d3b51673a34d49/codex-rs/app-server-protocol/src/protocol/v2/thread_data.rs#L442)
and [defers output](https://github.com/openai/codex/blob/968b7400427309832ef8574308d3b51673a34d49/codex-rs/app-server-protocol/src/protocol/v2/thread.rs#L2137).
rustX uses its existing journal, ledger and content readers for those roles.

## Reproduction

Run the [held read case](README.md) with one Session and 32 turns. The probe
pauses after 31 request bytes and seven message bytes, commits 31 more turns,
then resumes in chunks of at most 4 KiB. It compares the full request with
an independent trace read and the complete message with the submitted bytes.
It also compares the last request’s generation, predecessor and usage fields
against the complete request. Only counts, coordinates and outcomes enter
the report.

| Check | Before #775 | After #775 |
| --- | --- | --- |
| Inbox edit between admission and lookup | Page, value and content returned `read_cut_expired` | All three returned the committed data. The stale pending page still failed. |
| Whole request read through both locators | The entry reader returned a 189-byte field from a 13,457-byte request | Both readers returned all 13,457 bytes. Timing fields can change the byte count between runs. |
| Original message and block page | The request mismatch failed the combined check | All 36 message bytes matched and the block page stayed identical. |
| Request fields | A completed request had timing data and a predecessor. Field reads returned null and no predecessor. | All eight selected values matched the full request, including generation and predecessor. |
| Historical position | An entry could carry a journal, ledger or transcript from a different position | The server rejected the mixed coordinates for pages, fields and content. |
| Mutable pending page | The [baseline](baseline.md) exceeded the 16 MiB replay budget | The pending page still expired in this intermediate run. Its lifetime belongs to #776 and #777. |

The journal reader takes the log sequence and entry position from one
SQLite row. A workflow transition advances both. Checking a historical
outline reads entry metadata without loading message or event bodies.

The [write probe](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/crates/rustx-durable/src/sqlite/turn_write_work_tests.rs)
recorded 3 witness reads for a text turn and 19 for a tool turn. Returning
the entry ID costs one SQLite instruction per witness. The totals rose
from 11,953 to 11,956 and from 27,771 to 27,790. SQL calls stayed at 246
and 645, commits at 7 and 13, and WAL frames at 141 and 321.

The [RPC tests](../../../tests/scripted/app_server/protocol/history.rs)
hold reads across a queue edit, compaction, a new turn and reopening. The
[recovery test](https://github.com/Caismis/rustX/blob/3a113c37c0440be6462c20708b6bb1dde6f42c93/src/runtime_client/host/trace_demand_recovery_tests.rs)
also advances 4,097 publications past the count limit. The history readers
no longer rewrite the inbox revision or retry a rejected cut. Root windows
use one route, and an inbox event no longer cancels a Web navigation.
