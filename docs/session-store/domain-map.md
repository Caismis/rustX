# rustX durable store — domain map for a pi-durable-shaped rewrite

Read-only investigation. All line references are **HEAD `947dea653`** (`git show HEAD:<path>`); the
working tree is being edited concurrently by the version-gate removal task, so working-tree line
numbers drift. Nothing was modified except this file.

Evidence base: `/tmp/store-research-rustx.md`, `/tmp/store-research-pi.md`, source reads.
Markers: **[A]** append-only (insert, never rewritten), **[M]** mutable row(s), **[D]** derived
index/cache (recomputable from canonical rows + facts; dropping loses read speed, not information).

Scope: `crates/rustx-durable` (140,505 lines total / 110,552 production; `sqlite/` alone 81,870
production), `src/durable/mod.rs` (3-line re-export), `crates/rustx-conversation` (1,976 lines,
in-memory Surface contract only — no storage), `src/local_runtime/session*`,
`src/runtime/local_storage.rs`, `src/session_archive.rs`.

---

## 1. Every table, by domain (72 production tables)

Schema roots: `crates/rustx-durable/src/sqlite/schema.rs:558-1015` plus
`schema/store_root.rs`, `schema/events.rs`, `auxiliary/schema.rs`, `content_binary.rs`,
`manifest.rs`, `observation_request/composed/schema.rs`, `observation_request/state_preview.rs`,
`observation_trace/catalog.rs`, `schedule.rs`, `scheduled_workflow.rs`, `workflow_snapshot.rs`,
`hooks/schema.rs`, `auxiliary_lineage.rs`.
`turn_write_work_tests.rs` locks 7 commits (text) / 13 (one tool) per warmed turn; production
combines phases into 5+P / 11+P (see `/tmp/store-research-rustx.md` §3).

### 1.1 Store root, lifecycle, authority (4)

| Table | Rec | Marks | Records |
|---|---|---|---|
| `rustx_store` (`schema/store_root.rs:9`) | 1 row/file | **M** | conversation id, schema version, next inbound/journal/transcript counters, surface revision + compaction generation, recovery frontier, pending output stream, statistics blob. 23 UPDATE sites. |
| `bootstrap_identity` (`schema.rs:709`) | 1 row | **M** (digest/counts patched) | immutable seed count/digest, occupancy, projection + auxiliary-audit digests. |
| `lifecycle_state` (`schema.rs:952`) | n | **M** | zero-or-one terminal markers per lifecycle key (`attempt:…`, `turn:…`). |
| `agent_authorities` (`schema.rs:926`) | n | **A** (insert-only) | per-agent authorization JSON snapshot. |

`rustx_store` is the conversation's whole mutable root: every turn rewrites this one page
(`docs/pi-durable-cost-model/2026-11-12-fixed-cost-and-structure.md:109-111` attributes part of the
512-byte-page cost to it).

### 1.2 Inbound / goal (3)

| Table | Marks | Records |
|---|---|---|
| `pending_inbound` (`schema.rs:644`) | **M** (edit/remove/adopt-delete) | accepted-but-not-canonical user deliveries keyed by inbound sequence, body JSON, correlation. 4 UPDATE + 3 DELETE. |
| `inbound_correlation` (`schema.rs:653`) | **A** | correlation → accepted sequence (exactly-once mapping). |
| `goal_state` (`schema.rs:626`) | **M** singleton | current Goal snapshot + its observation header. |

### 1.3 Canonical conversation history + Surface (7)

| Table | Marks | Records |
|---|---|---|
| `message_ledger` (`schema.rs:658`) | body **A**, flags **M** | the canonical message bodies (`message_json`) in commit order; also derived flags/columns (`ordinary_user`, `ordinary_human`, `native_transcript`, `first_append_revision`, `boundary_indexed`, `observation_trace_summary`, `observation_identity_digest`, `observation_delivery_*`, title source text). 8 UPDATE sites. |
| `surface_ops` (`schema.rs:757`) | **A** | Surface append revisions (revision → ledger position). No replacement op. |
| `surface_observation_boundaries` (`schema.rs:594`) | **A/D** | ordinal → ledger position + surface revision (user-message boundaries). |
| `transcript_entries` (`schema.rs:582`) | **D**, patched **M** | ordering spine of references + copied bounded headers (`header_json`, `tool_result_json` ≤16 KiB), readiness flag. 8 UPDATE sites. Module doc: "derived transcript ordering spine" (`canonical/transcript.rs:1`). |
| `canonical_tool_calls` (`schema.rs:682`) | canonical **A**, observation cols **M** | tool call → result linkage per assistant block; 6 UPDATE sites fill observation digests/definition readiness. |
| `canonical_binary_sources` (`content_binary.rs:12`) | **A/D** | artifact id + readable end per binary block (oracle index over `ArtifactStore` files). |
| `canonical_binary_segments` (`content_binary.rs:18`) | **A/D** | 64 KiB chunk digests for external-change detection. |

### 1.4 Content byte indexes (3)

