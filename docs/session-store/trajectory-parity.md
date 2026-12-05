# Trajectory parity: deepseek harness → rustX storage

Read-only investigation. No repo files were changed; this file is the only write.
Shorthand used below:

- **DS** = `/home/capi/Documents/codes/deepseek-harness/packages/client/ui-trajectory/src/client`
  (`TV` TrajectoryView.tsx, `TT` TrajectoryTable.tsx, `L` layout.ts, `A` trajectory-assistant-definition.ts,
  `R` trajectory-request-header-definition.ts, `T` trajectory-tool-definition.ts, `C` trajectory-compaction-definition.ts,
  `M` trajectory-message-definitions.ts, `SB` trajectory-snapshot-builder.ts, `REC` trajectory-record.ts,
  `TL` timeline.ts, `TSI` trajectory-search-index.ts, `CP` code-program.ts, `EP` trajectory-event-projection.ts).
- **RI** = DS `../../ui-conversation/src/client/contract/request-inspection.ts`.
- **SE** = `packages/core/session/src/types.ts`; **RH** = `packages/core/session/src/request-header.ts`;
  **AL** = `packages/core/agent-loop/src/agent.ts`.
- **RX** = `/home/capi/Documents/codes/rustX/web-console/src/app/trajectory`
  (`TR` Trajectory.tsx, `RL` layout.ts, `RI` TrajectoryInspector.tsx, `RC` TrajectoryCell.tsx,
  `RR` TrajectoryRow.tsx, `RS` search.ts, `RT` timeline.ts, `CI` CompactionInspection.tsx,
  `UC` useTraceContent.ts, `UQ` useTraceContexts.ts).
- **S** = `crates/rustx-durable/src/sqlite/schema.rs`; **OT** = `crates/rustx-durable/src/sqlite/observation_trace.rs`
  (submodules `OT/request.rs`, `OT/canonical.rs`, `OT/inspection.rs`, `OT/event.rs`, `OT/catalog.rs`).
- **PC** = `src/runtime_client/trace` (`mod.rs`, `record.rs`, `detail.rs`, `anchor.rs`, `summary.rs`, `inspection.rs`).
- **V85** = `protocol/app-server/v85.ts`; **TP** = `protocol/app-server/trace-inspection.ts`.
- **DBT** = `docs/session-store/pi-durable-reference.md`; **DES** = `docs/session-store/design.md`.

---

## 1. Everything deepseek's trajectory shows, and where deepseek gets it

### 1.1 Shell, toolbar, timeline

| UI item | Deepseek evidence | Deepseek data source |
|---|---|---|
| Sticky toolbar: Duration/equal-width toggle, Turns fold, Calls fold, Subcalls fold, search input | `TT` 65-147; `TV` 546-566 | Client state only; no server data |
| Timeline overview (3 lanes Input/Model/Tools, turn boundaries, span selection, search dimming, click-to-focus, load-earlier boundary) | `TV` 408-421, 567-580; `TL` 51-205 | Every cell's `startedAt`, `timeSeconds`, kind, `isError`, `index`; assistant `assistantMetrics`; turn ids |
| Timeline tooltip: kind, total duration, start→end local time, TTFT · decoding | `TL` 94-137; `TT` 350-380 | `cell.startedAt`, `cell.timeSeconds`, `assistantMetrics.{stepStartTime,firstTokenTime,completedTime}` |
| Duration modes: sequence (equal width), duration (recorded, idle-compressed), time / actual time (hidden switch) | `TL` 75-192; `TV` 344-352; `TT` 65-147 (actualTime switch is `hidden`) | Same cell timings; no extra storage |
| "Return to latest" | not in DS (rustX adds it, `TR` 278) | — |
| Load older history (page of 50 event nodes; virtualized ledger) | `TV` 160-193, 540-545; `TT` 2680-2790 | Session event log (`session.loadOlder`) + `hasMore` |

### 1.2 Ledger rows and cells

