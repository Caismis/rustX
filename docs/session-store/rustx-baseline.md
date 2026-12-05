# rustX session storage: layout, schema, write path, lineage, and rewrite scope

Read-only investigation of `/home/capi/Documents/codes/rustX` at `947dea653` (working tree clean; no edits made).
Evidence is from source reads plus one existing warmed-turn counter test (`RUSTX_TURN_WORK=1 cargo test -p rustx-durable --all-features warmed_turn_write_work_is_fixed -- --nocapture`, exit 0), and read-only inspection of the local runtime root `/home/capi/rustx/runtime`.

---

## 1. On-disk layout under the product/runtime root

### 1.1 The tree

Documented tree (`docs/configuration.md:20-40`):

```text
<runtime root>/
  sessions/
    catalog.json
    ses_<uuid-v7>/
      conversations/
        conv_<uuid-v7>/
          conversation.sqlite
          output-namespaces.json        # only once managed output is used
          output-namespaces.lock
  conversation-reservations/
    conv_<uuid-v7>                      # empty marker; identity consumed forever
```

Code paths that make this real:

- Session directory and catalog: `SessionCatalog::empty` builds `root = <product>/sessions`, `path = root/catalog.json` (`src/local_runtime/session.rs:543-552`).
- Conversation directory/DB: `conversation_database_path` = `<root>/sessions/<SessionId>/conversations/<ConversationId>/conversation.sqlite` (`src/local_runtime/session/creation.rs:412-421`).
- Reservation namespace: `ProductRoot::reserve_conversation` creates `conversation-reservations/<ConversationId>` with `create_new(true)` (`O_CREAT|O_EXCL`), writes the id, and treats `AlreadyExists` as a consumed identity (`src/runtime/local_storage.rs:530-560`).
- First-Session creation reserves the id **before** creating the Session directory, then initializes the DB (`src/local_runtime/session/creation.rs:192-235`).
- Child/subagent conversations use exactly the same path formula: `sessions/<SessionId>/conversations/<ConversationId>/conversation.sqlite` (`src/runtime/subagent.rs:58-69`); the physical execution incarnation is an `incarnation-<hex>` directory **inside that conversation directory** (`src/runtime/subagent/process.rs:261-290`, `:341-352`; test at `src/local_runtime/composition/subagent_child/tests.rs:145`).
- Per-conversation artifacts/managed output live in the same conversation directory: `ArtifactStore` writes `<conversation dir>/<ArtifactId>.bin` (`crates/rustx-durable/src/artifacts.rs:424-427`); managed-output bindings are `output-namespaces.json` / `output-namespaces.lock` (`src/tools/runtime.rs:407-414`, `src/tools/managed_output/storage.rs:20`, `:151`).

### 1.2 Measured local root

`/home/capi/rustx/runtime` currently has 3 Sessions, each with exactly one root Conversation:

```text
3x sessions/ses_<id>/conversations/conv_<id>/conversation.sqlite
3x .../conversation.sqlite-wal
3x .../conversation.sqlite-shm
3x conversation-reservations/conv_<id>
1x sessions/catalog.json
```

DB sizes: 2,247,168 / 2,500,608 / 2,783,232 bytes. The catalog also records generation 26, schema 21, 3 sessions/nodes/allocations. `catalog.json` is currently 3,726 bytes; there is no per-Session JSON file.

Other root entries are not conversation storage: `environments/<conv>` (execution environment scratch; `src/local_runtime/composition.rs:1008`, `src/local_runtime/configuration.rs:50`), `execution-pending/.publication-lock`, `configuration-backups/*.toml`, and `workspace-python/{guards,locks,admit}`. These are owners of execution/configuration state, not message history.

### 1.3 One database per Conversation, including every node and child

A Session is a graph of nodes; every node points at exactly one independent `ConversationId` (`src/local_runtime/session.rs:1-8`, `PersistedSession::nodes` at `:471-475`). Therefore:

- root Session = 1 DB;
- every clone/fork/tree node = another DB under the **same** Session (`prepare_tree_node` allocates a new node id + new ConversationId + new DB path, `src/local_runtime/session/lineage.rs:206-300`);
- every child/subagent Conversation = another DB under the parent Session id (`src/runtime/subagent.rs:58-69`).

There is no shared per-Session SQLite file and no branch columns inside the conversation DB.

### 1.4 Module ownership of open/create