| Table | Marks | Records |
|---|---|---|
| `content_source_ids` (`schema.rs:597`) | **A/D** | alias string ↔ integer content-source id. |
| `content_segments` (`schema.rs:601`) | **D**, mutable bytes | ≤64 KiB body segments of canonical / pending / live / audit / request sources, keyed by numeric source id. 1 UPDATE (append-in-place) + DELETEs (GC of pending/live/goal). |
| `content_frontiers` (`schema.rs:606`) | **D** | per block/revision readable end + optional inline first chunk. DELETEs on GC. |

Module doc: "Transaction-owned byte indexes" (`content.rs:1`). These duplicate bytes already stored in
`message_ledger.message_json`, `events.event_json`, `request_snapshot_payloads.snapshot_json`, and
publication frame JSON, in order to serve ranged observation reads without decoding whole records.

### 1.5 Observation / display indexes (8)

| Table | Marks | Records |
|---|---|---|
| `observation_block_headers` (`schema.rs:569`) | **D/M** | per-block display header JSON for canonical messages; ON CONFLICT UPDATE (`observation.rs:683`). |
| `audit_observation_blocks` (`schema.rs:577`) | **D** | publication-audit block headers keyed by transcript position. |
| `observation_models` (`schema.rs:633`) | **D** | per-request encoded model payload references (`owner_anchor` → event sequence). |
| `state_observation_sources` (`schema.rs:839`) | **D/M** | domain (`goal`/`todos`/`context`) → source id + ledger/journal anchor. |
| `state_observation_fields` (`state_preview.rs:174`) | **D** | flattened JSON path/geometry preview rows for state domains; goal writes DELETE + re-insert (`observation_state.rs:31-48`). |
| `publication_metadata_segments` (`schema.rs:613`) | **D** | publication metadata text chunks by stream/block/revision. |
| `publication_observation_blocks` (`schema.rs:618`) | **D** | block ordinals (`creation_ordinal`, `tool_ordinal`) of a publication stream. |
| `publication_observation_counts` (`schema.rs:622`) | **D** | per stream revision totals. |

### 1.6 Request snapshots, owners, selected input, request Source (9)

| Table | Marks | Records |
|---|---|---|
| `request_snapshots` (`schema.rs:819`) | **A**, terminal cols **M** (9 UPDATE) | one row per model request: start/completion sequence, canonical frontier, input root + digest, manifest digest, retry links, observation summary. |
| `request_snapshot_payloads` (`schema.rs:816`) | **A** | the full serialized `RequestSnapshot` (system prompt, selected-input manifest, invocation, images, associations). This is the request authority. |
| `request_configurations` (`schema.rs:797`) | **A** | content-addressed (sha-256) shared configuration suffixes. |
| `request_owners` (`auxiliary/schema.rs:10`) | **A/M** | request id → agent `(attempt,turn,retry)` or auxiliary `(call,ordinal)` owner; terminal marker. |
| `request_source_pages` (`composed/schema.rs:5`) | **D**, fill-in **M** | content-addressed ≤64 KiB encoded source pages. |
| `request_source_scalars` (`composed/schema.rs:9`) | **D** | ≤16 KiB scalar sources by identity. |
| `request_source_roots` (`composed/schema.rs:13`) | **D** | per-snapshot source root metadata + checksum. |
| `native_input_items` (`manifest.rs:51`) | **A/D** | selected-input leaf JSON (≤64 MiB). |
| `native_input_nodes` (`manifest.rs:52`) | **D**, fill-in **M** | Merkle tree of selected input ordering + source witnesses. |

`composed.rs:1-2` states the intent: "Composed `RequestStart` inspection over the native immutable
selected-input tree… These optional augmentations own only allowlisted encoded bytes and authenticated
field geometry." Everything here except `request_snapshot_payloads` is an index over that payload.

### 1.7 Request Trace, associations, contribution heads (8)

| Table | Marks | Records |
|---|---|---|
| `request_trace_catalog_versions` (`schema.rs:846`) | **D/M** | shared tool-catalog versions keyed by configuration digest; `complete` flag maintained by 4 triggers (`observation_trace/catalog.rs:9-16`). |
| `request_trace_catalogs` (`schema.rs:852`) | **D** | event sequence → catalog id + witness + provisional message id. |
| `request_trace_definitions` (`schema.rs:860`) | **D** | catalog ordinal → tool id/identity digest. |
| `request_trace_contexts` (`schema.rs:876`) | **D** | per-event context headers. |
| `trace_adoption_members` (`schema.rs:869`) | **D** | adoption batch membership list. |
| `tool_association_origin_sets` (`schema.rs:801`) | **A/D** | content-addressed tool-association origin sets (≤64 MiB JSON). |
| `tool_association_nodes` (`schema.rs:806`) | **A/D** | Merkle node tree of associations (parent_id < id). |
| `contribution_emission_heads` (`schema.rs:882`) | **M** | latest emission per `(producer, semantic_key)`, with store-assigned logical-step origin. |

### 1.8 Projection / compaction (4)