| UI item | Deepseek evidence | Deepseek data source |
|---|---|---|
| Turn label `Turn N` / `Between turns`, sticky rails, active-turn highlight | `TT` 504-530, 2870-2920; `TV` 177-312 | `node.turn`, `request.turn`, event locations |
| Kind tag: SYSTEM / USER / CONTEXT / COMPACTED / ASSISTANT / TOOL / SUBTOOL, icon+tooltip | `TT` 50-155, 2920-2950; locale `locales.ts` 246-255 | `ConversationNode.kind`, system/request contributions |
| Row text: Markdown-derived single-line preview, attachment summary (`Images ×N · Files ×N`), `(tool call only)`, `—` | `TT` 1027-1165, 2940-2985; `L` 114-175, 803-818 | `user/context` content text; assistant text/reasoning; images/files; tool names |
| Tool row: turn-name typeface, program icon, args summary, `→ result` inline preview, error class | `TT` 1120-1165, 2950-2980; `L` 760-810, 1071-1119 | `tool/result` content, error code, call args; PTC subcalls |
| Assistant folded calls summary (`N tool calls · names`) | `TT` 674-742 | Assistant `tool-call` blocks + matching Tool records in same turn/step |
| Turn collapsed summary (`N steps · N tool calls`) | `TT` 618-670 | Request groups + tool cells in the turn |
| Request boundary dot `Request #N` (compaction variant) and run-offset stair | `TT` 566-616, 2845-2875; `TV` 212-312 | Request list: startSeq/turn/step/purpose/status/retry/etc. |
| Selection rail, error/running/selected/focus data attributes, ARIA row labels, keyboard enter/space | `TT` 2810-2920, 2980-2995 | Cell state (`isError`, `assistantMetrics.completedTime === null`, tool `outputDetail` absent = running) |
| Cross-view "inspect this call" handoff (`inspectCallId`) | `TV` 201-210; `TT` 2130-2160 | Tool call identity + loaded rows |
| History loading/older-loading rows, virtual spacer rows | `TT` 2680-2790 | Session paging state |

### 1.3 Inspector — tabs per record kind

| Record | Tabs | Deepseek evidence |
|---|---|---|
| System prompt cell | System Prompt, Tools; **Diff** when a previous prompt exists | `TT` 231-245, 993-1005 |
| Request boundary | Summary, Options, Usage, Timing | `TT` 239-245, 2358-2360 |
| User / context / assistant message | Summary, Preview, Raw, Source (if a message source exists) | `TT` 1006-1025 |
| Compaction | Summary, Raw Output | `TT` 1007-1012 |
| Tool / subtool | Summary, Payload (or Code Source for `run_code`/`cua_run_code`), Result, Schema, Timing | `TT` 1014-1030, `CP` 9-75 |

### 1.4 Inspector contents