| Concern | Owner |
| --- | --- |
| Product root, reservation namespace, ownership locks, path confinement | `src/runtime/local_storage.rs` (`ProductRoot::create` `:372-380`; `reserve_conversation` `:530-560`; `confined` `:607-627`) |
| Session catalog document + publication | `src/local_runtime/session.rs` (`SessionCatalog` `:504-620`), `session/catalog_commit.rs` (commit protocol), `session/catalog_file.rs` (decode/version gate) |
| Conversation directory + first DB initialization | `src/local_runtime/session/creation.rs` (`initialize_database` `:452-509`) |
| SQLite open/create/validate/bind | `crates/rustx-durable/src/sqlite/schema.rs` (`SqliteConversationStore::open` `:1089-1122`; `from_connection` `:1288-1301`; `create_schema` `:558-1015`; `configure_connection` `:87-110`) |
| Store type/connection owner | `crates/rustx-durable/src/sqlite.rs` (version constant `:378`, connection slot/locking) |
| Child/subagent allocation | `src/runtime/subagent.rs`, `src/runtime/subagent/process.rs` |
| Read-only archive export | `src/session_archive.rs` (+ `auxiliary.rs`, `projection.rs`), `crates/rustx-durable/src/sqlite/archive.rs` |
| In-memory Surface/Ledger contract | `crates/rustx-conversation/src/*`; `src/conversation/mod.rs` is only `pub use rustx_conversation::*` (4 lines), no filesystem/SQLite |
| Thin facade | `src/durable/mod.rs` is only `pub use rustx_durable::*;` (3 lines) |

Coupling size: `crate::durable::` appears ~1,256 times in `src/`, and `SqliteConversationStore` ~527 times, so a storage rewrite is not a leaf change.

### 1.5 Session archive (not live storage)

`session_archive` is a bounded, read-only ZIP export (`FORMAT = "rustx-session-archive/v11"`, `src/session_archive.rs:27`; ZIP name `:194`). Its members are `sessions/<ConversationId>/{journal,messages,surface,projections,requests,generations,auxiliary_audit,publication_audits,inherited_responses,inherited_turns}.jsonl` and `artifacts/<ConversationId>/<ArtifactId>/content` (`docs/session-archive.md:57-67`). These JSONL files do **not** exist under the runtime root; they are archive members only.

---

## 2. SQLite schema

### 2.1 Version, pragmas, physical shape

- Current code schema version: `SQLITE_SCHEMA_VERSION = 118` (`crates/rustx-durable/src/sqlite.rs:378`).
- Current catalog schema version: `SESSION_CATALOG_SCHEMA_VERSION = 23` (`src/local_runtime/session.rs:110`).
- Connection configuration (`crates/rustx-durable/src/sqlite/schema.rs:87-110`):
  - `foreign_keys = ON`
  - `synchronous = NORMAL`
  - `page_size = 512`
  - `cache_size = -2000` (2,000 KiB)
  - `wal_autocheckpoint = 7825` pages
  - `journal_mode = WAL` (refused unless SQLite returns `wal`)
- Opening an existing file validates, in order: reject legacy `inbox_meta` table (`schema.rs:135-150`), read `rustx_store.schema_version` and require equality with 118 (`:186-205`), require `page_size = 512` (`:198-203`), then `verify_schema_shape` (physical table/index SQL, `schema/shaper.rs`).
- New files: `from_connection` calls `create_schema` in one `IMMEDIATE` transaction, then `bind_identity` in a second transaction (`schema.rs:1288-1301`; `create_schema` commits at `:1015`; `bind_identity` commits at `:1053`).

Measured local DB (schema 116, created by a slightly older build): `journal_mode=wal`, `page_size=512`, 69 user tables, 98 user indexes, 43 of the indexes on `events`, `page_count=5436`, `freelist_count=198`. Current source adds the three schema-117 hook tables (`hook_occurrences`, `hook_submissions`, `hook_runs`, `crates/rustx-durable/src/sqlite/hooks/schema.rs:4-40`) and one hook index, so the current build creates **72 tables / 99 indexes**. Schema 118 only adds plugin-origin metadata to durable Tool facts (comment at `sqlite.rs:376-378`), no table.

### 2.2 Tables by domain (69-table schema-116 list; +3 hook tables = current 72)

