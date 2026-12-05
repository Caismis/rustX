# rustX version-check inventory

Read-only inventory of `/home/capi/Documents/codes/rustX` at `947dea653` (excluding `target/`, `node_modules/`). Method: ripgrep over `*.rs`, `*.ts`, `*.json`, `*.md` for `*_VERSION`, `schema_version`, `protocol_version`, `user_version`, `format`, `unsupported`; then manual reads of each gate and its tests. No files were modified except this report.

## 0. Premise corrections (important)

The brief's example numbers do not match HEAD:

| Brief says | Actual at HEAD | Evidence |
|---|---|---|
| SQLite "schema 90" | `SQLITE_SCHEMA_VERSION = 118` | `crates/rustx-durable/src/sqlite.rs:378`; docs mention 90 only historically (`docs/conversation-reading.md:485`, `docs/session-archive.md:6`) |
| Session catalog schema 17 | `SESSION_CATALOG_SCHEMA_VERSION = 23` | `src/local_runtime/session.rs:110`; stale docs say 17 (`docs/durable-sessions.md:271`) |
| App Server protocol v35 | `APP_SERVER_PROTOCOL_VERSION = 85` | `src/app_server/protocol.rs:15`; no `v35` occurrence in source |
| "user_version" | Not used | ripgrep finds no `PRAGMA user_version` / `application_id`; version lives in table `rustx_store.schema_version` (`crates/rustx-durable/src/sqlite/schema.rs:183`) |
| Workflow file version field | None exists | `schemas/workflow.schema.json` has no `version`; `WorkflowFileDocument` has no version field (`crates/rustx-workflow/src/workflow_file.rs:10-17`) |

Also: the store is one SQLite file per conversation: `sessions/<session>/conversations/<conversation>/conversation.sqlite` (`src/local_runtime/session/creation.rs:409-421`), opened via `SqliteConversationStore::open` / `open_existing` (`crates/rustx-durable/src/sqlite/schema.rs:1089`, `:1128`).

## 1. Summary counts

| Group | Gates | Tests asserting refusal |
|---|---:|---:|
| A. SQLite store on-disk schema | 3 entry-point checks for one constant (118) + legacy/root shape + 19 shape verifiers | 30 |
| B. Session catalog + local-root layout | 3 catalog readers, 1 reservation-layout gate | 3 |
| C. Config files | 2 (`rustx.toml` 14, model catalog 2) | 2 |
| D. Event/content envelopes | 2 (event envelope 1, ContentRef 1) | 0 dedicated |
| E. App Server wire | 2 (JSON `initialize` 85, WS subprotocol 85) + 3 aux subprotocols | 3 (+1 shared) |
| F. Runtime Client wire | 1 (91) | 3 (2 dedicated + 1 shared) |
| G. Execution protocol/transport wire | 4 (`PROTOCOL_VERSION` 12 in bootstrap/Hello/Admission/delegation) + path `/execution/v10` | 5 |
| H. Subagent child IPC wire | 1 (42) | 3 |
| I. Plugin/manifest on-disk formats | 3 (plugin `$schema`, MCP `$schema`, managed-Python manifest) | 2 |
| J. Semantic versions (not format gates) | 4 (plugin release, FastMCP pin, uv minimum, digest framing) | 1 (FastMCP tamper) |
| **Total** | **~24 distinct checks** | **~53 dedicated** |

"Version checks" are concentrated: the store constant is compared in 3 production open paths (`open`, `open_bound_existing`, `from_connection`) plus the open benchmark, catalog 23 in 3 readers, and App Server 85 is duplicated in 6 places (Rust const, WS subprotocol literal, TUI const, web-console literal, generated `v85.*` filenames, fixtures).

## 1b. Master table (one row per gate)