| UI item | Deepseek evidence | Deepseek data source |
|---|---|---|
| Header: kind tag, `Turn N · Step M`, request number, compaction section | `TT` 3020-3110 | Record kind, turn/step, request number |
| Resizable details/split, close, tab history | `TT` 3000-3120, 2250-2310 | UI state |
| **Request summary**: status, purpose (Compaction), provider, model, tool-call count, subtool count, error / last-attempt error, retry `N of M`, retry delay, result link (Assistant Message / Compacted) | `TT` 3120-3260 | `RequestView` (`status`, `error`, `errorCode`, `retry`, `maxRetries`, `retryDelayMs`, `providerMetadata`, `requestConfig`, `resultSeq`) |
| **Request options**: full `requestConfig` JSON | `TT` 890-940, 3260-3270 | `request/header.header.config`; compaction `summary.provider/model/maxTokens` |
| **Usage**: this request + session-cumulative; input total, cached, cache-created, other input, output, reasoning, content | `TT` 772-900, 3260-3300; `TV` 212-312 | `assistant/message.usage`, compaction `summary.usage`; cumulative = sum over requests |
| **Request timing**: started (local/Unix toggle), total, TTFT, generation, throughput | `TT` 350-395, 1685-1725; `TT` 330-348 | Request `startedAt/completedAt`; assistant `assistantMetrics` (step start, first token, completed); usage output tokens |
| **System Prompt** tab: rendered prompt | `TT` 3320-3340 | `system/message` surface node text (or request header's carried system) |
| **Tools** tab: catalog name/description/parameters, expandable | `TT` 1385-1415 | `request/header.header.tools` (complete sent catalog) |
| **Diff** tab: system prompt and tools diff against predecessor | `TT` 1430-1500, 3320-3335 | `RequestPromptChange.previous` (`RI` 51-67); previous prompt snapshot |
| **Message Preview**: Markdown output, collapsible thinking, assistant tool-call jump buttons, attachments gallery | `TT` 1560-1700; `TT` 1280-1370; `TT` 1170-1230 | `assistant/message` text/reasoning/image blocks; `user/context` content; attachment refs |
| **Message Raw**: source blocks `#N type`, content, attachment disclosure | `TT` 1170-1230, 1540-1600 | Original content blocks in source order (`inputDetail`, `sourceBlocks`, `outputBlocks`) |
| **Message Source**: producer JSON (`user`, `goal`, `goal round`, plugin, unknown) | `TT` 955-1010, 3350-3360 | `message.source` on `user/message` / `developer/message` |
| **Tool Payload**: arguments JSON | `TT` 1800-1820, 3550-3560 | `tool/call.arguments` raw string / parsed JSON |
| **Tool Result**: result blocks (text/JSON/image/file), error detail, attachments; single JSON result pretty-print; harness `read_image` receipt handling; bash/background enhancements | `TT` 1530-1620, 1690-1800, 3560-3600 | `tool/result.message.content`, `isError`, `error`, `meta`, `attachments` |
| **Raw result** (tool output tab, top section) | `TT` 3564-3590 | **Live-only** `SessionToolResultValue` via `watchToolResult(resultSeq)` (`types.ts` 4-15; `watch-tool-result.ts` 18-49); never persisted |
| **Rendered result** (tool output tab, bottom section; program output) | `TT` 3588-3598 | Tool result content / `outputDetail` |
| **Schema** tab: call-time tool definition name, description, parameters; “Schema unavailable” | `TT` 1823-1888, 3597-3600 | `callSchemas` captured from the request header's tools by tool name (`SB` 80-93, 215-260; `RI` 175-182). Deepseek does **not** store a per-call schema; it copies the latest header tool by name |
| **Program input** (`run_code`/`cua_run_code`): highlighted source, language tag, wrap-lines, raw-arguments JSON toggle, copy source, description | `TT` 1929-2005, 3379-3390; `CP` 9-75 | `tool/call.arguments` (`code`, `description`) + call-time schema description/parameters to infer language |
| **Program output**: output JSON/text, copy output, running/no-output | `TT` 2007-2060 | Tool result `outputDetail` |
| **Compaction summary**: status/outcome/ready, duration, tokens `—`, accepted summary Markdown; raw output (reasoning) or full JSON | `TT` 3310-3360, 3590-3600; `C` 40-78 | `compaction/start`, `compaction/summary` (`summary`, `rawOutput`, `provider`, `model`, `maxTokens`, `usage`), `compaction/end` error |
| **Hierarchy links**: parent assistant message, parent tool call, owning request; request→assistant result | `TT` 2140-2200, 3230-3290, 3390-3450 | Tool/result callId, assistant source blocks, request resultSeq |
| **Thinking disclosure** expanded by default for messages with reasoning | `TT` 2144-2155 | `thinkingDetail` |
| **Image attachments** renderer slot / file metadata | `TT` 1230-1370 | Attachment refs + image loader |
| **Copy actions**: JSON tree copy value/JSON/path/pretty/compact; code block copy; tool output copy; program raw JSON copy; 1.5 s copied/failed state | `TT` 246-260, 1907-1926, 1978-1985, 2007-2030 | Client-side copies of already displayed values |
| **Search**: case-insensitive terms; searches labels, turn/step, preview, full input/output/thinking text, source/output blocks, schema, call ids, message source JSON, prompt/system+previous prompt JSON | `TSI` 39-115 | All loaded cell details; no server search |
| **Partial / running**: in-flight assistant blocks, streaming timing, running tool rows, running compaction (`Compacting context…`), pending status, interrupted assistant/compaction | `L` 480-560; `A` 116-192, 251-292, 294-329, 397-417; `C` 40-78; `TV` 318-390 | `assistant/live-chunk` events, `assistant/attempt` first-token, `partial` contribution, `runningCalls`, runtime compaction state |

### 1.5 Deepseek's recorded facts per request / tool call

| Recorded fact | Where recorded |
|---|---|
| Request header snapshot: `config` (provider, model, purpose, thinking, reasoningEffort, temperature, maxTokens, stop) + `tools` (complete `ToolSchema[]`), reason (`initial/resume/change/series`) | `SE` 242-256, 402-410; `RH` 22-56; `AL` 666-707 (logged only when changed or a new series starts) |
| System prompt surface: text, `system/message` seq/time, update flag; replacements/removals | `system/message` events; `R` 32-95 |
| Prompt change: kind `initial/system/tools/system-and-tools`, previous full `{system,config,tools}` snapshot | `RI` 38-105; `R` 99-140 |
| Request identity/lifecycle: step start seq/time, status, completed time, retry ordinal, max retries, delay, error/code, result seq, provider/model, usage | `step/start`, `assistant/message`, `assistant/attempt`, `llm/retry`, `step/end`, `turn/end`; `A` 251-329 |
| Streaming blocks: text, reasoning, tool-call callId/name/argsRaw, block start/end, usage chunks, first token time | `assistant/live-chunk`; compact raw stream embedded in `assistant/attempt`; `A` 116-218 |
| Assistant message: content blocks, usage, provider/model, interrupted flag | `assistant/message`; `A` 204-218, 251-292 |
| Tool call: callId, name, arguments raw, turn/step, time | `tool/call`; `T` 35-90 |
| Tool result: message content, isError, error `{name,code,reason}`, meta, call time | `tool/result`; `T` 52-70 |
| PTC subcalls: parent/sub call ids, name, arguments, content/outcome, timing | `tool/ptc-dispatch-start`, `tool/ptc-dispatch`; `T` 85-121, 148-170 |
| Compaction: start, summary blocks, raw output blocks, provider/model/maxTokens/usage, end error, replacement message | `compaction/start|summary|end`, `user/message` source `compact-checkpoint`; `C` 15-120 |
| Input messages: user / developer (context) / steering, content, source producer, context form; inbox splice classification | `user/message`, `developer/message`, `agent/inbox/spliced`; `M` 84-203; `EP` 47-93 |
| Turn errors and session end (for interruption/compaction interruption) | `turn/end`, `session/end-seed`; `A` 430-467; `C` 122-138; `SB` 95-150 |
| Call-time schema (UI) | Not stored per call. Computed from the latest `request/header` `tools` by name when the tool contribution is assembled (`SB` 80-93, 215-260), then JSON-stringified into `cell.schemaDetail` (`L` 618-626) |
| Live raw tool result | Not stored. `SessionToolResultRequest{sessionId,seq}` stream, live-only (`types.ts` 4-15; `watch-tool-result.ts`) |

---

## 2. rustX equivalent and where the data currently comes from

### 2.1 Component / method / storage matrix

| Deepseek item | rustX component | App Server method | rustX storage today |
|---|---|---|---|
| Toolbar, duration toggle, turn/call/subcall folds, search | `TR` 270-321 | none | client only |
| Timeline (sequence/duration, lanes, focus, tooltip) | `TR` 322-336; `RT` 130-245 | `agent/trace` / `session/trace` records (+`session/checkpoint` for initial page) | `events.observation_trace_fact` (`S` events table; `OT::facts`), record timing from J timestamps; generation from `ModelRequestCompleted` usage/evidence (`trace.rs` 198-210) |
| Turn/Step grouping, request numbers | `RL` 157-250; `TR` 115-125 | `agent/trace`/`session/trace` | `TraceRecord.location` (`types.rs` 455-470) built from event `attempt_id`/`turn_id`; request ordinal computed client-side |
| Ledger rows, kind tags, preview, tool args/result, folded summaries, dots, ARIA | `RL` 377-490; `RR`; `RC` | `agent/trace`/`session/trace` page records; `agent/traceDetail`/`session/traceDetail` for heavy detail | `events` trace header + `event_json`; `message_ledger.observation_trace_summary` (`S` 562-583; `OT::canonical`); `canonical_tool_calls.observation_trace_proposal` (`S` 585-609; `OT::proposal`); attachments in canonical message + artifact store |
| History paging / gaps / lineage | `TR` 51-120; `trace.ts`/`trace-reads.ts` | `agent/trace` with `before`, `session/trace`, `session/checkpoint` interest batches | J sequences + `trace` domain frontier; lineage uses checkpoint/journalled composed records |
| Request dot/summary | `RL` 139-155, 327-375; `RI` 739-790 | `agent/trace`/`session/trace`; request detail via `session/traceDetail` + `conversation/checkpointPage`/`checkpointValueRead` | `request_snapshots` (`S` 721-740) + `request_snapshot_payloads` (`S` 718-720); `observation_summary` (`OT` 524-540; `observation_request_summary.rs::index`) |
| Request provider/model | `RI` 739-790 (model only; **provider absent**) | request detail `TraceRequestDetail.model/protocol/profile` | `request_snapshot_payloads.snapshot_json.invocation` (`model`, `protocol`, `max_output_tokens`, `request_params`) — **provider name isn't stored** in `ModelInvocationConfig` (`crates/rustx-types/src/model/invocation_config.rs` 21-44) |
| Request options | `UC` 66-80; `RI` 760-790, 826-860 | `conversation/checkpointPage`, `checkpointValueRead` on `trace.records.N.detail.request.*` | request snapshot invocation + allowlisted `request_params`; options are read back from request source (`request_source_roots`/`content_segments`, `OT/canonical.rs` bindings) |
| Usage this request / cumulative | `RI` 180-250, 826-860 | request record + detail | `ModelRequestCompleted.usage` / `ModelRequestFailed.usage` in `events.event_json` (`trace.rs` 198-210); cumulative = client sum of loaded requests |
| Request timing (started, total, TTFT, generation, throughput) | `RI` 250-268, 826-860; `RT` 94-129 | trace record `timing`, `request.generation` | J start/terminal timestamps + `GenerationEvidence` in terminal event (`crates/rustx-types/src/model/generation_evidence.rs` 43-105; `observation/trace/generation.rs`) |
| System prompt cell + prompt text | `RL` 139-155; `RI` 820-840 | request detail `effective_system_prompt` | `RequestSnapshot.effective_system_prompt` (`model/snapshot.rs` 62) inside `request_snapshot_payloads.snapshot_json`; exact rendered text |
| Tools tab / tool catalog | `RI` 541-570 | request detail `tools` | `RequestSnapshot.tool_definitions` (`model/snapshot.rs` 78), exact `ModelToolDefinition` list; `request_trace_*` index it (`S` 748-770; `OT/inspection.rs::tool_definition`) |
| Diff tab | `RI` 522-540; `UC` 80-100 | request detail `predecessor`, `previous_system_prompt`; previous request's detail for tools | predecessor from `request_snapshots.previous_started_sequence` / `OT/request.rs::predecessor`; previous prompt/tools read from predecessor request snapshot |
| Message Preview/Raw/Source, thinking, tool-call jumps, attachments | `RI` 335-433, 575-600; `UC` 25-60 | `session/traceDetail` inspection head (`messages`/`tool`), `conversation/checkpointPage` for canonical blocks, `conversation/contentRead`, `session/traceContentRead` | `message_ledger.message_json` (`S` 562-583); `observation_block_headers`; content segments/frontiers (`S` 597-610); artifact store |
| Tool payload/result/schema/timing, program input/output | `RI` 386-520, 541-570, 826-900; `UC` 25-60 | `session/traceDetail` + `checkpointValueRead`/`traceContentRead`; schema field points into request tools; tool definition selection in `TP` 86-145 | `canonical_tool_calls` (proposal + result link), `message_ledger` tool message, `ToolCall.arguments`/`ToolResult` (`crates/rustx-types/src/tools/types.rs`), request snapshot tool definitions |
| Compaction summary/raw/status/calls | `RI` 790-820; `CI` | `session/traceDetail` inspection head (`compaction`) + `checkpointPage` for calls/requests | `projection_checkpoints` (`S` 666-671), `compaction_operations` (`S` 691-698), compaction events (`TraceFactData::CompactionStart/Status/Terminal`) in `events` |
| Hierarchy links, message versions | `RI` 620-735, 826-900; `TrajectoryRow` versions | trace records + detail | `TraceRecord.calls`, `message_id`, `tool.occurrence` (event columns/headers); canonical message identity |
| Search | `RS` 12-80 | none (client-side over loaded summaries) | only loaded record summary/preview/tool name/args; **does not search body/schema/prompt** because they are not loaded |
| Copy actions | `RI` 458-472; JsonTree/CodeBlock | none | displayed values |
| Partial assistant / running stream | **No rustX equivalent** (only request/tool/compaction running states) | `session/checkpoint` trace lifecycle refresh, publication events | `publication_frames`/live publication are transport; no durable partial assistant projection. Running state is repaired from current runtime projection (`PC/live.rs`) |
| Raw live tool result | **No rustX equivalent** | no live tool-result method found | none (by design) |
| History gaps | `RL` 300-350; `trace-reads.ts` | `agent/trace` before cursors, lineage | composed trace ids / checkpoint lineage |

### 2.2 App Server method → durable entry points

| Method | Handler | Durable read |
|---|---|---|
| `session/trace` | `src/app_server/connection/runtime.rs` 188-207 | `TraceProjection::page` (`PC/mod.rs` 296-360) → `OT::facts` (`observation_trace.rs` 413-522) + `TraceProjection::record` (`PC/record.rs` 27-85) |
| `session/traceDetail` | same | `PC/inspection.rs` (`inspection_head`, 155-250) and `PC/detail.rs` (`build_detail`, 32-150; `request_detail_at`, 154-170; `tool_call_detail`, 173-210) |
| `session/traceLocateTool` / `agent/traceLocateTool` | runtime.rs 208 / 314 | `PC/locate.rs` (J facts + canonical link) |
| `session/traceContentRead` | runtime.rs | content descriptor/segments (`sqlite/content.rs`) |
| `conversation/checkpointPage` | connection/history | `checkpoint_page` (`PC/mod.rs` 540-600) → trace page at cut |
| `conversation/checkpointValueRead` | connection/history | `header_read` (`PC/mod.rs` 602-670) or request source field geometry |
| `conversation/contentRead` | connection/history | canonical content reader over `content_segments` |
| `conversation/workflowTraceNode` | connection/runtime 466 | `workflow_snapshot.rs` / workflow trace tables |
| `session/checkpoint` | — | trace interest refresh (`PC/refresh`, 420-500) |

TUI: no Trajectory view (`tui/src/presentation/projection.ts:373` explicitly says "this client has no Trajectory UI"). Its trace commands are `/observation` (lists trace records), `/observation trace <id>` (inspection head via `session/traceDetail`), `/content` (deferred trace field ranges), and `/observation-value` (paged field bytes) — `tui/src/commands/dispatcher.ts` 148-246. These are raw inspection, not the deepseek ledger.

---

## 3. Parity gaps found (user-visible)

These are things deepseek shows that rustX currently cannot show from its App Server payloads, or shows differently. They are not all storage gaps; marked accordingly.

1. **Provider name** (storage gap). Deepseek request summary/options show `provider`. rustX `TraceRequestDetail` has only model/protocol/profile (`types.rs` 585-600); `RequestSnapshot.invocation` has no provider (`invocation_config.rs` 21-44). Store the provider id per request if parity is required.
2. **Retry progress `N of M` and retry delay** (storage gap). rustX records `retry_number` and `ModelRetryScheduled.retry_delay_ms` (`events/types.rs` 432-439) but exposes neither in the request summary; max retries is not recorded at all. Deepseek shows both (`TT` 3185-3225).
3. **Cache-write token bucket** (storage gap). Deepseek shows “Cache created”. `ModelUsage` only has `cached_input_tokens` and `reasoning_tokens` (`model/types.rs` 133-166); Anthropic `cache_creation_input_tokens` is folded into `input_tokens` (`adapter/anthropic/mapping.rs` 54-95). Keep the provider buckets separately if the row must match.
4. **Content search** (UI gap, storage supports it). Deepseek indexes full input/output/thinking/schema/source/prompt bodies (`TSI` 39-73). rustX searches only loaded summaries/previews/tool args (`RS` 30-70), so body text only matches after a detail load. A server-side search or indexed searchable text is needed.
5. **Streaming assistant partial + first-token timing** (UI + live data gap). Deepseek renders in-flight text/reasoning/tool blocks and step-start/first-token times (`L` 480-560; `A` 116-192). rustX Trace emits request/tool/compaction running states but no partial assistant record; `PC/live.rs` only repairs lifecycle. Needs a live partial document/entry (pi “live” document pattern), not history.
6. **Live raw tool result tab** (ephemeral, cannot be storage-backed). Deepseek exposes `SessionToolResultValue` only while attached. rustX has no equivalent method; if parity is mandatory, add a live tool-result watch over the running execution. Storing it would exceed deepseek's own semantics.
7. **Subtool/PTC rows** (semantic mapping, not missing data). Deepseek has `SUBTool` cells with payload/result/schema/timing. RustX maps `run_code`-style dispatch to Workflow records/nodes (`web-console/src/app/trajectory/workflow.ts`), whose detail has input/output/timing but no schema. This is a deliberate rustX-native model; if exact deepseek parity is required, show the nested call schema from the owning request's tool catalog.
8. **System-prompt change anchoring** (projection difference). Deepseek emits a SYSTEM cell at the `system/message` update position plus a separate request boundary. `RL/cellsOf` (139-155) emits SystemPromptCell/ContextRow cells owned by the next request. Storage keeps the system event; only the projection differs.
9. **Context row anchoring** (projection difference). Deepseek shows every context injection as a ledger row at its event position; rustX attaches `request_context_ids` to the introducing request (`RL/cellsOf`, `UQ`). Same information, different placement.
10. **Request options display** (UI gap). The detail reads `omitted_option_count`, but rustX shows only allowlisted options and does not show the omission count (`UC` 66-80; `RI` 760-790). Deepseek shows the whole `requestConfig`.
11. **Compaction display** (intentional superset). RustX's compaction inspector shows checkpoint, accepted fragments, provider/model/profile, call/request pages, failure kinds (beyond deepseek's summary/raw). No data loss.