| Table | Marks | Records |
|---|---|---|
| `projection_checkpoints` (`schema.rs:764`) | **A** | immutable compaction candidate bodies (fingerprint, candidate JSON, occupancy). |
| `projection_activations` (`schema.rs:770`) | **A**, observation col **M** | ordered historical installations (activation → checkpoint, ledger frontier, visible journal). |
| `projection_head` (`schema.rs:785`) | **M** singleton | current activation. |
| `compaction_operations` (`schema.rs:789`) | **A**, receipt col **M** | operation id + candidate fingerprint + commit receipt. |

### 1.9 Publication plane (4)

| Table | Marks | Records |
|---|---|---|
| `publication_streams` (`schema.rs:893`) | **M** (5 UPDATE) | one frozen release stream per provider request: next frame seq, terminal, settlement. |
| `publication_frames` (`schema.rs:903`) | **A** | stream frame JSON (this is the stream authority) + observation index flag. |
| `publication_proposals` (`schema.rs:910`) | **M** (4 UPDATE) | tool-call proposals per `(stream, call_id)`: frozen identity, started/completed, executed, settlement. |
| `publication_audits` (`schema.rs:922`) | **A** | immutable audit JSON for non-canonical settlements. |

### 1.10 Auxiliary calls & titles (6)

| Table | Marks | Records |
|---|---|---|
| `auxiliary_calls` (`auxiliary/schema.rs:45`) | **A/M** terminal | call id, start/settle sequence, outcome (≤3 requests per call). |
| `auxiliary_requests` (`auxiliary/schema.rs:54`) | **A/M** terminal | per-call request ordinal 0..2, model, invocation JSON. |
| `auxiliary_retries` (`auxiliary/schema.rs:73`) | **A** | retry links request → next ordinal. |
| `auxiliary_title_calls` (`auxiliary/schema.rs:80`) | **A** | title generation call ↔ ledger position. |
| `auxiliary_title_sources` (`auxiliary/schema.rs:85`) | **M** (`consumed`) | whether a ledger position's title source was consumed. |
| `auxiliary_audit_facts` (`auxiliary/schema.rs:90`) | **A/D** | audit-offset-ordered call lifecycle facts (derived from events). |

### 1.11 Inherited provenance (4)

| Table | Marks | Records |
|---|---|---|
| `inherited_turn_provenance` (`schema.rs:725`) | **A**, witness **M** | copied turn records of the source conversation at fork time. |
| `inherited_response_provenance` (`schema.rs:737`) | **A**, witness **M** | copied completed-response provenance. |
| `inherited_message_membership` (`schema.rs:746`) | **A** | assistant message → inherited turn/response ordinal. |
| `inherited_auxiliary_audits` (`auxiliary_lineage.rs:63`) | **A/D** | copied auxiliary audit facts for retained checkpoints. |

### 1.12 Workflow & schedule (8)

| Table | Marks | Records |
|---|---|---|
| `workflow_definition_snapshots` (`workflow_snapshot.rs:21`) | **A** | admission-bound workflow program revisions (digest, byte length). |
| `workflow_snapshot_chunks` (`workflow_snapshot.rs:31`) | **A** | ≤64 KiB document chunks. |
| `workflow_run_snapshots` (`workflow_run_snapshots` → `workflow_snapshot.rs:37`) | **A** | run → snapshot binding committed with an event sequence. |
| `schedule_control` (`schedule.rs:26`) | **M** singleton | next ordinal + generation. |
| `schedules` (`schedule.rs:28`) | **M** (CAS, prune DELETE) | schedule snapshot JSON, state, next due. |
| `schedule_commands` (`schedule.rs:31`) | **A** | idempotent command receipts keyed `(scope, command)`. |
| `scheduled_workflow_starts` (`scheduled_workflow.rs:26`) | **M** (3 UPDATE) | scheduled start state machine. |
| `scheduled_workflow_effects` (`scheduled_workflow.rs:30`) | **M** (1 UPDATE) | per-node effect receipts. |

### 1.13 Event Journal (1)

| Table | Marks | Records |
|---|---|---|
| `events` (`schema/events.rs:20`) | **A**, 32 observation columns **M** | 67 typed `RuntimeEvent` variants (`rustx-types/src/events/types.rs`), plus 32 pre-computed observation columns, 16 generated JSON-extract keys and 4 generated hole/head counters. 41 (project doc) / 43 (measured schema-116 DB) indexes on this table alone. Append is one `IMMEDIATE` commit (`journal.rs:2037`). |

### 1.14 Lifecycle hooks (3)

| Table | Marks | Records |
|---|---|---|
| `hook_occurrences` (`hooks/schema.rs:5`) | **M** | per-turn hook phase plan + budget clock + spent ms (6 UPDATE). |
| `hook_submissions` (`hooks/schema.rs:20`) | **M** | unvetted hook input, status, gates, correlation. |
| `hook_runs` (`hooks/schema.rs:27`) | **M** state machine | one row per scoped hook rule × tool call: frozen input, state 0..3, claim epoch, outcome. |

---