| # | Gate | file:line | Compared / rule | Mismatch result | Producer -> consumer | Class |
|---|---|---|---|---|---|---|
| 1 | Store schema 118 | `crates/rustx-durable/src/sqlite/schema.rs:180-195` | `rustx_store.schema_version != 118` | `SchemaVersionMismatch`; no migration | `create_schema` -> all store opens | on-disk |
| 2 | Legacy store root | `schema.rs:135-162` | old `inbox_meta` or no `rustx_store` | `SchemaVersionMismatch{0}` / `IncompatibleSchema` | old DB -> `open`/`from_connection` | on-disk |
| 3 | Store shape | `schema/shape.rs:23,98` + 19 `verify_schema` fns | exact DDL fingerprint / required tables, columns, indexes | `IncompatibleSchema` | `create_schema` -> every open | on-disk |
| 4 | Session catalog 23 | `session/catalog_file.rs:20-34`; `catalog_commit.rs:450-458`; `uploads.rs:849` | `schema_version != 23` | `SessionError::Catalog` / "unsupported upload catalog" | catalog publish -> catalog open, upload projection | on-disk |
| 5 | Local-root layout | `runtime/local_storage.rs:405-431,462-486,765-772` | no `conversation-reservations/` + existing `sessions/` | `unsupported local runtime layout` IO error | `ProductRoot::create` -> `existing`/`SessionController::open` | on-disk |
| 6 | Runtime config 14 | `local_runtime/config.rs:520-527`; `configuration/capture.rs:1841-1853` | `schema_version != 14` | `UnsupportedSchemaVersion` / `LaunchFailure` | authored `rustx.toml` -> capture, validate, repair | on-disk |
| 7 | Model catalog 2 | `model/catalog.rs:473,491,904-910` | `schema_version != 2` | `UnsupportedSchemaVersion` | authored catalog/init -> `ModelCatalog` | on-disk |
| 8 | Event envelope 1 | `rustx-types/src/events/types.rs:137,208`; `journal.rs:755-759,85-91` | envelope `schema_version != 1` | `InvalidReference`; row refused | event producer -> journal read/projection | on-disk + wire |
| 9 | ContentRef 1 | `rustx-durable/src/sqlite/content.rs:474`; `runtime_client/projection/read.rs:892` | `reference.version != 1` | invalid reference / `ContentSourceUnavailable` | content publisher -> durable read, Runtime Client | wire/content |
| 10 | App Server 85 | `app_server/protocol.rs:15`; `connection.rs:1095` | `initialize.protocol_version != 85` | `UnsupportedVersion` | Rust server -> TUI/web console | wire |
| 11 | App Server WS v85 | `app_server/transport/websocket.rs:34,319` | offer must contain `rustx.app-server.v85` | HTTP handshake reject | Rust server -> TUI/web console | wire |
| 12 | Aux WS v5/v1/v1 | `product_host.rs:22-24,122-127`; `workspace_picker.rs:16` | exact subprotocol literals | HTTP handshake reject | Rust server -> product host clients | wire |
| 13 | Upload v1 | `app_server/upload_transfer.rs:38,374` | exact `rustx.session-upload.v1` | 401 handshake reject | Rust server -> upload client | wire |
| 14 | Runtime Client 91 | `runtime_client/types.rs:71`; `host/control.rs:239` | requested `!= 91` | `UnsupportedProtocolVersion` | runtime host -> RC endpoint/stdio | wire |
| 15 | Execution 12 | `execution-protocol/src/lib.rs:33`; `execution-server/src/binding.rs:578`; `execution-client/src/main.rs:280,1077` | bootstrap/Hello/Admission `!= 12` | `Reject::UnsupportedVersion` / client exit | server -> client; parent -> delegated child | wire |
| 16 | Execution path v10 | `execution-transport/src/endpoint.rs:81`; `channel.rs:583` | path must be exactly `/execution/v10` | URL error / HTTP 404 | client URL -> server WS | wire |
| 17 | Subagent IPC 42 | `runtime/subagent/ipc.rs:62,130`; `local_runtime/subagent_child.rs:291` | `protocol_version != 42` | startup error / child exit | parent -> child | wire |
| 18 | Plugin `$schema` | `plugins/manifest.rs:7-8,95-103` | exactly `.../1.0.0/plugin.schema.json` | `Invalid` diagnostic, no manifest | plugin package -> loader | on-disk |
| 19 | Plugin MCP `$schema` | `plugins/mcp.rs:7,60-68` | exactly `.../1.0.0/mcp.schema.json` | diagnostic, empty servers | plugin package -> loader | on-disk |
| 20 | Managed Python manifest | `tools/python/fixture_store.rs:39,641`; `execution-client/src/managed_python/mod.rs:33,1039` | `format == ...-v1` + identity claims | `PythonToolError::Storage` | host/client materializer -> prepared-state reader | on-disk |
| 21 | Hook reply 1 | `runtime/hooks.rs:269-296,315-345` | `reply.version == 1` | `HookOutcome::HandlerFailed` | hook process -> hook dispatcher | wire |
| 22 | Plugin release | `plugins/index.rs:57,465`; `local_runtime/plugin_resources.rs:465` | exact `version` string in selector/release | selector does not match | plugin manifest -> cache key/binding | semantic |
| 23 | FastMCP pin | `tools/python.rs:80`; `managed_python/mod.rs:22,1039` | `fastmcp == "4.0.3"` | prepared state rejected | materializer -> reader | semantic |
| 24 | uv minimum | `execution-client/src/workspace_python/interpreter.rs:15,450-458` | `version >= 0.10.0` | interpreter not usable | uv probe -> workspace Python | semantic |


## 2. A. SQLite store (`rustx-durable`)

### A1. `SQLITE_SCHEMA_VERSION = 118` — on-disk format gate

