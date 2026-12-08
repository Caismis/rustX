# L4/L5/L6 domain slices — rustX onto pi durable's generic records

Read-only planning. Every citation is committed HEAD `b58b54990` on `pi-durable-store`
(`git show HEAD:<path>` / `git grep HEAD`), because another agent is editing `src/` and `crates/`
concurrently. Nothing in the repo was modified; this file is the only write.

Inputs: `docs/session-store/design.md` (operator decisions 1-11),
`docs/session-store/candidates/design-2-claude-opus-5-5.md` (DDL at :382-470),
`docs/session-store/trajectory-parity.md` (§3 gaps, §4 minimal data),
`docs/session-store/domain-map.md` (72-table inventory at `947dea653`),
`docs/session-store/ui-impact.md` (which UI each dropped guarantee touches).

## 0. Measured starting point

| Fact | Value | Evidence |
|---|---|---|
| Production tables at HEAD | **71** (68 `CREATE TABLE IF NOT EXISTS` + 3 hook tables) | `git grep "CREATE TABLE" HEAD -- crates/rustx-durable/src`; `sqlite/hooks/schema.rs:5,20,27` |
| Indexes at HEAD | 79 `CREATE INDEX` in production files; 37 of them on `events`: 19 inline (`schema.rs:813-831`) plus 18 `PRESENTATION_INDEXES` (`schema.rs:424-500`) | `git grep "CREATE INDEX" HEAD -- crates/rustx-durable/src/sqlite` |
| `crates/rustx-durable/src` | 140k lines total, 38.8k of them test files | `/tmp/rd-lines.txt` (per-file `git show HEAD:<f> | wc -l`) |
| Largest domains (production lines) | observation 23.1k, request 14.1k, root 7.3k, auxiliary 7.3k, canonical 7.0k, journal 6.8k, content 5.8k, projection 3.4k, schedule 2.7k, inbox 2.6k, workflow 1.9k, publication 1.9k, hooks 1.5k | same measurement |
| Store API used by `src/` | 283 methods, 1,256 `crate::durable::` references; `ObservationStore` alone has 121 methods | `domain-map.md:216-252` |
| Commit counter today | text 3, one-tool 6 (`warmed_production_turn_commits_are_fixed`) | `src/runtime_client/host/tests/commit_count_tests.rs:330-338` |

## 1. Rules every slice obeys

1. **One slice = one domain, one commit, product working end to end.** The slice moves that
   domain's writers and readers onto `conversations` / `entries` / `submissions` / `tasks` /
   `documents` / `document_revisions` and deletes that domain's old tables, trait methods, readers
   and tests in the same commit. No compatibility layer, no fallback, no migration (AGENTS.md).
2. **The six tables are created inside the existing per-conversation file** by `create_schema`
   (`sqlite/schema.rs`), still one `conversation.sqlite` per Conversation until L5.
3. **Position rule during L4: `entries.position` is allocated from the same
   `rustx_store.next_event_sequence` counter as `events.sequence`** (`sqlite/journal.rs:772,1051`,
   `sqlite/event_insert.rs:541`). So a domain can move onto `entries` alone, gaps are impossible,
   and cross-domain order survives while `events` still exists. `entries.context` / `entries.head`
   are written only by the domains that need them.
4. **No version row, no shape check** (design.md "Schema"). Opening a pre-L4 dev root will not have
   the new tables; dev roots are recreated, not migrated. Flagged as a risk, not solved here.
5. **Protocol bumps are part of the slice that changes the wire.** `protocol/app-server/v86.ts`
   (24,244 lines) and `v86.schema.json` (46,811) are generated from Rust and asserted by
   `src/app_server/schema.rs:2092`; TUI and Web Console import `v86.ts` directly
   (`tui/src/app-server/client.ts:5`, `tui/src/app-server/session-readers.ts:21`). A bump renames
   the file and updates those imports plus `examples/app-server/connect.mjs:7`
   (`SUBPROTOCOL` at `src/app_server/transport/websocket.rs:34`).
6. **The compound cut dissolves with its domains.** `CheckpointReadCut`
   (`crates/rustx-durable/src/observation/cut.rs:29-47`) has five parts; each part is deleted by the
   domain slice that owns it, and L4-26 replaces the residue with one seq/ordinal bound. Measured
   spread: `source_cut` 547 occ/119 files, `domain_revisions` 248/74, `collection_cuts` 212/59,
   `canonical_foreground` 115/37, `live_publication` 109/32.

## 2. Checks that prove a slice

| Check | Command / target |
|---|---|
| C1 counter | `cargo test --lib -- runtime_client::host::tests::commit_count_tests` — asserts 3 (text) / 6 (one-tool); a slice may only hold or lower these |
| C2 durable boundary | `cargo test --test durable` (`tests/durable/main.rs`: `publication`, `recovery`, `transcript_history`, `pending_inbound`, `interaction_audit`) |
| C3 crash boundary | `cargo test --lib -- boundary_suites::durable` (`tests/boundary/durable/process_death`, `content.rs` 3,036 lines) |
| C4 scripted contracts | `cargo test --lib -- scripted_suites::` (agent, context, durable, app_server) |
| C5 store unit | `cargo test -p rustx-durable` (5,413 lib tests at L1) |
| C6 clients | `pnpm --dir tui test` (1,398), `pnpm --dir web-console test` (5,525) |
| C7 protocol drift | `cargo test --lib -- app_server::schema` + `generate_app_server_protocol` example |
| C8 write work | `cargo test -p rustx-durable -- turn_write_work_tests` (`warmed_turn_write_work_is_fixed`) |

Every slice runs C1, C5 and the suites that name its domain; slices that touch the wire also run
C6 and C7.

## 3. Ordered slices

Sizes are touched lines (deleted + added), estimated from the per-file HEAD line counts in
`/tmp/rd-lines.txt` plus the `git grep` call-site counts. "src occ" counts occurrences in `src/`.

### Phase A — foundation and the isolated record families (no entry ordering needed)