## 2. What is canonical, derived, or merely copied

Of the 72 tables, **29 are derived read indexes**: `transcript_entries`,
`surface_observation_boundaries`, `canonical_binary_sources/segments`, all of 1.4 and 1.5,
`request_source_*` + `native_input_*`, all of 1.7 except `contribution_emission_heads`,
`auxiliary_audit_facts`, and `inherited_auxiliary_audits`. `contribution_emission_heads` is a 30th
materialized head, derivable from events. Separately, `inherited_turn_provenance`,
`inherited_response_provenance`, `inherited_message_membership`, `bootstrap_identity` and
`publication_audits` carry source-side or release-side evidence; a pointer-fork model has no use for
the first four. What remains genuinely authoritative:

- canonical message bodies: `message_ledger` (+ `surface_ops` ordering, `canonical_tool_calls` links);
- execution facts: `events` (+ `request_owners`/`lifecycle_state` markers derived from it);
- request bodies: `request_snapshot_payloads` (the rest of 1.6 is index);
- publication content: `publication_frames`;
- inbound state: `pending_inbound` + `inbound_correlation`;
- user/domain state: `goal_state`, `schedules`, `hook_*`, `agent_authorities`;
- workflow definition bytes: `workflow_definition_snapshots` + `workflow_snapshot_chunks`.

Per-turn write footprint (from `/tmp/store-research-rustx.md` §3.2): accept → `pending_inbound`,
content, `transcript_entries`, root; adopt → `events`, `message_ledger`, `surface_ops`,
`transcript_entries`, `observation_block_headers`, `trace_adoption_members`,
`surface_observation_boundaries`, content; attempt/turn start → `events`; request start →
`request_snapshots`, payloads, owners, `request_source_*`, `native_input_*`, trace catalogs,
`observation_models`, `content_frontiers`, `lifecycle_state`, `events`; settlement → publication
terminal, `message_ledger`, `transcript_entries`, `events`, `lifecycle_state`; tool cycle adds
`ToolExecutionStarted/Completed` events + `commit_tool_result_batch`; readiness patches
`events`/`message_ledger`/`transcript_entries` observation columns from a TEMP-table transaction.
So one text turn writes ~28 of the 72 tables, and roughly 18 of those are index/cache rows.

---

## 3. Public API surface used by `src/`

`crate::durable::` appears **1,256** times in `src/`; `SqliteConversationStore` **527**;
`ConversationStoreError` **310**; `ArtifactStore` 93; `ConversationStoreBinding` 19;
`durable_store()` 59. 13 `impl … for SqliteConversationStore` blocks
(`sqlite.rs:895`, `hooks.rs:216`, `projection/store.rs:23`, `schedule.rs:180`, `inbox.rs:34`,
`auxiliary.rs:89`, `observation/store.rs:20`, `journal.rs:99`, `publication.rs:38`,
`scheduled_workflow.rs:149`, `request.rs:65`, `canonical.rs:214`), **283 distinct methods**.

| Concern | Trait (HEAD) | Methods | `src/` call sites | Hottest methods |
|---|---|---:|---:|---|
| Root/session union | `ConversationStore` `store.rs:193` | 7 + all below | – | `conversation_id` 202, `presentation_reader`/`auxiliary_writer` used by runtime |
| Canonical history/Surface | `CanonicalStore` `store/canonical.rs:799` | 40 | 543 | `load_head` 137, `load_canonical` 104, `append_canonical` 98, `initialize` 70, `initialize_lineage` 25 |
| Journal | `JournalStore` `store/journal.rs:35` | 15 | 444 | `read_events` 204, `append_event` 123, `presentation_frontier` 67 |
| Observation reads | `ObservationStore` `store/observation.rs:12` | **121** | 420 | `observation_read_cut` 94, `conversation_turns` 21, `mark_observation_direct` 19, `content_read` 18 |
| Projection/compaction | `ProjectionStore` `store/projection.rs:15` | 24 | 193 | `read_lineage_cut` 43, `projection_head` 36, `projected_history` 27, `commit_projection` 20 |
| Request snapshots | `RequestStore` `store/request.rs:167` | 11 | 79 | `read_request_snapshots` 24, `commit_model_turn_start` 18 |
| Publication | `PublicationStore` `store/publication.rs:46` | 8 | 12 | `commit_publication_terminal` 3 |
| Auxiliary | `AuxiliaryStore` `store/auxiliary.rs:20` | 19 | 193 | `auxiliary_audit_cut` 53, `load_auxiliary_call` 39 |
| Inbox (full) | `InboxStore` `inbox.rs:1191` | 15 | 245 | `select_pending_batch` 69, `load_pending` 46, `accept_inbound` 37, `adopt_pending_batch` 24 |
| Inbox (narrow cap.) | `ConversationInboundCapability` `inbox.rs:677` | 17 | 429 | as above + `commit_subagent_*` |
| Interaction audit | `ConversationInteractionAudit` `inbox.rs:625` | 3 | 206 | `conversation_id` 202 |
| Contribution dedup | `ContributionEmissionLookup` `store/request.rs:116` | 2 | 11 | |
| Schedule | `ScheduleStore` `store/schedule.rs:10` | 10 | 35 | `schedule_summary` 12 |
| Scheduled workflow | `ScheduledWorkflowStore` `store/scheduled_workflow.rs:16` | 13 | 75 | `scheduled_workflow_get` 17, `…recovery` 14 |
| Hooks | `HookStore` `hooks.rs:124` | 18 | ~45 | `start_hook_budget` 7, `displace_submission` 7 |