---

## 4. Minimal data rustX storage must keep, in pi-durable record terms

pi durable families (DBT §1.2): `conversations`, `entries`, `submissions`, `tasks`, `documents`, `document_revisions`.
A trajectory-complete store needs:

### 4.1 `entries` — one per accepted runtime/session event, ordered

Store the event JSON plus its position, conversation, attempt/step identity, timestamp, and a small set of indexed columns. These entries alone reproduce:

- Turn/Step identity and order, request ordinals, event times and durations;
- user/context/steering messages, their source/producer/form and content blocks;
- assistant messages (text, reasoning, tool-call blocks with call ids/tool ids) and final usage;
- tool call proposals (raw args), tool results (content blocks, error, attachments), and call→result linkage;
- request start/completion/failure (request id, retry number, finish/error, usage, `GenerationEvidence`);
- retry schedules (`retry_number`, `retry_delay_ms`);
- compaction start/summary/end (summary blocks, raw output blocks, provider/model/maxTokens/usage, accepted status, error);
- turn/session end boundaries used for interruption and compaction interruption;
- hooks, workflow/subagent/interaction lifecycle if those rows remain in the ported UI.

No derived observation table is needed for trajectory. Ordering and grouping come from entry positions + attempt/step ids, not from a separate index.

### 4.2 `documents` — frozen request snapshots (the only “request inspection” authority)