**L4-01 `generic-records`** — foundation, nothing deleted.
- Adds: `crates/rustx-durable/src/records/{mod,sql,entries,documents,submissions,tasks}.rs`; the six
  tables in `create_schema`; one `conversations` row written by `bind_identity`
  (`sqlite/schema.rs:894+`); `entries.position` sharing `next_event_sequence`.
- API: `append_entry`, `read_entries(from,to)`, `put_submission`, `put_task`,
  `put_document_base` / `append_document_revision` / `retire_document`, `read_document`.
  Latest-history documents delete earlier revisions on a base (design-2:465).
- Call sites: 0 in `src/`; new unit tests only.
- Size: +1,500 / -0. Risk: low. Depends on: nothing.
- Check: C1 unchanged (3/6), C5, C8. Proves the tables open, commit and read on a real turn.

**L4-02 `state-documents`** — goal, agent authorities, state observation previews.
- Removes: `goal_state` (`schema.rs:530`), `state_observation_sources` (`schema.rs:741`),
  `state_observation_fields` (`observation_request/state_preview.rs:174`), `agent_authorities`
  (`schema.rs:807`).
- Target: `documents` kind `goal` / `authority` (latest-history); state previews recomputed from the
  goal/todo/context document on read.
- Deletes: `sqlite/observation_state.rs` (521), `state_preview.rs` (240) + `state_preview_tests.rs`
  (359), goal write/read in `sqlite/inbox.rs` (`write_goal` :83, `accept_goal_round` :139,
  `load_goal` :80), the `domain_revisions` state entries of the compound cut.
- Call sites: `load_goal` 26 src occ/1 file, `write_goal` 2, `accept_goal_round` 5;
  `domain_revisions` 248 occ/74 files (state subset ≈ 1/3); `src/runtime_client/state_observation.rs`
  (176), `src/runtime_client/domain.rs` (947).
- Size: -1,600 / +500. Risk: low (single-writer, no ordering). Depends on: L4-01.
- Check: C1, C5, `scripted_suites::` goal/todo suites, C6 (Web `ContextSeat`, TUI `/todos`).

**L4-03 `schedule-records`** — schedules and scheduled workflow starts.
- Removes: `schedule_control`, `schedules`, `schedule_commands` (`sqlite/schedule.rs:26,28,31`),
  `scheduled_workflow_starts`, `scheduled_workflow_effects` (`sqlite/scheduled_workflow.rs:26,30`).
- Target: `documents` kind `schedule` (definition, latest-history), `submissions` channel
  `schedule` (command receipts, `status` `queued|done`), `tasks` kind `scheduled_start`.
- Call sites: `schedules` 126 occ/52 files (11 src, 27 client); `schedule_summary` 33/11;
  `scheduled_workflow_get` 24/9; `ScheduleStore` 24/16.
- Deletes: `sqlite/schedule.rs` (960), `sqlite/schedule_read.rs`, `sqlite/schedule/tests.rs`
  (1,170), `sqlite/scheduled_workflow.rs` (822), `scheduler.rs` (714), `store/schedule.rs` (68),
  `store/scheduled_workflow.rs` (94), `src/runtime/workflow/scheduled/*`.
- Size: -3,600 / +900. Risk: medium — `schedule_control.next_ordinal` is a singleton counter and
  the CAS/prune path has its own recovery (`schedule/recoverStorage`, `workflow/scheduled/getRecovery`).
- Depends on: L4-01. Check: C1, C5, `tests/scripted/app_server` schedule suites, C6.

**L4-04 `hooks-tasks`**
- Removes: `hook_occurrences`, `hook_submissions`, `hook_runs` (`sqlite/hooks/schema.rs:5,20,27`).
- Target: `tasks` kind `hook_occurrence` / `hook_run` (status `pending|running|waiting|terminal`,
  `due_at` for the budget clock), `submissions` channel `hook`.
- Call sites: `HookStore` 10 occ/9 files, `start_hook_budget` 11/6, `displace_submission` 9/4.
- Deletes: `sqlite/hooks.rs` (745), `sqlite/hooks/{schema,journal,budget}.rs` (573),
  `sqlite/hooks/tests.rs` (369), `src/runtime/hooks/*` (1,853, partially), `stop_hooks.rs` (333).
- Size: -2,900 / +800. Risk: medium — the 0..3 run state machine with claim epochs must survive a
  crash mid-claim; `tests/boundary/durable/process_death` covers it.
- Depends on: L4-01. Check: C1, C3, C5, `tests/scripted/agent` hook suites.

**L4-05 `workflow-documents`**
- Removes: `workflow_definition_snapshots`, `workflow_snapshot_chunks`, `workflow_run_snapshots`
  (`sqlite/workflow_snapshot.rs:21,31,37`).
- Target: `documents` kind `workflow-definition` (content-addressed key, rewindable revisions) and
  `documents` kind `workflow-run` binding; chunk reads become whole-document reads.
- Call sites: `src/app_server/workflow_documents.rs` (901), `session/workflowRunSnapshotHeader`,
  `session/workflowRunSnapshotChunk`, `conversation/workflowRunSnapshot*`
  (`src/app_server/protocol.rs` vocabulary), `workflow_run_snapshots` 9 occ/2 files.
- Deletes: `sqlite/workflow_snapshot.rs` (997), `sqlite/workflow_trace/*`,
  `tests/scripted/app_server/workflow_run_snapshot.rs` (2,387).
- Size: -3,400 / +900. Risk: medium — chunked reads are a wire method; a slice that keeps the
  methods but returns one document is the lightest landing.
- Depends on: L4-01. Check: C1, C4, C5, C6 (run-canvas snapshot reader).

**L4-06 `auxiliary-calls`** — auxiliary call state machines and titles.
- Removes: `auxiliary_calls`, `auxiliary_requests`, `auxiliary_retries`, `auxiliary_title_calls`,
  `auxiliary_title_sources` (`sqlite/auxiliary/schema.rs:45,54,73,80,85`).
- Target: `tasks` kind `auxiliary_call` (one row per call, attempts in `record`),
  `documents` kind `title` for generated titles, `entries` for the settled result.