- Definition and rationale: `crates/rustx-durable/src/sqlite.rs:378` (version history comments `:280-377`; "Incompatible databases fail explicitly; there is no migration or legacy reader" `:92-93`).
- Comparison: `stored != 118` (`crates/rustx-durable/src/sqlite/schema.rs:180-195`).
- Mismatch: `ConversationStoreError::SchemaVersionMismatch { stored, expected }` (`crates/rustx-durable/src/store.rs:80-88`, message `:154-160`). `open` also sets `SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE` before refusal so a rejected WAL DB is not checkpointed (`schema.rs:1100-1107`), then refuses before changing journal settings (`:1109-1112`).
- Producers: `create_schema` inserts 118 into `rustx_store` (`schema.rs:995-997`) and re-reads/verifies it (`:1001-1015`).
- Consumers / entry points:
  - `SqliteConversationStore::open` (`schema.rs:1089-1124`, checks at `:1109-1112`)
  - `open_existing` / `open_bound_existing` (`schema.rs:1128-1140`, `:1168-1253`, check `:1253`)
  - `from_connection` (`schema.rs:1288-1300`, checks `:1294-1297`)
  - archive reader `open_for_archive`
- Class: on-disk format gate.

### A2. Legacy / non-store roots — on-disk format gate

- `reject_legacy_schema`: presence of old `inbox_meta` table returns `SchemaVersionMismatch { stored: 0, expected: 118 }` (`schema.rs:135-149`).
- A database with tables but no `rustx_store` root returns `IncompatibleSchema("database contains table … but no rustx_store schema root")` (`schema.rs:150-162`).
- Class: on-disk layout gate.

### A3. Same version, different shape — on-disk format gates (no version number)

Even at 118, a store is refused if its schema does not match:
- Exact DDL fingerprint `CANONICAL_SCHEMA_SHAPE_BLAKE3` (`schema.rs` shape module `crates/rustx-durable/src/sqlite/schema/shape.rs:23`) and detailed verifier `verify_schema_shape` (`:98`), plus 19 module-level `verify_schema` functions (e.g. `manifest.rs:73`, `content_binary.rs:35`, `event_heads.rs:107`, `workflow_snapshot.rs:54`, `hooks/schema.rs:54`, `observation_request/composed/schema.rs:25`).
- Page size must be 512 (`schema.rs:196-202`).
- Class: on-disk shape gate; this is the second half of "strict schema refusal" and will survive removing the numeric compare.

### A4. SQLite internal schema cookies (not a format gate)

`PRAGMA main.schema_version` / `temp.schema_version` are used as cache-invalidation cookies in `event_insert.rs:93-105`, `append_validation.rs:30-36`, `manifest.rs:655-677`. These are SQLite's internal DDL counters, not the project format version. No test should confuse them with `SQLITE_SCHEMA_VERSION`.

## 3. B. Session catalog and local-root layout

### B1. `SESSION_CATALOG_SCHEMA_VERSION = 23` — on-disk format gate

- Definition and long "version gates meaning" comment: `src/local_runtime/session.rs:45-110`.
- Producer: catalog creation writes 23 (`src/local_runtime/session/creation.rs:212`); commit encoder writes it (`src/local_runtime/session/catalog_commit.rs` via `CatalogDocument`).
- Reader 1 (envelope-only decode): `PublishedCatalog::decode` compares `schema_version` to 23 before full decode; mismatch returns `SessionError::Catalog` with "unsupported session catalog schema; CFG3 requires UUIDv7 identities…" (`src/local_runtime/session/catalog_file.rs:20-34`).
- Reader 2 (full validation): `validate_document` compares `document.schema_version != 23` and returns "unsupported session catalog schema {found}; expected {expected}" (`src/local_runtime/session/catalog_commit.rs:450-458`).
- Reader 3 (upload projection): separately opens the catalog file and returns `"unsupported upload catalog"` if it is not 23 (`src/local_runtime/session/uploads.rs:844-851`).
- Class: on-disk format gate, with a semantic component: the comment argues older catalogs decode cleanly but mean something different (pre-provenance clone/fork history).

### B2. Local-root reservation namespace — on-disk layout gate (no numeric version)

- Rule: a populated root without `conversation-reservations/` is an unsupported older layout. `ProductRoot::existing` calls `validate_or_fresh` (`src/runtime/local_storage.rs:405-431`); `create` / `ensure_reservation_namespace` repeats the refusal (`:462-486`).
- Mismatch: `io::Error` with "unsupported local runtime layout: this populated root predates the Conversation reservation namespace… rustX never deletes or reinterprets the old data." (`:765-772`).
- Producers: `ProductRoot::create` creates the namespace before any `sessions/` tree; `reserve_conversation` writes permanent markers (`:528-559`).
- Consumers: `ProductRoot::existing`, `ProductRoot::create`, `SessionController::open`, child/subagent allocation.
- Class: on-disk layout gate. The catalog schema is intentionally independent of it (`src/local_runtime/session.rs:86-95`).

## 4. C. Config-file versions

### C1. `CURRENT_RUNTIME_SCHEMA_VERSION = 14` — on-disk config format gate