| Domain | Count | Tables |
| --- | ---: | --- |
| Store root / lifecycle / agent authority | 4 | `rustx_store`, `bootstrap_identity`, `lifecycle_state`, `agent_authorities` |
| Inbound / goal | 3 | `pending_inbound`, `inbound_correlation`, `goal_state` |
| Canonical ledger, Surface, content | 10 | `message_ledger`, `surface_ops`, `surface_observation_boundaries`, `transcript_entries`, `canonical_tool_calls`, `canonical_binary_segments`, `canonical_binary_sources`, `content_source_ids`, `content_segments`, `content_frontiers` |
| Observation / audit / state | 7 | `observation_block_headers`, `audit_observation_blocks`, `observation_models`, `state_observation_sources`, `state_observation_fields`, `auxiliary_audit_facts`, `inherited_auxiliary_audits` |
| Request snapshots / selected input / request Source | 9 | `request_snapshots`, `request_snapshot_payloads`, `request_configurations`, `request_owners`, `request_source_pages`, `request_source_roots`, `request_source_scalars`, `native_input_items`, `native_input_nodes` |
| Request Trace / associations / contribution | 8 | `request_trace_catalog_versions`, `request_trace_catalogs`, `request_trace_contexts`, `request_trace_definitions`, `trace_adoption_members`, `contribution_emission_heads`, `tool_association_nodes`, `tool_association_origin_sets` |
| Projection / compaction | 4 | `projection_checkpoints`, `projection_activations`, `projection_head`, `compaction_operations` |
| Publication plane | 7 | `publication_streams`, `publication_frames`, `publication_proposals`, `publication_audits`, `publication_metadata_segments`, `publication_observation_blocks`, `publication_observation_counts` |
| Auxiliary calls | 5 | `auxiliary_calls`, `auxiliary_requests`, `auxiliary_retries`, `auxiliary_title_calls`, `auxiliary_title_sources` |
| Inherited provenance | 3 | `inherited_message_membership`, `inherited_response_provenance`, `inherited_turn_provenance` |
| Workflow / schedule | 8 | `workflow_definition_snapshots`, `workflow_run_snapshots`, `workflow_snapshot_chunks`, `schedule_control`, `schedules`, `schedule_commands`, `scheduled_workflow_starts`, `scheduled_workflow_effects` |
| Event Journal | 1 | `events` |
| **Subtotal (schema 116)** | **69** | |
| Lifecycle hooks (schema 117) | +3 | `hook_occurrences`, `hook_submissions`, `hook_runs` |
| **Current build** | **72** | |

Schema DDL roots: `crates/rustx-durable/src/sqlite/schema.rs:558-1015`, `schema/store_root.rs`, `schema/events.rs`, `auxiliary/schema.rs`, `observation_request/composed/schema.rs`, `workflow_snapshot.rs`, `schedule.rs`, `scheduled_workflow.rs`, `hooks/schema.rs`.

`events` is not a generic JSON log: it has ~40 observation columns/indexes (trace, statistics, members, turn, execution, occupancy, transcript, etc.), and schema 113 added 13 generated key columns for sparse indexes. The 2026-11-12 report says `events` alone has 41 indexes and a text turn adds 58 index entries (`docs/pi-durable-cost-model/2026-11-12-fixed-cost-and-structure.md:109`).

---

## 3. Write pattern per model turn

### 3.1 Store-level measured transaction count (fixture path)

`crates/rustx-durable/src/sqlite/turn_write_work_tests.rs:112-140` locks an exact per-warmed-turn count. Current HEAD expectation:

| Per warmed turn | Text | One-tool |
| --- | ---: | ---: |
| SQL calls | 619 | 1,394 |
| Fresh prepares | 18 | 38 |
| SQLite VM steps | 20,582 | 45,751 |
| **COMMITs** | **7** | **13** |
| WAL frames (512-byte pages) | 263 | 559 |
| Event index entries | 58 | 112 |

The 7 text commits, in phase order (captured from the test trace; phases are set in `crates/rustx-durable/src/sqlite/test_support.rs:895-1000`):

1. `accept_inbound` — `BEGIN IMMEDIATE` / `COMMIT` (`sqlite/inbox.rs:201-219`)
2. `adopt_pending_batch` — `BEGIN IMMEDIATE` / `COMMIT` (`sqlite/inbox.rs:435-465`)
3. `event:attempt_started` — `append_event` (`sqlite/journal.rs:2037-2101`)
4. `commit_model_turn_start` — request snapshot + start fact (`sqlite/request.rs:85-200`)
5. `event:model_request_completed` — `append_event`
6. `canonical:assistant` — `append_canonical_with_event` (`sqlite/canonical.rs:918-973`)
7. `event:attempt_completed` — `append_event`