- Call sites: `load_auxiliary_call` 64 occ/26 files (10 src); `auxiliary_audit_cut` 162/30 (12 src)
  stays until L4-07; `src/runtime_client/auxiliary.rs` (891), `src/runtime/auxiliary/*` (11,535
  incl. tests).
- Deletes: `sqlite/auxiliary/{rows,read,commit}.rs` (1,944), parts of `sqlite/auxiliary.rs`.
- Size: -3,200 / +1,000. Risk: medium — 0..2 request ordinals and retry links are read by
  `auxiliary/status`, `auxiliary/result`, `auxiliary/submissionLookup`.
- Depends on: L4-01. Check: C1, C2 (`tests/durable/interaction_audit.rs` 1,872),
  `tests/scripted/durable/auxiliary_supervision.rs` (1,571), C5.

**L4-07 `auxiliary-audit-facts`**
- Removes: `auxiliary_audit_facts` (`sqlite/auxiliary/schema.rs:90`),
  `inherited_auxiliary_audits` (`sqlite/auxiliary_lineage.rs:62`).
- Target: derived on read from `entries` (call lifecycle facts already exist as events); no table.
- Call sites: `auxiliary_audit_cut` 162 occ/30 files; `read_auxiliary_audit` 6; `seed_with_audits` 5.
- Deletes: `sqlite/auxiliary/audit.rs` (762), `sqlite/auxiliary_lineage.rs` (2,059, audit half),
  `sqlite/auxiliary/tests/ownership.rs` audit cases (2,251 total).
- Size: -3,000 / +300. Risk: medium — the audit offset ordering is a read contract
  (`auxiliary_audit_total`, `audit_offset`).
- Depends on: L4-06. Check: C1, C2, C3, C5.

**L4-08 `inbound-submissions`**
- Removes: `pending_inbound` (`schema.rs:548`), `inbound_correlation` (`schema.rs:557`).
- Target: `submissions` channel `inbound`, `id` = inbound sequence, `correlation`, `status`
  `queued|adopted|removed`; the adopted user message is an `entries` row.
- Call sites: `accept_inbound` 207 occ/53 files (17 src), `load_pending` 185/40,
  `adopt_pending_batch` 131/48, `select_pending_batch` 123/31, `InboxStore` 76/54.
- Deletes: `sqlite/inbox.rs` pending half (1,280), `inbox.rs` (1,361) pending types,
  `sqlite/inbox/tests.rs` (956) + `tests/pending_transaction.rs` (338).
- Size: -4,200 / +1,200. Risk: high — edit/remove/steer of queued input, exactly-once correlation
  and the acceptance reply durability (`src/app_server/command.rs`) all ride here.
- Depends on: L4-01. Check: C1, C2 (`tests/durable/pending_inbound`), C3, C4, C5, C6.

**L4-09 `inbox-adopt-fusion`** — operator decision 6.
- Removes: the standalone adopt commit on the busy path; queued submissions are placed inside the
  next request-start or settlement commit.
- Call sites: `adopt_pending_batch` 131 occ/48 files, `observe_idle_adoption`
  (`sqlite/inbox.rs:35`), `accept_and_start_attempt` (:224).
- Size: -800 / +600. Risk: high — changes the commit cadence the counter test locks.
- Depends on: L4-08. Check: C1 **with the busy-path scenario added** (trail 2026-12-05T16:45), C3, C4.

### Phase B — publication plane (live document + entries)

**L4-10 `publication-live-document`**
- Removes: `publication_streams` (`live_content.sql:30`), `publication_frames` (`schema.rs:784`),
  `publication_metadata_segments`, `publication_observation_blocks`,
  `publication_observation_counts` (`live_content.sql:17,22,26`).
- Target: `documents` kind `live` (scope = conversation, latest-history) with
  `document_revisions.form='append'` for streamed suffixes; the in-memory
  `HeldPublication` (`sqlite/publication/held.rs`, 151) stops being an in-memory SQLite database
  (`held.rs:22-46` creates one from `live_content.sql`) and becomes a plain struct.
- Also removes the `live_publication` component of the compound cut (109 occ/32 files).
- Call sites: `stage_publication_frames` 98 occ/11 files, `commit_publication_terminal` 59/11,
  `PublicationStore` 23/18, `publication_frames` 40/10, `publication_streams` 39/14.
- Deletes: `sqlite/publication.rs` (910, frame half), `sqlite/content.rs` frame indexers
  (`index_frame` :1521, `index_publication_metadata` :1152, `live_headers` :1415,
  `frame_receipt` :1222), `sqlite/observation/publication_header.rs` (129) + tests (323),
  `src/runtime_client/projection/publication.rs` (1,081) frame paths.
- Size: -4,500 / +1,400. Risk: high — 100 ms publish / 1 s persist cadence and the
  `held_partials_commit_once_per_elapsed_second` test (`commit_count_tests.rs:258`).
- Depends on: L4-01. Check: C1 (both tests), C2 (`tests/durable/publication.rs` 4,652),
  `tests/scripted/agent/publication.rs` (1,094), C3, C5, C6.

**L4-11 `publication-proposals`**
- Removes: `publication_proposals` (`schema.rs:791`).
- Target: `entries` — `ToolCallRequested` / `ToolExecutionStarted` / `ToolExecutionCompleted`
  already carry call id, tool id and settlement; the P<U<C proposal ownership check goes.
- Deletes: `sqlite/publication/proposal.rs` (733), `validate_audit_proposal_ownership`,
  `validate_proposal_frames`, `load_publication_proposal_owners`.
- Call sites: `publication_proposals` 29 occ/7 files; `ProposedToolCall` in the audit payload
  (goes with L4-12).
- Size: -1,400 / +300. Risk: medium — tool authorization ordering (`start_tools: []` path).
- Depends on: L4-10. Check: C1 (one-tool turn stays 6), C2, C4, C5.

**L4-12 `publication-audit-removal`** — operator decision 10 (1) + ui-impact "REMOVE".
- Removes: `publication_audits` (`schema.rs:803`), `audit_observation_blocks` (`schema.rs:513`),
  the `publication_audit` transcript item, `consolidate_audit_content`, `settle_publication_audit`,
  `load_publication_audit`, `content::settle_audit` (`sqlite/content.rs:1696`).