Plus non-trait surface: `ArtifactStore` (files under `<conversation dir>/<ArtifactId>.bin`), the
`ConversationStoreBinding` newtype (`src/tools/runtime.rs:429-451`), `LineageRequest`
(`store.rs:231-238`), `SqliteConversationStore::{open, open_existing, recover_existing,
open_for_archive, open_schedule_reader, in_memory}`.

The API is the *semantic transition* contract, not CRUD: one method per linearization point. That is
good news for a rewrite — a pi-shaped backend would implement a much smaller set, but every src/ call
site still has to be re-pointed.

---

## 4. Ownership, connections, locks, single writer

- **One store = one conversation = one SQLite connection.**
  `SqliteConversationStore.conn: Arc<ConnectionOwner>` (`sqlite.rs:444-460`);
  `ConnectionOwner.available: Mutex<ConnectionSlot>` holds exactly one `rusqlite::Connection`
  (`sqlite.rs:512-540`); `acquire_scoped` leases it or waits on a `Condvar`
  (`sqlite.rs:276-330`); the lease returns on drop and poisons on panic. Presentation readers and
  auxiliary writers are *additional store handles over the same `Arc<ConnectionOwner>`*
  (`sqlite.rs:1176-1205`, `862-877`) — still one connection.
- **Any thread may call in; operations serialize on the mutex.** Waits yield Tokio multi-thread
  workers (`blocking_wait`, `sqlite.rs:614-623`). A custom 5 s busy handler replaces
  `busy_timeout` (`sqlite.rs:625-690`).
- **Single writer per file** is SQLite's: every write opens `BEGIN IMMEDIATE` (e.g.
  `journal.rs:2042-2045`, `inbox.rs:206-212`, `canonical.rs:393-395`). Pragmas: `foreign_keys=ON`,
  `synchronous=NORMAL`, `page_size=512`, `cache_size=-2000`, `wal_autocheckpoint=7825`,
  `journal_mode=WAL` (`schema.rs:86-110`).
- **Cross-process ownership** is file locks, not SQLite: `ProductController` flocks
  `<root>/.product-writer.lock` (`local_storage.rs:634-660`); `ConversationAccess` (shared) /
  `ConversationExclusion` (exclusive) flock the conversation directory and implement the store's
  `OwnershipLock` (`local_storage.rs:676-700`, `774-800`). Delete takes the exclusive lock
  (`session_deletion.rs:338`).
- **Open binds the file to one conversation**: `validate_existing_identity` requires
  `rustx_store.conversation_id == requested` (`schema.rs:113-135`); `open` validates schema before
  configuring WAL (`schema.rs:1089-1126`); new files go through `create_schema` + `bind_identity`
  (`schema.rs:1288-1301`).
- **How many connections a Session can hold**: one per resident conversation runtime
  (`max_resident_runtimes`, policy in `session_runtime_manager.rs:457-461`; tests use 8), plus
  short-lived read-only opens for schedule listing (one per node,
  `session_runtime_manager/schedule.rs:360-368`) and archive (all conversations at once,
  `src/session_archive.rs:127-163`).
- **Opening again is a separate `SqliteConversationStore`** (26 production call sites in 12 files,
  e.g. `src/tools/runtime.rs:438`, `composition.rs:833`, `composition/subagent_child.rs:654`,
  `session/creation.rs:499`). Nothing is cached by path inside the crate; residency is the caller's.

### 4.1 If all conversations of a Session share one file

Changes required (each is a real blocker, not a detail):

1. **Identity binding moves from file to row.** `rustx_store` is a single row with
   `CHECK(id=1)` (`store_root.rs:9-11`); it becomes one row per conversation (or a `conversation_id`
   column on every root read). `validate_existing_identity` becomes a row lookup.
2. **Every local key collides.** `message_ledger.position PK`, `events.sequence PK`,
   `transcript_entries.position PK`, `surface_ops.revision PK`, `request_snapshots.started_sequence PK`,
   `projection_activations.activation PK`, `content_source_ids.id AUTOINCREMENT`,
   `request_trace_catalog_versions.id AUTOINCREMENT`, `schedule_control.id=1`, `projection_head.id=1`,
   `goal_state.singleton=1`, `bootstrap_identity.id=1`, `lifecycle_state.id`, `hook_submissions.correlation PK`,
   `schedules.ordinal PK`, `content_frontiers` PKs — all need `(conversation_id, local_key)` or a
   per-conversation key space with a global allocator. pi solves this with a store-global
   `next_id`/`next_seq` in `durable_metadata` and `entries.commit_seq`.