The 13 tool-turn commits add: `canonical:tool_call`, `event:tool_started`, `event:tool_completed`, `canonical:tool_result`, a second `commit_model_turn_start`, a second `event:model_request_completed`, then `canonical:assistant` + `event:attempt_completed`.

This fixture is the source of the 7/13 numbers quoted in the cost model (`docs/pi-durable-cost-model/2026-11-16-main-integration.md:40-47`: 622/20,491/7/260 text and 1,393/45,410/13/555 tool; the slightly newer current test is 619/20,582/7/263 and 1,394/45,751/13/559).

### 3.2 Production Agent Loop transaction path (differs from the fixture)

Production does not use the fixture's three separate final commits. It combines them:

- **User message acceptance** — one `IMMEDIATE` transaction: `pending_inbound`, `content_segments`/`content_frontiers`, `transcript_entries`, `rustx_store` (`sqlite/inbox.rs:201-219`; observed writes: `pending_inbound` insert/update, content delete+insert, transcript insert/update, root update).
- **Adoption** — one transaction: inserts `events`, `message_ledger`, `surface_ops`, `transcript_entries`, `observation_block_headers`, `trace_adoption_members`, `surface_observation_boundaries`, content rows, and updates the root (`sqlite/inbox.rs:435-465`; `adopt_pending_tx`).
- **Attempt + first turn start** — one transaction writes `AttemptStarted` **and** `TurnStarted` (`sqlite/attempt_start.rs:12-71`). Later turns in the same attempt emit `TurnStarted` as its own `append_event` commit (`src/agent/execution/step.rs:426-437`).
- **Model turn start** — one `IMMEDIATE` transaction: `request_snapshots`, `request_snapshot_payloads`, `request_owners`, `request_source_*`, `native_input_*`, `request_trace_catalogs`, `observation_models`, `content_frontiers`, `lifecycle_state`, `events`, root counters (`sqlite/request.rs:85-200`).
- **Streaming partials** — `open_publication` writes nothing; a coalescer buffers deltas. Defaults: 64 KiB max bytes, 100 ms max latency, 128 nonmergeable frames (`crates/rustx-publication/src/coalescer.rs:33-41`). Every flush is one `stage_publication_frames` `IMMEDIATE` transaction (`src/agent/execution/publication.rs:280-305`; `sqlite/publication.rs:96-140`). Tool-call start/completion frames share a flush batch (`docs/pi-durable-cost-model/partial-cadence.md:3-8`).
- **Final answer / model settlement** — one `IMMEDIATE` transaction commits provider completion, publication terminal, assistant canonical row, transcript/observation indexes, TurnCompleted, AttemptCompleted, and optional pending-inbound adoption (`sqlite/final_settlement.rs:413-644`; `src/agent/execution/model_settlement.rs:50-110`).
- **Tool call / result** — tool-call assistant output is part of settlement #1; `ToolExecutionStarted` and `ToolExecutionCompleted` are each separate `append_event` commits (`src/agent/execution/tools.rs:726`, `:966`; `sqlite/journal.rs:2037-2101`); the complete tool-result batch is one `commit_tool_result_batch` transaction (`src/agent/execution/publication.rs:123-148`; `sqlite/canonical.rs:980-1059`).
- **Observation/readiness** — after a committed event/batch, the runtime releases readiness in an additional `Deferred` transaction over connection-local TEMP tables (`mark_native_observation_ready`, `sqlite/observation/store.rs:1543-1620`; `mark_observation_ready` `:1514-1542`; `mark_observation_transcript_ready` `:1661-1682`; `mark_canonical_transcript_ready` `:1683-1708`). These are TEMP-only writes (tables created in `sqlite/observation_readiness.rs:35-53`), so they add commits but not main-WAL pages. Exact count depends on batching/observer path.
- **Projections** — per-turn code updates observation indexes inside the event/canonical transaction; `projection_checkpoints` / `projection_activations` / `projection_head` are written by compaction only through `commit_projection` (`sqlite/projection/store.rs:308-334`). They are not per-turn writes.
- **Catalog** — each human prompt advances `last_prompt_at`, which rewrites the whole `catalog.json` via temp write + `fsync` + `rename` + directory `fsync` (`src/local_runtime/session/metadata.rs:93-117`; `src/local_runtime/session_activity.rs:56-77`; commit protocol `src/local_runtime/session/catalog_commit.rs:635-700`). This is a JSON document write, not a SQLite commit, but it is per human message.