- Target: nothing — only the settled message and the terminal failure reason remain.
- Call sites: `PublicationAudit` 101 occ/38 files (7 src, 5 client);
  `protocol/app-server/v86.ts` (`PublicationAudit` :14571, `PublicationAudit1/2` :19985/:20041,
  `publication_audit` item :6561); Web `client/publication-heads.ts` (24),
  `app/agent/AgentTranscript.tsx` (756), `TurnTail.tsx`; TUI `ui/components/transcript.ts` (830),
  `presentation/projection.ts`, `presentation/state.ts`.
- Protocol: **v86 → v87** (item enum + audit payload), regenerates `v86.*` as `v87.*`.
- Size: -6,000 / +400 (9k of the deleted lines are tests:
  `tests/durable/publication.rs`, `tests/scripted/agent/publication.rs`,
  `tests/boundary/durable/process_death/conformance.rs`, `tests/boundary/mcp_recovery.rs`,
  `src/runtime_client/host/tests.rs`, `src/runtime_client/projection/tests.rs`).
  **Split if needed:** L4-12a Rust + protocol (store, `src/agent/execution`, `src/runtime_client`,
  schema regeneration), L4-12b TUI + Web Console + `examples/`. They must land as one protocol
  version, so if split, 12a lands with the wire change and 12b with the clients in the same push.
- Risk: high — the audit is the only record of released-but-non-canonical output.
- Depends on: L4-10, L4-11. Check: C1, C2, C3, C4, C5, C6, C7.

**L4-13 `interrupted-response-aborted-entry`** — pi `convertPartial`.
- Removes: the interrupted-response path that writes an audit instead of a message.
- Target: `entries` — the last committed partial becomes an aborted assistant entry
  (`AssistantMessageCommitted` with an aborted marker), so the transcript shows it as an ordinary
  non-canonical assistant row.
- Call sites: `src/agent/execution/publication.rs:394` (`settle_publication_audit`),
  `src/agent/execution/recovery.rs:277,333,488`, `src/agent/execution/step.rs:355,383`,
  `src/agent/execution/request.rs:564`; client `aborted` 336 occ/130 files (101 client),
  `web-console/test/interrupted-response.test.tsx` (122).
- Size: -900 / +700. Risk: high — recovery classification (`recovery.rs` 3,037).
- Depends on: L4-12. Check: C1, C2, C3, C4, C5, C6.

### Phase C — trajectory storage (frozen request documents) and the ten parity gaps

**L4-14 `request-document`** — design.md decision 11.
- Removes: `request_snapshots` (`schema.rs:721`), `request_snapshot_payloads` (`schema.rs:718`),
  `request_configurations` (`schema.rs:699`), `request_owners` (`sqlite/auxiliary/schema.rs:10`).
- Target: one **frozen** `documents` kind `request` per model request (key = request id, one
  revision): options, selected input, context order, references to its system-prompt and
  tool-catalog documents, predecessor id, digests/previews.
- Call sites: `RequestSnapshot` 342 occ/111 files (34 src, 3 client);
  `commit_model_turn_start` 289/58 (10 src); `read_request_snapshots` 50/22 (14 src);
  `RequestStore` 61/54.
- Deletes: `sqlite/request.rs` (1,074), `sqlite/request/snapshot.rs` (782),
  `sqlite/request_owner_shape.rs`, `model/snapshot.rs` (548) storage half,
  `tests/scripted/durable/request_tests.rs` (2,383) + `snapshot_validation.rs` (587).
- Size: -5,500 / +1,600. Risk: high — request start must stay durable before the provider call
  (decision 1) and `ModelRequestStarted` is the trajectory's request boundary.
- Depends on: L4-01. Check: C1, C2, C4 (`tests/scripted/durable/request_tests.rs`), C5, C6.

**L4-15 `request-parity-fields`** — parity gaps 1, 2, 3, 10.
- Adds to the request document / usage record: provider id, max retries, retry delay,
  cache-write tokens, the full request options with no allowlist.
- Call sites: `src/observation/trace/types.rs` (`TraceRequestDetail`),
  `src/model/invocation_config.rs`, `src/model/types.rs` (`ModelUsage`),
  `src/provider/adapter/anthropic/mapping.rs`, `src/runtime_client/trace/detail.rs` (433),
  `src/runtime_client/trace/summary.rs`; Web `TrajectoryInspector.tsx` (896),
  `useTraceContent.ts` (107).
- Size: -300 / +900. Risk: low-medium (additive fields, one protocol bump if the payload grows —
  fold into the next bump rather than its own).
- Depends on: L4-14. Check: C4, C5, C6, `web-console/test/trajectory.test.tsx` (1,903).

**L4-16 `prompt-tool-catalog-documents`** — decision 11 + parity gap 7.
- Removes: `request_trace_catalog_versions` (`schema.rs:748`), `request_trace_catalogs`
  (`schema.rs:754`), `request_trace_definitions` (`schema.rs:762`).
- Target: `documents` kind `system-prompt` and `tool-catalog`, stored **once per change**,
  content-addressed key; each request document references the digests it used. Nested call schemas
  come from the owning request's catalog (gap 7).
- Call sites: `sqlite/observation_trace/catalog.rs` (140) + `catalog_tests.rs` (511),
  `observation_trace/{event,canonical,inspection,request,storage}.rs` (2,452),
  `src/runtime_client/trace/{tool,record,detail}.rs`, Web `app/trajectory/workflow.ts` (37).
- Size: -3,400 / +900. Risk: medium — a request may point at a catalog revision that changed
  mid-turn; the reference, not the current catalog, is authoritative (parity §4.2).
- Depends on: L4-14. Check: C4, C5, C6, `src/runtime_client/trace/tests.rs` (5,559).

**L4-17 `request-source-readers`** — size split of one domain, read side first.
- Removes the paged read path: `sqlite/observation_request/composed/{read,fragments,nodes}.rs`
  (2,102) and `composed.rs` (475); readers decode the whole request document.
- Call sites: `session/traceValueRead`, `session/traceContentRead`,
  `conversation/checkpointValueRead` (`src/app_server/protocol.rs:719-767,954-967`);
  `content_read` 97 occ/32 files (15 src).