3. **Per-conversation counters.** `rustx_store.next_inbound_sequence/next_event_sequence/
   next_transcript_position/logical_step_sequence` become per-conversation rows; `surface_revision`,
   recovery frontier, pending output pointer likewise.
4. **Identity strings are already conversation-scoped** (`event_id = conversation_id || '-event-' || sequence`,
   `events.rs:5-17`; message ids `<conversation>-message-<ordinal>`, `lineage_remap.rs:27-37`), so ids
   survive; only unicity constraints need widening.
5. **Writer contention replaces file isolation.** Today two conversations writing concurrently never
   touch the same file. One file means all conversation writes serialize on one WAL writer; the only
   mitigations are group commit (pi: one `Storage.commit` = one transaction for many logical commits)
   or a writer thread. rustX has no group commit; 5+P / 11+P commits per turn would all contend.
6. **Connection/close semantics.** `close_storage_writer` requires a unique `Arc` and closes the
   connection (`schema.rs:1065-1087`); a shared file cannot be closed/checkpointed by one conversation
   runtime while another is live. File ownership must be hoisted to the Session/Product controller,
   and `SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE` juggling (`schema.rs:1104-1124`) becomes file-level policy.
7. **Clean wins**: fork becomes `INSERT … SELECT` in one transaction (no read-cut → seed → publish
   crash window); archive takes one barrier instead of N; schedule listing is one open; deleting a
   branch is `DELETE FROM` rather than unlinking a directory.
8. **Artifacts stay per-conversation** (`<conversation dir>/<ArtifactId>.bin`, `artifacts.rs:423-427`);
   with one Session directory, artifact ownership/GC must be re-scoped or kept in per-conversation
   subdirectories.

---

## 5. Where forks / clones / children copy data

**Forks, clones and tree nodes copy eagerly, application-side.** `prepare_clone_session` (all
history), `prepare_fork_session` (cut at a user/assistant message + side), `prepare_tree_node` (same
cut, same Session) in `src/local_runtime/session/lineage.rs:143-300`:

1. `LineageReadCut` reads the source: canonical messages, Surface op history, completed-response
   provenance, turn provenance, raw tool-argument bytes, selected projection checkpoints, auxiliary
   audit dependencies (`reading.rs:270-285`, `sqlite/lineage.rs:13-100`).
2. `lineage_cut` truncates canonical + Surface history by side and keeps only turns whose members
   survive (`session/lineage.rs:480-545`).
3. `remap_seed` mints a destination `ConversationId` and rewrites message ids, Surface ops,
   provenance, raw arguments (`lineage_remap.rs:19-110`).
4. Artifacts are byte-copied into the destination conversation dir, capped 256 / 64 MiB
   (`session/artifacts.rs:144-210`).
5. New directory + DB (`creation.rs:412-421`, `452-509`), then **one `IMMEDIATE` transaction**
   `initialize_lineage` writes `message_ledger`, `surface_ops`, `transcript_entries`, content
   segments/frontiers, observation indexes, trace catalogs, native input nodes, projection
   checkpoints/activations, auxiliary audits, inherited turn/response provenance,
   `bootstrap_identity` (`sqlite/canonical.rs:375-610`).
6. Catalog publication (temp + fsync + rename) makes the new node visible
   (`session/catalog_commit.rs:316-410`, `635-700`).

**Not copied**: `events`, attempts/turns in flight, request snapshots, tool executions, reminders,
pending inbound, schedules, hooks, publication streams — a new ConversationId is a fresh execution
epoch (`session/lineage.rs:132-142`). Cost is O(retained history) per fork; no page sharing.

**Children/subagents copy nothing.** `child_conversation_store_path` is the same
`sessions/<Session>/conversations/<ConversationId>/conversation.sqlite` formula
(`src/runtime/subagent.rs:58-69`); the child opens a brand-new empty store
(`composition/subagent_child.rs:641-666`). There is **no parent/owner column anywhere in the
conversation DB** (no `parent_conversation` / `owner_conversation` in `crates/rustx-durable/src`).
Parentage lives outside the store: `SessionNode.parent` in the catalog
(`src/local_runtime/session.rs:198-215`) and `SubagentOwnershipCommitted` journal facts
(`rustx-types/src/events/types.rs:739`). pi instead stores `conversations.parent` and
`owner: {conversationId, taskId}` *inside* the store (`/home/capi/Documents/codes/pi/packages/durable/src/types.ts:450-462`).

---

## 6. Mapping rustX → pi durable record kinds

pi has 9 tables: `durable_schema`, `durable_metadata`, `record_ids`, `conversations`, `entries`,
`tasks`, `submissions`, `documents`, `document_revisions`. Forks are pointer-based (`parent`
+ read-through), subagents are conversation rows + task rows, streaming is a deferred `pi.live`
document with base/delta revisions, and there is no request snapshot or event journal.