- Definition: `src/local_runtime/config.rs:30`; default when omitted: `:54-55`, `:405-406`.
- Gate 1: `CurrentRuntimeConfig::validate_authored` compares and returns `UnsupportedSchemaVersion { supported, found }` (`config.rs:520-527`; error type `:1044-1068`).
- Gate 2: `configuration::capture::source_restrictions` compares an explicit `schema_version` and returns `LaunchFailure` "unsupported runtime schema version" (`src/local_runtime/configuration/capture.rs:1841-1853`).
- Repair path (not a refusal): `repair::normalize_schema_version` rewrites any explicit integer to 14 and emits `ConfigRepairChange::UpdatedSchemaVersion` (`src/local_runtime/configuration/repair.rs:310-331`); non-integer shapes stay for strict validation (`:319-322`).
- Producers: user-authored `rustx.toml`, `init`/generation, repair.
- Consumers: capture/parse, `validate_authored`, source settings projection/resolution, TUI/web auto-repair display (`protocol/app-server/v85.ts:7315`).
- Class: on-disk config format gate; repair is a write-side normalizer, not a compatibility reader.

### C2. `MODEL_CATALOG_SCHEMA_VERSION = 2` — config/on-disk format gate

- Definition: `src/model/catalog.rs:63`; default when omitted: `:808-820`; authoring default `src/model/authoring.rs:15-25`.
- Gate: `validate_schema_version(found) != 2` → `ModelCatalogError::UnsupportedSchemaVersion` (`src/model/catalog.rs:904-910`), called from `validate_entries` (`:473`) and `validated_entries`/`from_document` (`:491`).
- Producers: user model catalog TOML / `init` generated catalog (`src/local_runtime/initialization.rs:115`, `:136`); the runtime layer's `[providers]/[models]` are converted with the current constant (`src/local_runtime/configuration/semantics.rs:113-124`).
- Consumers: `ModelCatalog::from_toml_slice`/`from_document`, configuration resolution.
- Class: on-disk config format gate (with a semantic catalog-shape component). No dedicated refusal test found; it is only exercised indirectly.

## 5. D. Event and content envelopes

### D1. `EVENT_SCHEMA_VERSION = 1` — on-disk + wire envelope gate

- Definition and explicit independence from store version: `crates/rustx-types/src/events/types.rs:130-137`; field `RuntimeEventEnvelope.schema_version` (`:205-210`).
- Write gate: `persist_event_tx` rejects any envelope whose version is not 1 before insert (`crates/rustx-durable/src/sqlite/journal.rs:755-759`).
- Read gate: journal rows must agree with their JSON envelope and with 1 (`journal.rs:78-91`); projections and auxiliary readers repeat the check (`projection.rs:354,407,445,568`; `auxiliary/validation.rs:320`; `auxiliary_lineage.rs:282`; `request/snapshot.rs:373`; `compaction_resources.rs:232`).
- Producers: all event sinks / `ConversationStore::append_event`; consumers: journal reads, runtime-client projection, archive export.
- Class: on-disk envelope gate (also the wire envelope for the Runtime Client). No dedicated mismatch test found.

### D2. `ContentRef.version = 1` — wire/content gate

- `ContentRef` carries `version: u16` (`crates/rustx-types/src/observation/content.rs:183-190`); constructors set 1 (`:231-233`).
- Durable read rejects `reference.version != 1` (`crates/rustx-durable/src/sqlite/content.rs:473-477`); runtime-client projection read rejects the same (`src/runtime_client/projection/read.rs:885-895`).
- Delta equality also compares it (`src/runtime_client/delta.rs:334`).
- Class: wire/API content-format gate (not a persisted schema version).

## 6. E. App Server wire protocol (v85)

### E1. JSON `initialize.protocol_version` — wire gate

- Constant and "no compatibility mode": `src/app_server/protocol.rs:13-15`; field `InitializeParams.protocol_version` (`:88`); error variant `UnsupportedVersion { supported, requested }` (`:1609`).
- Gate: exact `!= 85` in `AppServerConnection::dispatch`; returns JSON-RPC failure `unsupported_version` without initializing (`src/app_server/connection.rs:1093-1101`). Success echoes 85 and capabilities (`:1116-1122`).
- Producers: Rust App Server; consumers: TUI, web console, tests/examples.
- Class: wire-protocol gate.

### E2. WebSocket subprotocol `rustx.app-server.v85` — wire gate

- Constant: `src/app_server/transport/websocket.rs:34`.
- Gate: ordinary lane requires the offer to contain it (`:319`); product-host/observer/workspace-picker lanes require their own exact subprotocol literals (`:291-313`). Failed admission is an HTTP rejection (`:335-345`).
- Auxiliary subprotocol versions: `rustx.product-host.file-read.v5` and `rustx.product-host.file-observe.v1` (`src/app_server/product_host.rs:22-24`; check `:122-127`), `rustx.product-host.workspace-picker.v1` (`src/app_server/product_host/workspace_picker.rs:16`).
- Session-upload lane uses exact `rustx.session-upload.v1` (`src/app_server/upload_transfer.rs:38`; gate `:370-386`, 401 on mismatch).
- Class: wire-protocol gates.