- Size: -2,800 / +500. Risk: medium — read CPU on large requests; the bounded-read tests
  (`sqlite/bounded_work_tests.rs` 1,108) must be rewritten or deleted.
- Depends on: L4-14. Check: C3 (`tests/boundary/durable/content.rs`), C5, C6.

**L4-18 `request-source-indexes`** — write side of the same domain.
- Removes: `request_source_pages`, `request_source_scalars`, `request_source_roots`
  (`sqlite/observation_request/composed/schema.rs:5,9,13`) and the writer modules
  (`composed/{index,page_codec,scalar,fact_spool,record,part_capture,measurement,weights,width_table,profile}.rs`
  1,942) plus their tests (~2,000).
- Target: nothing — the request document is the authority.
- Size: -4,400 / +100. Risk: low once L4-17 landed (no reader left).
- Depends on: L4-17. Check: C1 (fewer writes), C5, C8.

**L4-19 `native-input-manifest`**
- Removes: `native_input_items`, `native_input_nodes` (`sqlite/manifest.rs:51,52`).
- Deletes: `sqlite/manifest.rs` (689), `sqlite/manifest/geometry.rs` (241),
  `sqlite/manifest/tests.rs` (648), `sqlite/native_request.rs` (482), `native_request_tests.rs` (555).
- Target: the selected-input manifest lives in the request document.
- Size: -2,300 / +200. Risk: low-medium — the Merkle witness was the page-authenticity proof
  (ui-impact guarantee 5, no visible control).
- Depends on: L4-14. Check: C5, C4.

**L4-20 `request-contexts-associations`** — parity gaps 8 and 9.
- Removes: `request_trace_contexts` (`schema.rs:778`), `trace_adoption_members` (`schema.rs:771`),
  `tool_association_origin_sets` (`schema.rs:703`), `tool_association_nodes` (`schema.rs:708`).
- Target: ordered context ids + contribution metadata in the request document; adoption membership
  in the adoption entry; system and context rows emitted at their event position (gaps 8, 9 — a
  projection change in `src/runtime_client/projection/*` and the Web ledger).
- Call sites: `sqlite/associations/origins.rs` (126), `sqlite/observation_trace/request.rs` (201),
  `sqlite/observation_trace/canonical.rs` (435), `src/runtime_client/projection/read.rs` (819),
  `read_domains.rs` (375); Web `TrajectoryLedger.tsx` (177), `TrajectoryRow.tsx` (163).
- Size: -2,600 / +800. Risk: medium — anchoring changes move ledger rows in the trajectory view.
- Depends on: L4-14, L4-16. Check: C4, C5, C6, `web-console/test/trajectory.test.tsx`.

**L4-21 `trajectory-search`** — parity gap 4.
- Adds a server-side search over stored entries (one App Server method) and points the client at
  it; `web-console/src/app/trajectory/search.ts` (51) stops searching loaded previews only.
- Size: -100 / +700. Risk: low. Depends on: L4-14 (entries carry bodies).
- Check: C4, C5, C6, C7 if a method is added.

**L4-22 `live-partial-and-tool-result`** — parity gaps 5 and 6.
- Live partials and first-token time come from the in-memory live state (no storage); a live raw
  tool-result watch over the running execution.
- Call sites: `src/runtime_client/trace/live.rs` (358), `src/runtime_client/trace_observation.rs`
  (767), `src/runtime_client/host/publication.rs` (697).
- Size: -200 / +900. Risk: medium — new watch surface, no storage.
- Depends on: L4-10. Check: C4, C5, C6.

### Phase D — observation/content read machinery and the cut

**L4-23 `observation-block-headers`**
- Removes: `observation_block_headers` (`schema.rs:505`).
- Target: block display headers computed from the message/entry JSON on read.
- Call sites: `observation_block_headers` 30 occ/9 files (0 src); `sqlite/observation.rs` (1,811)
  header paths, `sqlite/observation/index.rs` (1,120).
- Size: -1,800 / +400. Risk: medium — headers are the cheap path behind
  `conversation/checkpointPage` and `session/historyPage`.
- Depends on: L4-01. Check: C2 (`tests/durable/transcript_history.rs` 1,436), C5, C6.

**L4-24 `transcript-spine`**
- Removes: `transcript_entries` (`schema.rs:518`) and its audit index
  (`schema.rs:819`).
- Target: ordering derived from entry positions; bounded headers no longer copied.
- Call sites: `transcript_entries` 168 occ/43 files (2 src); `append_transcript_reference`
  15/6; `sqlite/canonical/transcript.rs` (509); `src/observation/transcript.rs` (603),
  `transcript/prepared.rs` (304), `transcript/prepared/body.rs` (492),
  `prepared_transcript_tests.rs` (598).
- Size: -3,200 / +700. Risk: high — this is the paging spine for transcript, deliveries and
  pending interactions.
- Depends on: L4-23. Check: C2, C3, C4, C5, C6.

**L4-25 `content-whole-entry`** — operator decision 10 (3).
- Removes: `content_source_ids`, `content_segments`, `content_frontiers` (`live_content.sql:1,5,10`),
  `canonical_binary_sources`, `canonical_binary_segments` (`sqlite/content_binary.rs:12,18`).
- Target: reads decode the whole entry/ledger record and slice in memory; binary stays in
  `ArtifactStore` files.
- Deletes: `sqlite/content.rs` (2,062), `sqlite/content_binary.rs` (184) + `content_binary_tests.rs` (489),
  `sqlite/content_{encoding,keys,metadata}.rs` (563), `read_layout.rs` (2,036) + `read_layout/*`
  (1,460), `content_inline_tests.rs` (951), `content_source_read_tests.rs`,
  `observation_source_read_tests.rs`, `observation_tool_source_read_tests.rs`,
  `sqlite/bounded_work_tests.rs` (1,108).
- Call sites: `content_read` 97 occ/32 files (15 src); `content_frontiers` 110/35;
  `content_segments` 51/19; `tests/boundary/durable/content.rs` (3,036).