**Derived production count** (semantic commits, excluding readiness):

| Turn | Commits | Composition |
| --- | ---: | --- |
| Simple text | **5 + P** | accept, adopt, attempt+TurnStarted, request start, settlement; P = partial-frame flushes |
| One tool | **11 + P₁ + P₂** | accept, adopt, attempt+TurnStarted, request start #1, settlement #1 (tool call), ToolExecutionStarted, ToolExecutionCompleted, tool-result batch, TurnStarted #2, request start #2, settlement #2 |

Short responses under 64 KiB / 100 ms commonly have P = 0. The partial-cadence report measured a large-output turn dropping from 145 to 17 write commits after coalescing, so P is workload-dependent (`docs/pi-durable-cost-model/partial-cadence.md`, "large-output" paragraph).

### 3.3 Latest measured cost (2026-11-12, latest full comparison)

`docs/pi-durable-cost-model/2026-11-12-fixed-cost-and-structure.md:20-34`:

| Per turn | rustX | Pi Durable | pi-rust |
| --- | ---: | ---: | ---: |
| Text CPU | 8.8 ms | 3.8 ms | 10.9 ms |
| Tool CPU | 23.1 ms | 10.0 ms | 28.4 ms |
| Text wall | 8.9 ms | 4.2 ms | 11.4 ms |
| Tool wall | 24.8 ms | 18.3 ms | 37.2 ms |
| Text writes | 255 KiB | 225 KiB | 14 KiB |
| Tool writes | 659 KiB | 589 KiB | 24 KiB |
| Cold restore 32/128/512, text | 27/27/28 ms | 6/7/9 ms | 17/18/53 ms |
| Cold restore 32/128/512, tool | 30/30/30 ms | 7/10/13 ms | 24/34/116 ms |

The report attributes the remaining gap to per-turn commits and 512-byte-page root-page rewrites, not history growth: slopes are flat (`:9`, `:109-111`). Commit-count reduction is explicitly listed as unfinished: "merge crash-semantics-equivalent adjacent commits (7 text / 13 tool)" (`:109-111`).

### 3.4 Benchmarks

- `benchmarks/runtime/turn-growth.py` is the deterministic one-session, 512-turn App Server probe. It uses the real HTTP/SSE provider codec, samples server CPU, wall, RSS/PSS, `wchar`/`write_bytes`, and SQLite main/WAL file sizes, and supports `--turns`, `--reopen`, `--git-workspace`, `--affinity` (`benchmarks/runtime/turn-growth.py:1-70`, argparse `:498-519`). The 2026-11-12 numbers above come from it.
- `benchmarks/app-server/measure.mts` measures real App Server process CPU/write/latency across no-tool, one-client, three-client, paused-client, and resident-session modes (`benchmarks/app-server/README.md:1-40`). Example run: 20 native turns, 4,750 ms CPU, 30,545 write calls, p50 176.8 ms for no-host-tools; 17,820 ms CPU / 70,605 write calls for host-one-client.
- `benchmarks/runtime/README.md` documents paired revision controllers (`build-revision.py`, `controller.py`, `compare-revisions.py`, `compare-append.py`, `summarize-comparisons.py`). The store-level 7/13 counters are *not* from these benchmarks; they come from `turn_write_work_tests.rs`.

---

## 4. How fork/clone/branch copy history between databases

There is no SQL `ATTACH`, no file copy, and no shared database. Copying is an application-level **read cut + seed + one destination initialization transaction**:

1. **Read cut (source, read-only).** `LineageReadCut` captures the source conversation id, Surface revision, canonical messages, retained Surface operation history, completed-response provenance, turn provenance, raw tool argument bytes, selected projection checkpoints, and auxiliary audit dependencies (`crates/rustx-durable/src/reading.rs:270-285`; `crates/rustx-durable/src/sqlite/lineage.rs:15-100`). The cut is taken against the source's Surface *operation history*, not its final projection, so a copied compaction remains a real historical operation (`src/local_runtime/session/lineage.rs:440-545`).
2. **Boundary selection.** `lineage_cut` finds the selected message in canonical order, truncates canonical + Surface history before/after it (`LineageSide::Before|After`), and retains only turns whose process/predecessor members are in the retained set (`src/local_runtime/session/lineage.rs:480-545`). A clone passes `boundary=None` (copy everything); a fork/tree node passes the selected message and side (`:143-205`, `:206-300`).
3. **Identity remap.** `remap_seed` gives the destination a fresh `ConversationId` and renames every message to `<destination>-message-<ordinal>`, remapping Surface ops, response provenance, turn provenance, and raw tool arguments (`crates/rustx-durable/src/lineage_remap.rs:19-110`, id format `:27-37`).
4. **Artifact copy.** Referenced artifacts are copied as bytes into the destination conversation directory, capped at 256 artifacts / 64 MiB; projection source bodies are remapped to the copied artifact ids (`src/local_runtime/session/artifacts.rs:144-210`).
5. **Destination DB creation.** `prepare_session_with_ids`/`prepare_tree_node` create the new `sessions/<SessionId>/conversations/<ConversationId>/` directory, then `initialize_database` opens a new empty store and calls `initialize_lineage(seed)` (`src/local_runtime/session/creation.rs:452-509`; `src/local_runtime/session/lineage.rs:307-355`).
6. **One destination transaction.** `initialize_lineage` runs one `IMMEDIATE` transaction that writes `message_ledger`, `surface_ops`, `transcript_entries`, content segments/frontiers, observation indexes, request Trace catalogs, native selected-input nodes, projection checkpoints/activations, auxiliary audits, inherited turn/response provenance, and `bootstrap_identity`; it then commits (`crates/rustx-durable/src/sqlite/canonical.rs:375-610`, commit at `:602`). Execution state (attempts, Journal, tool execution, reminders/cooldowns) is **not** copied; a new ConversationId starts a fresh execution epoch (`src/local_runtime/session/lineage.rs:132-142`).
7. **Catalog visibility.** The catalog document publishes the new Session/node only after the destination is seeded, via temp file + fsync + atomic rename + parent-directory fsync (`src/local_runtime/session/catalog_commit.rs:316-410`, `:635-700`; `publish_session`/`publish_node` at `src/local_runtime/session/lineage.rs:360-395`). A crash before rename leaves an inert unreferenced DB; a crash after rename leaves a complete lineage.

Cost: the copy is O(retained history) in one destination transaction, plus O(artifacts) bytes. It is not incremental and does not share pages between source and destination. Session archive export reuses the same read cut but is read-only ZIP output (`src/session_archive.rs:120-210`).

---

## 5. Size of `crates/rustx-durable` (rewrite scope)

`wc -l` over 296 `.rs` files: **140,505 total**, of which **110,552 production** and **29,953 test-only** (files under `tests/`, `*_tests.rs`, `test_support.rs`).

| Submodule | Production | Test | Total |
| --- | ---: | ---: | ---: |
| `sqlite` | 81,870 | 28,496 | 110,366 |
| `observation` | 8,223 | 598 | 8,821 |
| `read_layout` | 2,930 | 559 | 3,489 |
| `store` | 3,236 | 0 | 3,236 |
| `recovery` | 3,089 | 0 | 3,089 |
| `model` | 1,600 | 0 | 1,600 |
| `inbox` | 1,360 | 0 | 1,360 |
| `artifacts` | 1,032 | 300 | 1,332 |
| `response_completed` | 1,310 | 0 | 1,310 |
| `recovery_frontier` | 893 | 0 | 893 |
| `scheduler` | 714 | 0 | 714 |
| `inbound` | 512 | 0 | 512 |
| `subagent_facts` | 434 | 0 | 434 |
| `workflow` | 379 | 0 | 379 |
| `trace` | 360 | 0 | 360 |
| `response` | 326 | 0 | 326 |
| `reading` | 285 | 0 | 285 |
| `process_death` | 265 | 0 | 265 |
| `auxiliary` | 258 | 0 | 258 |
| `compaction_coverage` | 257 | 0 | 257 |
| `hooks` | 222 | 0 | 222 |
| `context_resources` | 200 | 0 | 200 |
| `lineage_remap` | 168 | 0 | 168 |
| `lib` | 146 | 0 | 146 |
| `projection` | 133 | 0 | 133 |
| `background_facts` | 126 | 0 | 126 |
| `presentation` | 88 | 0 | 88 |
| `contribution` | 77 | 0 | 77 |
| `preview` | 59 | 0 | 59 |