### E3. Client-side checks

- TUI: `APP_SERVER_PROTOCOL_VERSION = 85` (`tui/src/app-server/client.ts:78`); sends it and rejects a different negotiated result (`:242-250`); requires server-selected subprotocol `rustx.app-server.v85` (`tui/src/app-server/websocket-transport.ts:40`, `:145-151`).
- Web console: hard-coded `protocol_version: 85` and subprotocol offer (`web-console/src/client/app-server.ts:462`, `:480`); rejects response `protocol_version !== 85` or missing capabilities (`:484`); maps `unsupported_version` to an "incompatible" state (`:513`).
- Generated artifacts are pinned by filename/content: `protocol/app-server/v85.ts`, `v85.schema.json`; generator test asserts that pair is the only generation (`src/app_server/schema.rs:2092-2100`).
- Class: wire-protocol gates/client-side duplication.

## 7. F. Runtime Client protocol (v91)

- Constant: `RUNTIME_CLIENT_PROTOCOL_VERSION = 91` (`src/runtime_client/types.rs:71`); independent of event/manifest versions (`:19-24`, test `:1198-1209`).
- Gate: `RuntimeClientHost::attach` compares requested version and returns `RuntimeClientError::UnsupportedProtocolVersion { supported, requested }` (`src/runtime_client/host/control.rs:239-244`; error type `types.rs:846`).
- Producers: runtime host; consumers: Runtime Client endpoint/stdio and tests.
- Class: wire-protocol gate.

## 8. G. Execution protocol/transport (v12, path v10)

- Constant: `PROTOCOL_VERSION = 12` (`crates/execution-protocol/src/lib.rs:33`); `Hello.version` must equal it (`:705`), `Admission.version` is always it (`:750`), reject code `UnsupportedVersion` (`:788`).
- Bootstrap gate (client): a bundle naming another version is refused before workspace/socket work (`crates/execution-client/src/main.rs:277-282`).
- Hello gate (server): `version != PROTOCOL_VERSION` → `Reject::UnsupportedVersion` (`crates/execution-server/src/binding.rs:578-580`); it applies to both data and control lanes (`crates/execution-server/src/tests.rs:706-758`).
- Admission echo gate (client): admission must echo `hello.version` plus identities (`crates/execution-client/src/main.rs:1077-1085`).
- Delegated child gate: `ChildExecutionGrant.admission.version` must equal 12 (`src/local_runtime/session_runtime_manager/execution/delegation.rs:51-56`).
- Transport path gate: exact `/execution/v10` in URL validation (`crates/execution-transport/src/endpoint.rs:75-84`) and WS request-target (`channel.rs:577-586`). Note path revision (v10) is deliberately not equal to `PROTOCOL_VERSION` (12).
- Producers: execution server bootstrap/admission (`bootstrap.rs:57`, `recovery.rs:398`, `delegation.rs:366`), client Hello (`main.rs:299`, `skill_worker.rs:187`).
- Class: wire-protocol gates.

## 9. H. Subagent child IPC (v42)

- Constant: `SUBAGENT_IPC_VERSION = 42` (`src/runtime/subagent/ipc.rs:62`); `SubagentChildSpec.protocol_version` must equal it (`:130-131`).
- Gate: child compares before composing runtime and exits with "unsupported control protocol version {found} ({expected})" (`src/local_runtime/subagent_child.rs:289-300`).
- Producers: parent (`src/runtime/subagent/process.rs:195`, `:3372`); consumer: child.
- Class: wire-protocol gate (parent→child control frame).

## 10. I. Plugin / manifest on-disk formats

### I1. Agent Plugins 1.0 `$schema` — on-disk manifest schema gate

- `MANIFEST_SCHEMA = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json"` (`src/plugins/manifest.rs:7-8`).
- Gate: `$schema` must equal exactly; otherwise `PluginDiagnosticCode::Invalid`, "Missing or unsupported plugin schema", at `$schema` (`manifest.rs:95-103`).
- MCP config: `MCP_SCHEMA = ".../1.0.0/mcp.schema.json"`, exact comparison; mismatch means the whole MCP file is ignored with a diagnostic (`src/plugins/mcp.rs:7`, `:60-68`; test uses 1.1.0 to prove refusal `src/plugins/tests.rs:224-227`).
- Producers: plugin package authors; consumers: plugin loader/index/config binding.
- Class: on-disk manifest schema gate.

### I2. Plugin `version` — semantic release, not a schema gate