One document per actual model request (history may remain rewindable/latest; trajectory needs only one immutable revision per request):

- `request_id`, attempt/step/retry, provisional assistant message id, provider **and** model;
- exact `effective_system_prompt` as sent;
- exact ordered `tool_definitions` as sent (`tool_id`, `name`, `description`, `input_schema` JSON), including tools never called;
- `invocation` (protocol, max output, context window, profile, request params/options) and response schema;
- selected input manifest / wire order: canonical message ids plus request-only and derived values frozen by value (so the request’s `messages` view is exact);
- ordered `request_context_ids` plus contribution metadata (producer, context kind, presentation) and tool associations;
- predecessor request id (for prompt/tool diff), history cut, permission mode;
- `observation_summary`: prompt preview/digest, tools digest, prompt/tool byte sizes, model, context window, retry number.

This is the minimal replacement for `request_snapshots`, `request_snapshot_payloads`, `request_trace_catalogs/definitions/contexts`, `request_source_*`, and `native_input_*`. A request document is required even though pi rebuilds requests, because trajectory shows the exact system prompt, tool catalog, options, and prompt/tool diff **per request**.

Deduplication: store the tool catalog once per change as a separate `tool-catalog/<digest>` document (content-addressed), and have each request document reference its digest. The same can be done for system prompt text (`system-prompt/<digest>`). This reproduces deepseek's “header only when changed” behavior and keeps per-request exactness. A request may point to a catalog revision that changed mid-turn; the reference, not the current catalog, is authoritative.