Largest single files: `sqlite/recovery.rs` 3,041; `sqlite/auxiliary_lineage.rs` 2,236; `sqlite/content.rs` 2,156; `sqlite/projection.rs` 2,147; `sqlite/journal.rs` 2,105; `read_layout.rs` 2,029; `sqlite/canonical.rs` 2,025; `sqlite/observation/store.rs` 1,914.

`sqlite` is 79% of the crate total and 74% of production lines. A rewrite that keeps the domain contracts (`store/*.rs`, 3,236 production lines) but replaces the SQLite backend would still have to reimplement ~82k production lines of `sqlite/*`.

---

## 6. Version gates encountered in the storage path

These are the strict refusals the operator wants removed; all are equality checks, no migration:

1. SQLite file schema: `SQLITE_SCHEMA_VERSION = 118`; `validate_existing_schema` returns `SchemaVersionMismatch { stored, expected }` (`crates/rustx-durable/src/sqlite/schema.rs:186-205`); `create_schema` repeats the check (`:999-1015`). A legacy `inbox_meta` table is reported as version 0 (`:135-150`). Page size 512 is also enforced (`:198-203`).
2. Session catalog: `SESSION_CATALOG_SCHEMA_VERSION = 23` (`src/local_runtime/session.rs:110`); decode refuses any other version (`src/local_runtime/session/catalog_file.rs:28-33`); commit refuses to publish a different version (`src/local_runtime/session/catalog_commit.rs:449-457`); uploads repeat the check (`src/local_runtime/session/uploads.rs:849`).
3. Session archive format string `rustx-session-archive/v11` (`src/session_archive.rs:27`) is written into the manifest (`:303`); it is an export-format label, not a live-DB gate.
4. Event envelope `EVENT_SCHEMA_VERSION = 1` (`crates/rustx-types/src/events/types.rs:137`) is carried per event and validated as an integer in SQL, but it is not a refusal on open.

The local runtime root is concrete evidence of the strict behavior: its catalog is schema 21 and its DBs are schema 116, while the current build requires 23/118. Opening those stores with the current build returns `SchemaVersionMismatch`/catalog refusal before any read or write.

---

## Open questions / what would need a decision

1. **Production commit count is not instrumented.** The 7/13 figure is the store-only fixture. The derived production path is 5 + P (text) and 11 + P₁ + P₂ (one tool), but P and the observation-readiness commits are not measured by that test. A real-turn SQLite trace is needed to lock the production number.
2. **TEMP readiness commits vs main WAL.** Readiness writes go to connection-local TEMP tables (`observation_readiness.rs:35-53`), so they likely add `COMMIT` calls without dirtying main pages. This needs confirmation with `dbstat`/WAL-frame attribution before using "commits" and "writes" interchangeably.
3. **Catalog write frequency.** `publish_activity` rewrites the whole catalog when the human-message timestamp advances (`metadata.rs:93-117`). It is one JSON rewrite per human message, not per model turn, but it still serializes every Session on each prompt; the 2026-11-03 report measured this as a major CPU cost before the persistent-map fix (`docs/pi-durable-cost-model/2026-11-03-native-regression.md:30-36`).
4. **Current runtime root is unusable by this build** (catalog 21 < 23, DB 116 < 118). Any plan to remove version checks must decide whether to delete/recreate the root, migrate, or accept old files. The repository currently documents "no migration; reset the whole runtime root" (`src/local_runtime/session.rs:86-105`).
5. **One DB per node** means a Session with N branches/children has N databases and N connections. The rewrite should decide whether Pi-durable-style single-store-per-Session (or per-product) is the target; this report only establishes the current fan-out.

## What I did not check

- TUI/Web Console caches, App Server protocol schemas, and non-storage version constants.
- A fresh build's exact 72/99 table/index count (derived from source + 69-table schema-116 DB; not created).
- `session_archive` import (none found; export only) and archive compatibility beyond the format string.
- Real model-provider behavior, network latency, device write amplification, WAL checkpoint timing.
- Pi Durable's actual on-disk layout (only the rustX side was in scope).
- Full `crates/rustx-durable` test suite and Clippy; only the single warmed-turn test was run.