- Size: -8,000 / +900. **Split:** L4-25a `content_segments`/`content_source_ids` +
  `content.rs` write path and the ranged readers; L4-25b `content_frontiers` +
  `canonical_binary_*` + `read_layout/*` (the seekable byte layer).
- Risk: high — read CPU on large tool results; the binary oracle index has no replacement, so
  external-change detection for artifacts goes.
- Depends on: L4-10, L4-14, L4-24 (all content source kinds must be gone first: live, audit,
  request, canonical, pending).
- Check: C2, C3, C5, C6, C8.

**L4-26 `cuts-one-bound`** — operator decision 10 (4).
- Replaces what is left of `CheckpointReadCut` with one seq/ordinal bound:
  `{conversation_id, through, ordinal}`; deletes `observation/cut.rs` (90),
  `observation/metadata/read_cut.rs` (116) + tests (257), `ReadCutMap`, `ObservationCollectionCut`.
- Call sites: `CheckpointReadCut` 514 occ/117 files (45 src, 51 client, 5 crates, 16 tests);
  `source_cut` 547/119; `collection_cuts` 212/59; `canonical_foreground` 115/37;
  `ObservationReadCut` 304/69; `observation_read_cut` 381/83 (32 src).
- Protocol: **v87 → v88** (or v88 if L4-12 was skipped); regenerates the protocol files.
- Size: -4,500 / +1,200. Risk: high — every paging client reads the cut; Web
  `CompactionInspection.tsx:76` prints `cut.through`.
- Depends on: L4-02 (domain_revisions), L4-10 (live_publication), L4-23/24/25 (source_cut),
  L4-20 (collection_cuts).
- Check: C2, C3, C4, C5, C6, C7.

### Phase E — canonical history and the journal onto `entries`

**L4-27 `canonical-tool-calls`**
- Removes: `canonical_tool_calls` (`schema.rs:585`).
- Target: tool-call/result linkage inside assistant and tool entry records (call ids, no adjacency
  inference).
- Call sites: `canonical_tool_calls` 69 occ/32 files (26 crates, 2 client).
- Size: -1,800 / +500. Risk: medium — the observation columns on this table are already derived.
- Depends on: L4-01, L4-11. Check: C2, C4, C5, C6.

**L4-28 `surface-ops`**
- Removes: `surface_ops` (`schema.rs:659`).
- Target: entry order + `entries.head` markers (Surface revisions become entry positions; the
  boundary derivation already landed in `50e540dad`).
- Call sites: `surface_ops` 22 occ/13 files; `session/boundaries`, `session/messageBoundary`,
  `session/messageVersions` (`src/app_server/protocol.rs`).
- Size: -1,500 / +600. Risk: high — Surface revision is a wire identity used by fork, message
  versions and paging.
- Depends on: L4-27. Check: C2, C4, C5, C6.

**L4-29 `message-ledger`**
- Removes: `message_ledger` (`schema.rs:562`).
- Target: canonical message bodies as `entries` records (`context` 1 or 2).
- Call sites: `message_ledger` 279 occ/71 files (59 crates); `CanonicalStore` 190/137 (66 src);
  `load_canonical` 419/121 (44 src), `append_canonical` 312/93, `load_head` 367/98.
- Deletes: `sqlite/canonical.rs` (2,113), `sqlite/canonical/ledger.rs` (981),
  `store/canonical.rs` (1,158), `sqlite/canonical/{first_human,tests/*}.rs` (~2,400).
- Size: -8,500 / +2,000. **Split:** L4-29a writers + `append_canonical` (the commit path);
  L4-29b readers (`load_canonical`, `load_head`, projection reads, archive, export).
- Risk: high — this is the canonical history every read path uses.
- Depends on: L4-27, L4-28. Check: C1, C2, C3, C4, C5, C6.

**L4-30 `projection-compaction`**
- Removes: `projection_checkpoints` (`schema.rs:666`), `projection_activations` (`schema.rs:672`),
  `projection_head` (`schema.rs:687`), `compaction_operations` (`schema.rs:691`).
- Target: `entries` with `context=3` and `head` for `CompactionCompleted`; the candidate body as a
  `documents` kind `checkpoint`; `projection_head` becomes the newest head entry.
- Call sites: `commit_projection` 151 occ/45 files, `projection_head` 283/87 (31 src, 21 client),
  `projected_history` 97/46, `read_lineage_cut` 72/24, `compaction_operations` 101/30 (13 client),
  `ProjectionStore` 74/70.
- Deletes: `sqlite/projection.rs` (2,067), `sqlite/projection/{store,coverage}.rs` (654),
  `sqlite/compaction_resources.rs` (412), `tests/scripted/durable/projection_tests.rs` (4,415).
- Size: -6,500 / +1,500. **Split** if needed: L4-30a checkpoints/activations/head, L4-30b
  compaction operations + receipts.
- Risk: high — compaction is re-activatable today; the itemized historical projection is already
  removed (`8fed395e0`), so only summary/head must survive.
- Depends on: L4-29. Check: C1, C2, C3, C4 (`tests/scripted/context/compaction_pipeline.rs` 1,691), C5, C6.

**L4-31 `events-observation-columns`**
- Removes: the 31 `observation_*` columns on `events` (27 stored + 4 generated hole/head
  counters) and the 16 generated key columns (`attempt_key`, `turn_key`, 14 JSON extracts) —
  `sqlite/schema/events.rs:18-82` — plus the 19 inline `events_*` indexes
  (`schema.rs:813-831`) and the 18 `PRESENTATION_INDEXES` (`schema.rs:424-500`).
- Deletes: `sqlite/observation_event.rs` (1,183), `observation_execution.rs` (941),
  `observation_turn.rs` (622), `observation_members.rs` (712), `observation_statistics.rs` (819),
  `observation_receipt.rs` (613), `observation_identity.rs` (116),
  `observation_occupancy.rs` (331), `observation_projection.rs` (195),
  `observation_checkpoint.rs` (78), `observation_codec.rs` (356) and their share of the ~5,200
  observation test lines.
- Target: read-time derivation over `entries.record`; a small `(conversation, position, kind)`
  index is allowed, nothing else.