Other documents:
- `compaction/<operation_id>` only if summaries/raw output are not kept in entries; otherwise entries suffice. If kept, it must include accepted/committed summary text and raw output (reasoning + summary), provider/model/maxTokens/usage, operation status, checkpoint id.
- `artifact/<artifact_id>` for every image/file attachment shown in previews/source blocks (bytes + media type/name/dimensions). Entries reference artifact ids; metadata alone is insufficient for thumbnails and file previews.
- optional `tool-call/<call_id>` document or entry field holding the **raw argument string** when the UI must show “Original JSON” byte-for-byte (see §5).

### 4.3 `tasks` / live document

- Historical trajectory needs no task rows: attempt/step identity in entries is enough.
- Running/pending/partial UI needs one live record per current turn/step/tool: current status, started time, streamed assistant blocks (text/reasoning/tool-call name+args), first-token time, current tool progress, current compaction phase. Store it in the pi “live” document (latest-history, base checkpoint at idle/generation→tool handover), not as history. Deepseek's own live data is ephemeral; parity only requires the attached view, and rustX's accepted 1 s crash-loss window applies.

### 4.4 `submissions`

Not needed for the trajectory view beyond the user-message entry. Keep only if required elsewhere.

### 4.5 What can be deleted and still keep the view

- `request_trace_catalog_versions` / `request_trace_catalogs` / `request_trace_definitions`: replace with the request document + content-addressed catalog document (or per-request tool list).
- `request_trace_contexts`: replace with ordered context ids + contribution metadata in the request document (entries hold the context message bodies).
- `trace_adoption_members`: replace with the adopted-message id list in the adoption entry; the batch order is entry order.
- `observation_*` derived headers/indexes: replace with entries + request documents; a read-time trace projection over entries can build the same records. A small index on `(conversation, position, attempt, step, kind)` is an optimization, not information.
- `request_source_pages/scalars/roots`, `native_input_*`, `request_snapshot_payloads`: replace with the request document body (or content-addressed blobs if a large request must be chunked).
- `transcript_entries`, `observation_block_headers`, `surface_ops`, `canonical_tool_calls` can remain as read-speed indexes; none are required for information if entries + request documents retain the same bodies.