| rustX group (tables) | pi kind | Notes / mismatch |
|---|---|---|
| `message_ledger`, `surface_ops`, `canonical_tool_calls`, `canonical_binary_*` | **entries** (+ `record_ids`) | Closest fit. `surface_ops` collapses into entry order + `head` markers. Tool calls/results are blocks inside assistant/tool entries in pi; rustX keeps a separate link table for proposal/result pairing (needed for its P/U/C publication ordering). |
| `transcript_entries`, `surface_observation_boundaries`, `observation_block_headers`, `audit_observation_blocks`, `observation_models`, `state_observation_*`, `content_*`, `publication_observation_*`, `publication_metadata_segments` | *nothing* (recompute on read) | pi renders from entry/document JSON at request time. These tables exist only so rustX can serve bounded ranged reads without decoding; dropping them changes read CPU, not information. |
| `events` (67 variants) | **tasks** (status/checkpoints) + **entries** (assistant/tool results) + **documents** (receipts) | Biggest semantic gap. pi has no generic fact log. Attempt/Turn/ModelRequest/ToolExecution/Compaction events map to task status transitions and terminal records; adoption/ownership/authority facts have no pi counterpart and would need documents or a rustX-specific table. |
| `pending_inbound`, `inbound_correlation` | **submissions** (+ the user **entry**) | pi writes the user entry at submit and keeps a `submissions` row keyed `request_id`; it has no accepted-but-not-adopted stage. rustX's edit/remove/steer of pending input has no pi equivalent. |
| `goal_state`, `agent_authorities`, `rustx_store`, `lifecycle_state` | **documents** (`pi.goal`, `pi.authority`, `pi.store`) + `conversations.record` | pi's per-conversation runtime state is documents (`pi.live`, `pi.usage`, `pi.provider`). `rustx_store`'s counters belong in `durable_metadata`/conversation record; the schema_version column disappears. |
| `request_snapshots`, `request_snapshot_payloads`, `request_configurations`, `request_owners`, `request_source_*`, `native_input_*` | *nothing*, or one **document** with rewindable revisions | pi does not persist request snapshots: the context is rebuilt from entries + documents at each generation. Exact reconstruction of the sent request is a rustX product requirement (publication P/U/C), so this is a real feature divergence, not just storage shape. |
| `request_trace_*`, `trace_adoption_members`, `tool_association_*`, `contribution_emission_heads` | *nothing* / one **document** | Derived from snapshots + events; the shared catalog versions and Merkle association trees are rustX's write-time dedup machinery. |
| `projection_checkpoints`, `projection_activations`, `projection_head`, `compaction_operations` | **entries** (compaction summary) + **document**/head markers | pi appends a compaction entry that replaces a context range via `head`; rustX rewrites the visible Surface by activating immutable checkpoints. Same user-visible result, different data model: rustX needs compactions to be re-activatable/queryable historically. |
| `publication_streams`, `publication_frames`, `publication_proposals`, `publication_audits` | **document** `pi.live` (base + deltas) | Frames ≈ revision deltas; `pi.live` is `history: latest` with a base at every idle/handover boundary. No pi analogue for ordered P<U<C publication audits or proposal ownership. |
| `auxiliary_calls`, `auxiliary_requests`, `auxiliary_retries`, `auxiliary_audit_facts` | **tasks** (kind=auxiliary) + **entries** (result) | pi tasks are exactly per-call state machines with attempts; rustX's 0..2 request ordinals fit task attempts. |
| `auxiliary_title_calls`, `auxiliary_title_sources` | **document** + **entry** | Title is a generated value; pi would keep it in a conversation document. |
| `inherited_turn_provenance`, `inherited_response_provenance`, `inherited_message_membership`, `inherited_auxiliary_audits`, `bootstrap_identity` | *nothing* — pi forks by pointer | These exist only because rustX copies history into a new DB. A pointer fork deletes all five tables and the seed/remap machinery. |
| `workflow_definition_snapshots`, `workflow_snapshot_chunks`, `workflow_run_snapshots` | **documents** (rewindable) + **tasks** | Workflow program bytes are content-addressed immutable blobs; pi documents with revisions are the closest fit. Workflow is rustX-only. |
| `schedule_control`, `schedules`, `schedule_commands`, `scheduled_workflow_starts`, `scheduled_workflow_effects` | **documents** (schedule definition) + **tasks** (starts) + **submissions** (commands) | No pi counterpart; schedules are a rustX feature. `schedule_commands` receipts map naturally to submissions keyed by request id. |
| `hook_occurrences`, `hook_submissions`, `hook_runs` | **documents** / **tasks** | Hook budgets and run state are mutable per-turn state; pi has task checkpoints that could carry it. |

Cross-cutting mismatches:

1. **Sequence scope.** rustX counters are per conversation; pi `seq` is per store. See §4.1.
2. **Immutable entry vs patched row.** pi entries are written once per commit and never updated;
   rustX writes `message_ledger` then patches ~7 derived columns on it over the turn, and `events`
   gets 32 observation columns filled after append. A pi-shaped backend must either compute those at
   write time (one row write) or drop them.