- Call sites: `observation_statistics` 219 occ/37 files, `observation_occupancy` 59/21,
  `ObservationStore` 107/92 (39 src).
- Size: -9,000 / +1,500. **Split:** L4-31a trace/statistics/occupancy columns,
  L4-31b turn/execution/members/receipt columns.
- Risk: high — these columns are what makes reads cheap; `turn_write_work_tests.rs:84` counts
  index cells.
- Depends on: L4-29 (bodies on entries), L4-26 (cuts no longer carry an observation frontier).
- Check: C1, C5, C8, C2, C3.

**L4-32 `journal-entries`**
- Removes: `events` (`sqlite/schema/events.rs:18`), `sqlite/event_insert.rs` (614) + guards,
  `sqlite/event_heads.rs` (65), `sqlite/journal.rs` (2,069) write path, `schema/events.rs`.
- Target: `entries` — `(conversation_id, position)` PK, `kind` = `RuntimeEvent` variant,
  `record` = event JSON. The wire contract (`RuntimeEventEnvelope` sequences) is unchanged.
- Call sites: `read_events` 431 occ/151 files (69 src, 203 src occ), `append_event` 435/95,
  `JournalStore` 155/142, `presentation_frontier` 168/54.
- Size: -6,000 / +1,800. Risk: high — the event id identity constraint
  (`schema/events.rs:3-11`) and the gap-free sequence contract.
- Depends on: L4-31. Check: C1, C2, C3, C4, C5, C6.

**L4-33 `store-root`**
- Removes: `rustx_store` (`schema/store_root.rs:9`), `lifecycle_state` (`schema.rs:832`),
  `bootstrap_identity` (`schema.rs:611`).
- Target: `conversations.record` (counters, recovery frontier, statistics) + in-memory counters per
  writer; terminal markers derived from entries; `bootstrap_identity` has no pointer-fork meaning.
- Call sites: `lifecycle_state` 58 occ/19 files; `bootstrap_identity` 61/17;
  `rustx_store` has 23 UPDATE sites (`domain-map.md:35`).
- Deletes: `sqlite/schema/store_root.rs`, `sqlite/idle_cache.rs` (231), parts of
  `sqlite/recovery_frontier.rs` (893), `sqlite/reading.rs` (910).
- Size: -3,000 / +900. Risk: high — every writer reads the root row; recovery classification
  depends on it.
- Depends on: L4-32. Check: C1, C2, C3, C5.

### Phase F — L5: one `store.sqlite` per Session

**L5-01 `session-file-and-keys`**
- Path: `sessions/<sid>/store.sqlite`; `conversations` rows for every node and child
  (`parent_id`, `parent_through`, `owner_id`, `owner_agent`).
- Work: widen every local key to `(conversation_id, key)` — `domain-map.md:288-300` lists ~20
  colliding PKs (`message_ledger.position`, `events.sequence`, `surface_ops.revision`,
  `request_snapshots.started_sequence`, `projection_activations.activation`, `schedules.ordinal`,
  `goal_state.singleton`, `projection_head.id`, `hook_submissions.correlation`, …); identity
  binding moves from file to row (`schema.rs:109-120` `validate_existing_identity`).
- Call sites: `conversation.sqlite` path in `src/local_runtime/session/creation.rs:418` and
  `src/runtime/subagent.rs:68`; ~90 production `SqliteConversationStore::open*` call sites in 40
  files; `child_conversation_store_path` 51 occ/20 files.
- Size: -1,500 / +3,500. Risk: high. Depends on: all L4 slices.
- Check: C1-C8.

**L5-02 `writer-thread-group-commit`**
- One writer thread per Session file per process; conversation writers send batches over a
  channel; drain up to 256 batches into one `BEGIN IMMEDIATE`, one savepoint per batch, reply in
  admission order; a SQL error poisons the Session store.
- Replaces `ConnectionOwner`'s single-connection mutex (`sqlite.rs:234-337`) and the per-call
  `TransactionBehavior::Immediate` sites.
- Size: -1,200 / +2,200. Risk: high — the 5 s busy handler (`sqlite.rs:412`) and the
  close/checkpoint semantics (`schema.rs:930`).
- Depends on: L5-01. Check: C1 (commits per turn must not rise), C3, C5, C8.

**L5-03 `leases-and-children`**
- Per-conversation exclusive lease file; child processes open the same Session file under their
  own lease and keep running if the parent dies; `conversations.owner_id` replaces the
  `SubagentOwnershipCommitted` journal fact as the parentage record.
- Call sites: `ConversationAccess` 66 occ/21 files, `ConversationExclusion` 17/5,
  `OwnershipLock` 9/5, `src/local_runtime/session_ownership.rs`,
  `src/local_runtime/composition/subagent_child.rs` (4,061), `src/local_runtime/subagent_child.rs`.
- Size: -1,000 / +1,800. Risk: high — cross-process locking is the crash-safety story.
- Depends on: L5-02. Check: C3, `tests/boundary/subagent/conformance.rs` (6,526),
  `tests/subagent/end_to_end.rs` (2,280), C5.

**L5-04 `session-wide-readers`**
- Archive, schedule listing and deletion become single-file operations: `src/session_archive.rs`,
  `src/local_runtime/session_runtime_manager/schedule.rs:360-368`,
  `src/local_runtime/session_deletion.rs`, artifact re-scoping under one Session directory.
- Size: -1,800 / +800. Risk: medium. Depends on: L5-01.
- Check: C4 (`tests/scripted/app_server/configuration/session_creation.rs` 4,605), C5, C6.

### Phase G — L6: pointer tree, fork copies, no clone

**L6-01 `pointer-tree-nodes`**
- `/tree` nodes become `conversations` rows with `parent_id` + `parent_through`; one recursive
  query reads the chain (design-2:471-487); a node with descendants is retired as a tombstone.
- Removes: `inherited_turn_provenance` (`schema.rs:627`), `inherited_response_provenance`
  (`schema.rs:639`), `inherited_message_membership` (`schema.rs:648`), `lineage_remap.rs` (168),
  the seed half of `initialize_lineage` (`sqlite/canonical.rs:375-610`), artifact byte copying
  (`src/local_runtime/session/artifacts.rs`).