- `plugin.json.version` is an optional **opaque string**, not parsed as semver (`src/plugins/manifest.rs:14`, `:116`; tests accept `"odd release"`, `""`, `"not semver"` at `src/plugins/tests.rs:140,184,462`).
- It becomes `PluginRelease::Version` / `Unversioned` (`crates/rustx-types/src/plugins.rs:83-95`), feeds the cache key (`src/plugins/index.rs:57`, `:465`) and exact source-selector matching (`src/local_runtime/plugin_resources.rs:465`).
- Re-verification on the Execution Client requires the retained manifest's name+version to equal the captured release (`src/plugins/reader.rs:354-361`).
- Class: semantic version (release identity), exact equality when used, no validation/migration.

### I3. Managed Python prepared-state manifest — on-disk format gate

- `MANIFEST_FORMAT = "rustx-managed-python-package-v1"` on both host and Execution Client (`src/tools/python/fixture_store.rs:39`; `crates/execution-client/src/managed_python/mod.rs:33`).
- Gate: `manifest.format == MANIFEST_FORMAT` plus package/fingerprint/entrypoint/FastMCP/Python/uv/OS/arch; any mismatch is a hard `PythonToolError::Storage` "does not match its claimed identity inputs" (`fixture_store.rs:641-660`; client `managed_python/mod.rs:1039-1058`).
- Related semantic pin: `MANAGED_FASTMCP_VERSION = "4.0.3"` (`src/tools/python.rs:80`; client `managed_python/mod.rs:22`) is compared in the same validity check.
- Class: on-disk prepared-state gate + semantic dependency pin.

### I4. Skill cache ownership markers — on-disk marker gate (v1)

- `.rustx-owned` marker content must equal `b"rustx user skill cache v1\n"` (`crates/execution-client/src/skill_transfer.rs:28`, check `:1116-1125`); mismatch is treated as unowned/removed, not read.
- Collection proof marker `b"rustx skill collection proof v1\n"` is compared in `crates/execution-client/src/skills.rs:948`.
- Class: on-disk cache marker; version is embedded in marker bytes rather than a numeric field.

## 11. J. Versions that are not gates (avoid counting them as checks)

| Field / constant | Where | Why it is not a gate |
|---|---|---|
| `MANIFEST_SCHEMA_VERSION = 7` | `src/protocol/manifest.rs:30`, written `:151` | Produced into every `RuntimeManifest`; no comparison/refusal found (`ripgrep` finds only writer and re-export). |
| `CONTEXT_COMPATIBILITY_ABI_VERSION = 7` | `src/context/assembly.rs:27`, written `:427` | Only constructed in `ContextCompatibilityManifest::native`; no consumer compares it. |
| `SUBMISSION_ENCODING_VERSION = 1` | `src/runtime/auxiliary/submission.rs:23` | Salt in auxiliary fingerprint preimages (`:133`, `:151`); never compared to input. |
| Session archive `FORMAT = "rustx-session-archive/v11"` | `src/session_archive.rs:27`, written `:303-304` | Archive is export-only; no importer/reader/validator exists (docs confirm no import, `docs/session-archive.md:6-19`). Tests only assert the label (`src/local_runtime/session/tests/archive_tests.rs:269,709,877`). |
| Archive `durable_schema: 118` and `"schemas"` map | `src/session_archive.rs:304-307` | Informational manifest metadata; no consumer. |
| Subagent digest framing `rustx-agent-definition-v7`, `rustx-subagent-profile-v9` | `src/runtime/subagent/catalog.rs:76`, `resolver.rs:376` | Hash-domain salts (`catalog.rs:596`, `resolver.rs:1201`); changing them changes identity, but nothing compares a stored value. |
| Skill `SkillVersionId` / `rustx-skill-definition-v1` | `src/skills/package.rs:122-228`, `crates/rustx-types/src/skills/identity.rs:8` | Content-derived identity; no refusal. |
| `MANAGED_FASTMCP_VERSION` | `src/tools/python.rs:80` | Semantic, but compared in prepared-state validity (see I3). |
| `UV_MINIMUM = "0.10.0"` | `crates/execution-client/src/workspace_python/interpreter.rs:15`, `:450-458` | Semantic prerequisite (`version >= minimum`); not a format/protocol gate. |
| Anthropic `anthropic_version = "2023-06-01"` | `crates/rustx-types/src/model/adapter/anthropic/config.rs:36` | Sent as a provider header; not validated by rustX. |
| App Server `client.version`, archive `rustx_version`, manifest `runtime_version` | `src/app_server/protocol.rs:88-100`, `src/session_archive.rs:303`, `src/protocol/manifest.rs:39` | Free-form build metadata, length-bounded at most. |
| Workflow schema "v1" vocabulary | `src/runtime/workflow/compiler.rs:964-1018` | Compile-time accepted JSON-Schema keyword set; no file version field. |
| Config generations/revisions (`SessionCatalog.generation`, settings revision, `RuntimeClientCursor`) | e.g. `session.rs:426`, `runtime_client/types.rs:80` | Monotonic counters/identities, not format versions. |