3. **Fork cost.** pi fork is O(1) rows; rustX fork is O(history) + artifact bytes. Adopting pi's model
   changes product semantics (branches share a file and a parent history) and removes
   `initialize_lineage`, `lineage_remap`, artifact copy, and the 4 inherited tables.
4. **Subagent parentage** is outside the conversation DB today; pi expects `owner` inside the store.
5. **Journal.** 67 typed facts and terminal-marker tables are the largest structural difference from
   pi's 4 record kinds + documents. Any faithful mapping has to decide which facts become tasks,
   which become entries, and which disappear.

---

## 7. What looks like over-engineering relative to pi (candidates to delete outright)

Ranked by (tables + production lines) removed per unit of pi-model loss:

1. **Observation/derived index layer — 15 tables, ~40% of the crate's production lines.**
   `transcript_entries`, `surface_observation_boundaries`, `observation_block_headers`,
   `audit_observation_blocks`, `observation_models`, `state_observation_sources`,
   `state_observation_fields`, `content_source_ids/segments/frontiers`,
   `canonical_binary_sources/segments`, `publication_metadata_segments`,
   `publication_observation_blocks/counts`. pi has no equivalent: it parses entry JSON on read.
   Production code under `observation*`/`content*`/`publication*` is 41k of the crate's 107k production lines (38%).
   Removing them also removes the per-turn "capture/readiness" commits and ~20 of the ~43 `events`
   indexes.
2. **Request-inspection indexes — 5 tables + ~8.4k production lines.** `request_source_pages/scalars/roots`,
   `native_input_items/nodes` are indexes over `request_snapshot_payloads`. If request snapshots are
   dropped in favour of pi-style recomputation, all five go with them.
3. **Request trace / association Merkle trees — 7 tables (+3.3k production lines).** `request_trace_catalog_versions/catalogs/
   definitions/contexts`, `trace_adoption_members`, `tool_association_origin_sets/nodes` exist to make
   historical tool definitions and association sets content-addressed and shareable. pi re-derives
   tools from the request and stores nothing.
4. **Fork provenance — 4 tables + `lineage_remap` + the seed half of `initialize_lineage`.** With
   pointer forks (`conversations.parent`), `inherited_*` and `bootstrap_identity` have no meaning.
5. **Auxiliary call tables — 6 tables.** In pi these are tasks (one per attempt) plus an entry for the
   title/result; the 0..2 ordinal machine and `auxiliary_audit_facts` are rustX-specific audit rigor.
6. **Publication plane — 4 tables.** pi keeps streamed content in one `pi.live` document with deltas
   and has no separate audit. rustX's P/U/C ordering is a real crash-safety feature, but the four
   tables could be one document + one terminal marker if the audit requirement is relaxed.
7. **Duplicate terminal/provenance markers.** `lifecycle_state`, `bootstrap_identity`,
   `auxiliary_title_*`, `contribution_emission_heads` are all one-row or few-row materializations of
   things pi keeps in a task/document record.

Not over-engineering, just rustX-only product surface: schedules (3 tables), scheduled workflows (2),
workflow snapshots (3), hooks (3), goal (1), `agent_authorities` (1). These need a home in pi's model
(tasks/documents) but deleting them would delete features.

Rough bottom line: a pi-shaped store for rustX needs the equivalent of
`conversations` (Session graph + owner/parent), `entries` (message bodies + surface order),
`tasks` (attempts, turns, tools, auxiliary calls, background/subagent, scheduled starts),
`submissions` (accepted inbound + schedule commands), and `documents` (root counters, goal, live
publication state, request snapshots if kept, workflow/hook/compaction state). That is 5 record
families; the other ~55 of today's 72 tables are derived indexes, copies, or rustX-specific audit
ledgers that a pi-shaped design would not create.

---

## 8. Open questions / not checked

1. **Which rustX product guarantees are actually required after the rewrite** — exact request
   reconstruction, publication P<U<C ordering, historical compaction re-activation, auxiliary audit
   completeness. Each one is what keeps a large table group alive; the storage shape follows.
2. **pi compatibility of `events`.** No mapping can preserve 67 typed facts without either a
   rustX-specific record kind or a documents-per-fact scheme. This is a product decision, not a
   storage detail.
3. **Sequence/identity rework size** if a Session shares one file (per-conversation keys on ~20
   tables). Not estimated line-by-line.
4. **Fork semantics change**: pointer forks share a file; rustX today guarantees an independent DB
   and byte-copied artifacts per branch. UI/archive/deletion implications were not audited.
5. **Write-count targets** after the merge: no measurement of a pi-shaped rustX was made; the
   7/13-commit figures are the current store's.
6. **Concurrent version-gate edits** are in the working tree (`git status` shows `sqlite.rs` and
   others modified mid-investigation); all citations here are HEAD `947dea653` and were verified with
   `git grep … HEAD`. I did not review the version-removal diff.
7. Not checked: TUI/Web Console storage assumptions, App Server protocol payloads, session archive
   import (export only), non-durable SQLite users, migration feasibility of existing runtime roots.