---

## 5. Byte-exact vs rebuilt

**Requires exact sent/frozen values (cannot be rebuilt from current state):**

- Effective system prompt text per request (rendering changes across versions; `RequestSnapshot.effective_system_prompt`).
- Ordered tool definitions per request/catalog: tool ids, names, descriptions, input schemas exactly as assembled, including never-called tools and order. This is what the Schema/Tools/Diff tabs and call-time schema need.
- Invocation/request options per request: provider, model, protocol, max output, context window, profile, temperature/stop/reasoning effort/etc., and which options were omitted. Rebuilding from today's config would show the wrong request.
- Selected input wire order and request-only/derived message values; request context ids/order and producer metadata; tool associations; response schema; predecessor id.
- Provider usage buckets if the UI must show cache-read vs cache-write separately (rustX currently normalizes away cache creation).
- Tool-call raw arguments if “Original JSON” must match the model output byte-for-byte; canonical JSON re-serialization loses key order/whitespace/number formatting. Store the raw argument string (or the raw assistant stream) per tool-call block.
- Raw assistant output (text/reasoning) if the “Raw” tab must match provider bytes; rustX's canonical content preserves text values, but not provider wire framing. Deepseek's raw tab is block-based, not wire-based, so canonical blocks are sufficient unless exact stream framing is required.
- Compaction raw output and accepted summary text if “Raw Output” must match; entries carrying them are sufficient.