## 12. Tests asserting refusal behavior

Counted: **53 dedicated tests** (55 if shared conformance scenarios are counted). Grouped by gate.

### A. SQLite store (30)
`crates/rustx-durable/src/sqlite/schema/tests.rs`:
- `:116` `a_version_100_stream_layout_is_refused_without_migration`
- `:222` `incompatible_schema_fails_without_migration_or_repair`
- `:268` `a_version_30_questionnaire_journal_is_refused_at_open_never_decoded`
- `:350` `a_version_31_subagent_ownership_journal_is_refused_at_open_never_decoded`
- `:402` `schema_101_event_indexes_are_refused_without_rewriting_the_store`
- `:442` `schema_102_text_kind_indexes_are_refused_without_rewriting_the_store`
- `:502` `incompatible_page_geometry_is_rejected_without_modifying_the_file` (shape, not version)
- `:531` `rejected_wal_database_does_not_checkpoint_on_close` (109 / shape)
- `:831` `schema_34_without_fixed_trace_index_contract_is_rejected`
- `:857` `preceding_schema_is_rejected_before_event_deserialization`
- `:885` `message_keyed_block_layout_is_rejected_without_rewriting_either_open_path`
- `:939` `workflow_node_wait_vocabulary_requires_current_store_format_without_rewrite`
- `:1007` `workflow_node_io_and_indexes_require_current_schema_without_rewrite`
- `:1095` `pre_integration_stores_are_refused_and_left_untouched`
- `:1168` `a_current_store_records_the_typed_interaction_audit_schema_version` (positive half; not counted in the 53 refusals)

Other store files:
- `scoped_event_index_tests.rs:355` `scoped_indexes_require_partial_predicates_and_previous_schema_is_rejected`
- `final_settlement_tests.rs:687` `independent_final_commit_schema_is_refused_without_rewriting`
- `content_binary_tests.rs:413` `binary_integrity_schema_refuses_68_and_relaxed_digest_tables`
- `canonical/tests.rs:206` `transcript_tool_obsolete_schemas_are_refused_without_backfill`
- `bounded_work_tests.rs:482` `bounded_work_append_revision_uses_canonical_metadata_and_survives_reopen` (version-mismatch branch at `:537-543`)
- `reading/tests.rs:1166` `schema_56_without_inherited_watermark_is_rejected_before_shape_validation`
- `event_heads/tests.rs:310` `narrowed_event_index_schema_rejects_version_86_without_migration`
- `observation/tests/event_probe.rs:305` `deferred_native_event_schema_refuses_the_old_overlay_database`
- `observation/tests/event_probe.rs:1035` `inline_journal_schema_rejects_previous_layout_without_migration`
- `observation_request/composed/schema_tests.rs:126` `binary_fragment_gate_rejects_schema_70_without_rewriting_it`
- `observation_request/composed/schema_tests.rs:156` `independent_source_witness_layout_is_rejected_without_migration`
- `observation_request/composed/scalar_tests.rs:838` `configuration_bound_scalar_schema_refuses_the_previous_encoding_identity`
- `observation_request/state_preview_tests.rs:259` `previous_eager_state_layout_is_rejected_without_migration`
- `auxiliary/tests/ownership.rs:1749` `schema_70_is_rejected_without_rewriting_the_database`
- `auxiliary/tests/contract.rs:1469` `pre_integration_main_and_auxiliary_versions_are_rejected_without_rewrite`
- `tests/scripted/durable/request_tests/structured_format.rs:47` `previous_request_store_formats_are_rejected_at_open_without_rewrite`

### B. Session catalog / local root (3)
- `src/local_runtime/session/tests/catalog_document.rs:10` `an_unsupported_catalog_schema_is_refused_without_touching_the_file` (versions 12 and 123; file left byte-identical)
- `src/local_runtime/session/tests/catalog_document.rs:120` `a_pre_provenance_session_catalog_is_refused_rather_than_reinterpreted` (23→22)
- `src/local_runtime/session/tests/cfg3_reservation.rs:355` `r10_old_populated_layout_is_rejected_before_allocation` (old `sessions/` tree without reservation namespace; bytes preserved, no namespace created)

### C. Config (2)
- `src/local_runtime/config/tests.rs:459` `unsupported_schema_version_fails` (99 → `UnsupportedSchemaVersion`)
- `src/local_runtime/configuration/repair_tests.rs:2024` `an_unsupported_user_version_is_invalid_in_projection_and_resolution_alike` (schema 9 rejected read-only; file unchanged)
- Repair normalization is asserted separately at `repair_tests.rs:444` (`explicit_schema_versions_are_normalized_and_omission_is_preserved`) — it rewrites rather than refuses.