- Call sites: `initialize_lineage` 130 occ/34 files (26 src), `prepare_tree_node` 22/13,
  `inherited_*` 123 occ, `remap_seed` 14/8.
- Size: -4,500 / +1,200. Risk: high — tree deletion and node origin history
  (`session/nodeOriginHistory`, `session/tree`).
- Depends on: L5-01..04. Check: C4, `src/local_runtime/session/tests/lineage_cuts.rs` (1,086),
  `tests/scripted/app_server/configuration/catalog_publication.rs` (1,122), C5, C6.

**L6-02 `fork-copies-new-session`**
- `/fork` copies the selected history into a **new Session's** file (one `INSERT … SELECT` in one
  transaction plus artifact copy), then the new Session is published in the catalog.
- Call sites: `prepare_fork_session` 31 occ/14 files, `thread/fork`, `session/branch`
  (`src/app_server/protocol.rs`), `src/local_runtime/session/lineage.rs`.
- Size: -1,500 / +1,000. Risk: high. Depends on: L6-01.
- Check: C4, C5, C6.

**L6-03 `remove-clone`**
- Removes `/clone`: `prepare_clone_session` 46 occ/14 src files, the TUI command
  (`tui/src/commands/registry.ts:67`, `tui/src/commands/dispatcher.ts:297,511-520`), the Web
  `tree.origin.clone` label (`web-console/src/locale/dictionaries/commands.ts:22,82`), and any
  App Server path that clones the full head.
- Size: -1,200 / +100. Risk: low-medium (user-visible removal, already decided: decision 2).
- Depends on: L6-02. Check: C4, C5, C6.

## 4. Dependency summary

```
L4-01 generic-records
 ├─ L4-02 state-documents ─────────────┐
 ├─ L4-03 schedule-records             │
 ├─ L4-04 hooks-tasks                  │
 ├─ L4-05 workflow-documents           │
 ├─ L4-06 auxiliary-calls → L4-07      │
 ├─ L4-08 inbound-submissions → L4-09  │
 ├─ L4-10 publication-live-document    │
 │    → L4-11 proposals → L4-12 audit-removal → L4-13 aborted-entry
 ├─ L4-14 request-document             │
 │    → L4-15 parity-fields            │
 │    → L4-16 prompt/tool-catalog → L4-20 contexts-associations
 │    → L4-17 source-readers → L4-18 source-indexes
 │    → L4-19 native-input-manifest    │
 │    → L4-21 search, L4-22 live-partial│
 ├─ L4-23 block-headers → L4-24 transcript-spine
 └─ L4-27 tool-calls → L4-28 surface-ops → L4-29 message-ledger
      → L4-30 projection-compaction → L4-31 event-columns → L4-32 journal → L4-33 root
L4-25 content-whole-entry  after L4-10, L4-14, L4-24
L4-26 cuts-one-bound      after L4-02, L4-10, L4-20, L4-23, L4-24, L4-25
L5-01 → L5-02 → L5-03, L5-04
L6-01 → L6-02 → L6-03
```

Phase A and the L4-14 request chain are independent of each other and can run in either order;
Phase D needs Phase B and C; Phase E needs Phase D; L5 needs all of L4; L6 needs L5.

## 5. Risks that cut across slices

1. **Protocol bumps.** L4-12 (audit item removal) and L4-26 (cut shape) each need a new App Server
   version. `v86.ts`/`v86.schema.json` are generated and imported by TUI and Web Console; a bump
   touches `src/app_server/schema.rs:2092`, `src/app_server/transport/websocket.rs:34`,
   `examples/app-server/connect.mjs:7` and every `protocol/app-server/v86.ts` import in `tui/` and
   `web-console/`. Two bumps, not one per slice.
2. **Pre-L4 dev roots.** No version row and no migration means an existing `conversation.sqlite`
   will not have the new tables. Dev roots must be recreated; this is the accepted cost of
   "no backward compatibility".
3. **Read CPU.** L4-17, L4-19, L4-23, L4-24, L4-25 and L4-31 all trade indexed reads for decode.
   The bounded-read tests (`sqlite/bounded_work_tests.rs`, `read_layout/*_tests.rs`,
   `tests/boundary/durable/content.rs`) must be rewritten or deleted in the same slice, and
   `turn_write_work_tests.rs` will show fewer index cells per turn.
4. **The counter test is the only quantitative gate.** It asserts 3/6 today; every slice must hold
   or lower it, and L4-09 must add the busy-path scenario. No slice may raise it.
5. **UI removals need operator approval per decision 7.** Approved so far (decision 10):
   publication audit, itemized historical projection, exact original-content reads, compound cut,
   simplified export. TUI `/context-model` stays: it is part of the trajectory, which keeps deepseek harness parity (decision 9); L4-17 and L4-19 must serve it from the frozen request document.

## 6. Open questions / not checked

1. Whether L4-12 should be one commit or two (Rust+protocol, then clients) — the protocol version
   cannot be split, so the answer depends on whether the operator accepts a two-commit push.
2. Whether `documents` needs a `position` column for rewindable documents before L4-29 (design-2
   uses it for fork "as of through"); L4-01 should decide it once.
3. Exact per-slice line estimates: derived from per-file HEAD line counts and `git grep`
   occurrence counts, not from a diff. Slices marked "split" are the ones I would split first.
4. Not checked: `tests/scripted/extensions/mod.rs` (4,248) and `tests/scripted/context/runtime_integration.rs`
   (5,029) reference `PublicationAudit`; their audit cases must be deleted in L4-12 but I did not
   enumerate them.
5. Not checked: whether any non-durable SQLite user exists outside `crates/rustx-durable`
   (`git grep` found none in `src/`).
6. Not checked: `docs/session-store/version-inventory.md` and `rustx-baseline.md` were not read;
   `domain-map.md` is cited at its own base `947dea653`, and the two tables it lists that no
   longer exist (`surface_observation_boundaries`, `contribution_emission_heads`) were removed in
   `50e540dad` / `a7f7cefaa`.