**Satisfiable from rebuilt/derived data:**

- Turns, Steps, request ordinals, request numbers: from entry positions and attempt/step ids.
- Durations, started/ended times, TTFT, generation, throughput: from entry timestamps and `GenerationEvidence`; no extra per-cell duration column needed.
- Status (running/pending/completed/failed/cancelled/…), retries, errors: from event start/terminal facts.
- Tool call↔result linkage: from call ids and exact occurrence/canonical locators; no adjacency inference.
- Usage totals/cumulative: sum per-request usage entries.
- Message text, reasoning, tool result blocks, attachments list: from canonical message entries + artifact documents.
- Previews, search index, Markdown rendering, timeline lanes/spans, folded summaries, ARIA labels: derived client-side.
- System-prompt/tool “changed” state and diffs: compare frozen prompt/tool digests or bodies of adjacent requests (deepseek does this with digests; rustX `observation_request_summary` stores prompt/tool digests).
- Compaction checkpoint accepted fragments/call pages: from compaction entries + checkpoint document if retained.

**Explicitly not storage:**

- Deepseek's live raw tool-result tab (live-only by contract).
- Deepseek's streaming partial when the client is not attached; pi's accepted semantics allow losing up to 1 s of streamed output, so only the live document is required, not history.

---

## 6. Answer to “what is the minimal set?”

For a pi-durable-shaped rustX that keeps the deepseek trajectory view complete:

1. `entries`: every runtime/session event, with attempt/step/request/call/compaction ids, timestamps, usage, generation evidence, retry facts, message content blocks, tool result blocks, errors, and compaction summary/raw output. This is the event/message history.
2. `documents`:
   - one immutable request document per actual request: exact system prompt, exact tool definitions (or a reference to an immutable catalog document), invocation/options, provider, selected input manifest, context ids/contributions, associations, predecessor, digests/previews;
   - one content-addressed catalog document per tool-list change (and optionally prompt text per change), referenced by requests;
   - one artifact document per image/file attachment;
   - compaction/checkpoint document only if its data is not already in entries;
   - one live document per running generation/tool/compaction for partial/running UI.
3. `tasks`/`submissions`: only live execution/UI state; no additional historical trajectory facts.
4. Drop the derived trace/request observation tables and indexes as information sources; keep at most read-speed indexes over entries and request documents.

This keeps every deepseek item, including request inspection and the call-time schema, while honoring the design's “requests are rebuilt from entries” goal: the request **document** is the frozen exception required by the trajectory view, not a return to a full byte-exact HTTP body.

---

## 7. Open questions / not checked

- Whether the operator wants literal deepseek parity for rustX-native rows (Workflow nodes, Hooks, Configuration, Subagent) that deepseek does not have, or only the ported subset. The port currently filters `background`, `interaction`, `subagent`, and tool-originated `workflow`, and filters `configuration` (`RL` 157-170), while showing Hooks and scheduled Workflows.
- Whether “request inspection” must include the provider name and retry cap; if yes, both are currently unavailable from the frozen snapshot/events (provider) or entirely unrecorded (max retries).
- Whether the raw tool-call argument string must be byte-exact. If yes, the current canonical `ToolCall.arguments: serde_json::Value` is insufficient; confirm against a real provider whose key order/whitespace differs.
- I did not run the app, tests, or any migration; findings are static code reads. I did not enumerate deepseek's compact/raw stream persistence format beyond the `assistant/attempt` comment in `SE`, nor verify whether rustX's `publication_frames` are ever retained long enough to serve as raw-argument evidence.