### D. App Server (3 dedicated + 1 shared)
- `tests/scripted/app_server/protocol/admission.rs:25` `initialize_rejects_v53_and_malformed_wire_is_transactional` (everything 0..84 rejected; stays `NotInitialized`)
- `tests/scripted/app_server/transports.rs:88` `legacy_app_server_revision_is_refused_before_normal_admission` (80 rejected)
- `tests/process/app_server.rs:3750` `app_server_websocket_authentication_framing_and_protocol_errors` (old `v53` subprotocol offer rejected; wrong token/no offer rejected)
- Shared conformance: `tests/support/app_server_conformance.rs:146` rejects versions 6,25,26,39 inside `checkpoint_and_subscribe`.

### E. Runtime Client (2 dedicated + 1 shared)
- `src/runtime_client/host/tests.rs:2101` `attachment_lifecycle_and_request_id_scope` (future 92 rejected at `:2143-2151`)
- `tests/scripted/runtime_client/protocol.rs:394` `attachment_request_correlation_and_version_negotiation` (all 0..90 and 92 rejected)
- Shared conformance: `tests/support/runtime_client_conformance.rs:896-925` (previous and future versions rejected)

### F. Execution protocol/transport (5)
- `crates/execution-server/src/tests.rs:706` `previous_wire_revision_cannot_admit_either_lane` (data + control lane `Reject::UnsupportedVersion`)
- `crates/execution-server/src/tests.rs:83` `wrong_hello_fields_never_consume_a_reservation` (includes unsupported version)
- `crates/execution-client/tests/bootstrap.rs:1371` `a_foreign_protocol_version_never_connects`
- `crates/execution-client/tests/websocket.rs:958` `websocket_session_version_and_generation_mismatches_stay_reserved` (tampered `bootstrap.version = 1` never reaches listener)
- `crates/execution-transport/src/tests.rs:28` `endpoint_validation_rejects_everything_insecure_or_ambiguous` and `:286` `websocket_server_rejects_wrong_path_and_origin` (v9/v1/extra path rejected)

### G. Subagent IPC (3)
- `src/runtime/subagent/ipc.rs:1158` `a_version_30_hello_is_refused_before_composition`
- `src/local_runtime/subagent_child.rs:1936` `both_version_31_hello_formats_are_rejected_before_runtime_composition`
- `src/local_runtime/subagent_child.rs:1973` `version_33_hello_is_rejected_before_runtime_composition`

### H. Plugins (2)
- `src/plugins/tests.rs:56` `plug641_p1_manifest_failure_stops_component_reads` (unsupported `$schema` stops component reads)
- `src/plugins/tests.rs:233` `plug641_p1_direct_child_only_and_native_tolerance` (MCP `1.1.0` schema ignored with diagnostic)

### I. Managed Python (2)
- `src/tools/python/fixture_store.rs:2002` `a_tampered_published_state_fails_closed`
- `src/tools/python/fixture_store.rs:2067` `a_manifest_claiming_identity_inputs_that_reuse_does_not_verify_fails_closed` (foreign package/entrypoint/FastMCP/Python/uv all rejected; manifest not rewritten)

### Not tested for refusal
- Event envelope version mismatch (`EVENT_SCHEMA_VERSION`): no dedicated negative test found.
- `ContentRef.version != 1`: no dedicated negative test found.
- Hook reply `version != 1`: no dedicated test; code returns `HookOutcome::HandlerFailed` (`src/runtime/hooks.rs:315-345`).
- Model catalog schema 2 mismatch: no dedicated test.
- Archive format v11: no reader/refusal test because there is no importer.
- `MANIFEST_SCHEMA_VERSION`: no test asserts mismatch because nothing consumes it.

## 13. Open questions / not checked

1. **Docs drift**: `docs/durable-sessions.md:271` says catalog 17, code says 23; `docs/conversation-reading.md:485` and `docs/session-archive.md:6` say SQLite 90, code says 118; `web-console/CHAT.md:487` says "v83" while the literal is `v85`. These are documentation inaccuracies, not code gates.
2. **Intentional gaps**: `MANIFEST_SCHEMA_VERSION=7`, `CONTEXT_COMPATIBILITY_ABI_VERSION=7`, `SUBMISSION_ENCODING_VERSION=1`, archive v11, and digest framing constants are emitted or hashed but never compared. Removing "all version checks" would not touch them; removing their *fields* would change persisted/wire shapes and fingerprints.
3. **Shape gates are the larger surface**: 19 `verify_schema` functions plus the shape fingerprint enforce 118's layout even after a numeric-version removal. I did not audit every shape assertion; they are enumerated by file in §A3.
4. **Not checked**: compiler/feature-version gates, dependency semver constraints in `Cargo.toml`, CI/toolchain versions, provider API versions other than Anthropic, and any version checks in generated `protocol/app-server/v85.ts` beyond the runtime `protocol_version` compare (it is a generated type surface, not a checker).
5. **No `v35`**: if the brief's v35 refers to an older branch or doc, it is not present at this HEAD; only v85 App Server and v91 Runtime Client exist.
