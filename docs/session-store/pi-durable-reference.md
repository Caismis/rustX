# pi durable: session storage layout and per-turn write behavior

Read-only investigation of `/home/capi/Documents/codes/pi/packages/durable` (and its SQLite dependency
`/home/capi/Documents/codes/pi/packages/chord`). No repository files were changed. Dependencies are not installed in
this checkout (`node_modules` absent), so I did not run the durable test suite or benchmarks; counts below are a code
trace plus the project's own measured figures, called out as such.

Terminology used below:

- **logical commit / batch** — one `StorageWrite[]` with its own `seq`; one `Session.commit()` / `runtime.commit()` that
  writes something.
- **Storage.commit call** — one call of `Storage.commit(batches, receive, context)`, carrying one or more logical
  commits (group commit).
- **SQLite transaction** — one per `Storage.commit` call in `SqliteStorage`, not one per logical commit.
- **statement write** — one multi-row INSERT/UPSERT per table in a call.

## 0. Short answers

1. **Files per Harness/session:** one SQLite database file (`session.sqlite` in examples/tests), plus SQLite's
   `-wal`/`-shm` side files while open. All conversations — root, forks, child conversations/subagents — and all
   entries, tasks, submissions, documents share that one schema. Nothing is one-DB-per-conversation. A file can host
   several logical Durable storages with different table prefixes, and a Chord-backed `StoreStorage` can put several
   owners in one store; those are sharing options, not per-conversation files.
2. **Schema versioning:** the version lives in `durable_schema` (singleton row). At every open, pending migrations run
   in one transaction. A stored version **greater** than the newest known version is refused
   (`SQLite schema version N is newer than supported version M`); an older version is migrated forward. It is not an
   exact-version allowlist and does not use `PRAGMA user_version` or a checksum. JSONL is stricter: its `format` must
   equal `1` exactly or the file is rejected as corrupt. Document definitions and task definitions have their own
   version checks.
3. **Write shape:** streaming partials and tool progress are throttled, *deferred* commits held in memory; they reach
   Storage only when folded into the next commit that reads/writes `pi.live`, at close, or when the 1 s hold timer
   fires. A normal no-tool turn is **4 logical commits** (5 if the conversation creation is counted). A one-tool-call
   turn is **11 logical commits by code trace**; the project documents/measures **12** per run (CHANGELOG), the extra
   one being setup or a throttled progress store depending on the measurement. Multiple logical commits can be carried
   by one `Storage.commit` call, so DB transactions per turn are between 1 and the batch count.
4. **SQLite:** WAL, `synchronous=NORMAL`, `wal_autocheckpoint=1000`, busy timeout 5 s, `BEGIN IMMEDIATE` for writers,
   `TRUNCATE` checkpoint on close. One transaction per `Storage.commit` call, all its batches; committed batches keep
   individual `seq` values.
5. **JSONL alternative:** a directory with `main.jsonl` plus `doc-<id>.jsonl` / `task-<id>.jsonl` sidecars. Sidecars are
   appended first, then one main marker per commit; all markers of a call go in one `main.jsonl` write. Full history is
   also kept in memory.

## 1. Storage layout

### 1.1 One Storage per Harness, one SQLite file by default

`Harness.open(storage, …)` takes one `Storage`; the README's backend table says SQLite is “One database file”
(`README.md:1023-1031`). The Node adapter opens one `DatabaseSync` for one path and wraps it in one `SqliteStorage`
(`src/storage/sqlite/node.ts:15-22`). Tests and examples use one `session.sqlite` for a whole Harness, including
subagent child conversations (`test/examples/22-subagent-background.ts:262-267`; the child is created inside the same
Harness at lines 192-198).

SQLite can namespace Durable's tables/indexes with a prefix and multiple logical storages can share one file
(`README.md:1037-1041`). Cloudflare's adapter is one SQLite-backed Durable Object's SQLite (`README.md:1031`).
`StoreStorage` instead places Durable's tables and documents in a Chord store under an owner name; several owners can
share one store/database (`src/storage/store/storage.ts:114-145`). None of this is per conversation.

### 1.2 Tables (SqliteStorage)

Table names and indexes are declared in `src/storage/sqlite/schema.ts:9-34`, created in migration 1
(`src/storage/sqlite/migrations.ts:14-90`):

| Table | Key columns | What it holds |
|---|---|---|
| `durable_schema` | `singleton`, `version` | schema version (one row) |
| `durable_metadata` | `singleton`, `next_id TEXT`, `next_seq` | one row: next global record ID and next commit seq (`migrations.ts:15-20`) |
| `record_ids` | `id`, `record_type` | one row per minted ID; `record_type` distinguishes conversation/entry/task/submission/document (`migrations.ts:21-24`) |
| `conversations` | `id`, `owner_conversation_id`, `owner_task_id`, `record` JSON | every conversation: root, fork, child/subagent (`migrations.ts:25-32`) |
| `entries` | `id`, `conversation_id`, `head`, `commit_seq`, `record` JSON | every entry of every conversation in one table; `head` marks context ranges; `commit_seq` is the seq that stored it (`migrations.ts:33-41`) |
| `tasks` | `id`, `conversation_id`, `kind`, `status`, `abort_requested`, `background`, `record` JSON | one row per task; live transitions UPSERT the same row, terminal records stay (`migrations.ts:42-55`, `commit.ts:440-448`) |
| `submissions` | `id`, `conversation_id`, `request_id`, `status`, `record` JSON | one row per submission (`migrations.ts:56-65`) |
| `documents` | `id`, `kind`, `family`, `key_value`, `scope_kind`, `owner_id`, `created_at`, `retired_at`, `record` JSON | one row per document *incarnation*; address columns are the index; lifecycle bounds are seqs (`migrations.ts:66-80`) |
| `document_revisions` | `(document_id, seq)`, `kind`, `version`, `content` JSON | one base or delta revision per document per storing commit (`migrations.ts:81-89`) |

All record payloads are validated JSON (`CHECK (json_valid(record))`). `entries.commit_seq`, `documents.created_at`,
and `documents.retired_at` are commit sequence numbers, so history/fork points are per-commit boundaries.

Global identity is one namespace: `durable_metadata.next_id` is advanced once per `Storage.commit` call by
`candidateNextId()` (`src/storage/sqlite/storage.ts:697-703`, metadata written at `storage.ts:189-191`); `record_ids`
makes IDs unique across all five record types (`commit.ts:37-51`). `next_seq` advances per logical commit
(`storage.ts:170-192`).

### 1.3 Forks

A fork is a new `conversations` row with `parent: { conversationId, at }`; existing entries are not copied.
`ConversationRecord.parent` is defined at `src/types.ts:450-462`; `forkConversation()` stages that record at
`src/session/transaction.ts:374-403`, and selected documents are copied with new document IDs via `document.copy`
(`src/session/forks.ts:26-58`, `transaction.ts:404-414`).

Reads walk the parent chain segment by segment, bounded by the fork point: `readEntry` at
`src/storage/sqlite/storage.ts:336-357`, `readEntries` at `storage.ts:386-430`, ascending variant at
`storage.ts:432-475`. So fork history is shared by pointer, not duplicated entries, in the same file.

### 1.4 Child conversations / subagents

A child conversation carries `owner: { conversationId, taskId }`; the owning task carries `owner?: TaskId` in its
record (`src/types.ts:450-462`, `src/types.ts:739-755`). A task-owned conversation gets its owner from the task record
(`transaction.ts:384-403`). Tasks live in the same `tasks` table and reference `conversation_id`; task-scoped documents
use `scope_kind='task'`, `owner_id=<taskId>`. A subagent is therefore a conversation row + task rows + document rows in
the same database.

### 1.5 Documents and revisions

A document write produces:

- a `documents` row for a creation or retirement, or an update to the existing row (whole `record` JSON);
- one `document_revisions` row for any changed content: `kind='base'|'delta'`, `version`, and either the full JSON value
  (base) or Chord `Op[]` (delta) (`commit.ts:397-410`).

For a `history: "latest"` document, a base (or retirement) clears earlier revisions (`commit.ts:401-417`), so only the
current base+tail exists. Rewindable documents keep revisions and can be read at a historical point. Reads materialize
the newest base at or before the point plus the delta tail, verifying the version does not cross a base
(`storage.ts:660-695`). Document creation/copy source resolution happens inside the commit (`commit.ts:238-247`).

`pi.live`, the per-conversation runtime/presentation document, is `history: "latest"`, `fork: "initial"`, version 3
with a `migrate` function (`src/harness/live.ts:202-231`). Its `checkpointWhen` selects a **base** whenever no
generation and no running tool slot exists — idle, at a generation→tool-round handover, and between tools — so the delta
chain spans at most one generation or one overlapping tool round (`live.ts:222-230`).

## 2. Schema versioning and migration at open

### 2.1 SQLite (Durable’s tables)

`SqliteStorage.open()` calls `applySqliteMigrationsForSchema()` before reading metadata
(`src/storage/sqlite/storage.ts:132-141`). The migration list is immutable and ordered: versions 1, 2, 3
(`src/storage/sqlite/migrations.ts:132-136`):

- v1 creates all tables/indexes.
- v2 rebuilds `tasks` to add `sleeping` to the status CHECK (`migrations.ts:91-115`).
- v3 converts indexed strings (`tasks.kind`, `submissions.request_id`, `documents.kind/key_value`) from JSON string
  literals to plain text, and first refuses lone surrogates/NULs with a named CHECK (`migrations.ts:116-130`).

The actual application is Chord's `applySqliteMigrations` (`packages/chord/src/sqlite/migrations.ts:11-43`):

```sql
CREATE TABLE IF NOT EXISTS durable_schema (singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                                           version INTEGER NOT NULL CHECK (version >= 0)) STRICT;
INSERT OR IGNORE INTO durable_schema (singleton, version) VALUES (1, 0);
SELECT version FROM durable_schema WHERE singleton = 1;
```

- If `stored version > newest known version`, it throws
  `SQLite schema version <stored> is newer than supported version <current>` (`migrations.ts:34-36`). This is the only
  refusal.
- If stored is older, each migration with `version > stored` runs statement by statement and updates the row
  (`migrations.ts:37-41`).
- The whole migration (including the version update) is one transaction (`migrations.ts:25-42`), so an older database is
  migrated atomically. `SqliteStorage.open` closes the DB and rethrows on failure (`storage.ts:142-149`).
- Migration definitions must be contiguous starting at 1 or the call throws
  (`migrations.ts:19-23`).
- There is no exact-version allowlist, no application-id/checksum, no `PRAGMA user_version`, and no check that the
  existing table shapes match a claimed version. A version number that is numerically newer is refused; a lower one is
  assumed migratable. If someone set the version to 0 on an already-populated database, v1's `CREATE TABLE` would fail
  as “table exists”, not with a clean unknown-version message.

The project spec states the intended behavior: “Opening applies pending schema migrations in one transaction… A
database migrated by a newer version is refused by an older one” (`docs/spec.md:7049-7052`).

### 2.2 Chord store backend (StoreStorage)

`StoreStorage.open()` declares tables under an owner, calls `declared.prepare()` (which creates/migrates declared
tables), then `applyStoreMigrations()` rewrites older document-address layouts at every open without a commit
(`src/storage/store/storage.ts:114-145`). Table versions are per table via `defineTable`/`evolveTable`:
`Tasks` v2 and `Submissions` v2 (`src/storage/store/tables.ts:45-85`). The document-address rewrite is idempotent by
inspecting the stored record, not by a global schema version (`src/storage/store/migrations.ts:1-45`).

### 2.3 JSONL

JSONL has no migration path. `FORMAT_VERSION = 1` (`src/storage/jsonl/storage.ts:31`); every main marker and sidecar
record must have `format === FORMAT_VERSION` or parsing throws `JsonlCorruptionError` (`storage.ts:196-213`,
`storage.ts:226-240`). A v2 file is therefore “corrupt”, not “newer”.

### 2.4 Other version checks in the package (inventory, relevant to “remove all version checks”)

- **Document definitions:** a stored document version newer than the supplied definition is refused; an older version is
  migrated only if the definition has `migrate`, else refused (`src/documents.ts:182-194`, applied at 197-211).
  Example: `pi.live` v3 with migration from v1/v2 (`src/harness/live.ts:202-230`).
- **Task definitions:** a task whose stored `version` is newer than the installed definition is blocked
  `task_too_old`; an older one needs `migrate`, else `migration_failed`
  (`src/harness/scheduler.ts:2189-2193`, `3316-3329`, error at `3291`).
- **Store table evolution:** `evolveTable` versions 1→2 for Tasks/Submissions (`store/tables.ts:45-85`).
- Memory and IndexedDB backends have no schema migration/version table; JSONL has only the format equality above.

## 3. Write pattern of one model turn

### 3.1 Pipeline: tx → Session line → Writer → Storage

1. A handler calls `runtime.commit(change, context, options)` or `Conversation.commit()`. `commitWith()` resolves
   `CommitOptions.persistence` to a deferral window (`src/session/session.ts:470-519`).
2. The job runs on the Session mutation line. `Transaction.settleSuccess()` produces `StorageWrite[]`. A commit that
   writes nothing never reaches Storage (`session.ts:1101-1111`; contract at `src/types.ts:1380-1384`).
3. If deferred and `tx.holdable()` accepts it, the Writer admits a part with `writes: undefined`; it is published in
   memory only, not stored (`session.ts:1119-1133`).
4. Otherwise the commit is logically admitted: held changes for documents this transaction read/write are taken into
   the same batch via `tx.takeHeld()` (`session.ts:1145-1158`; implementation
   `src/session/transaction.ts:898-923`), then the Writer queues the part.
5. The Writer sends all queued *stored* parts in one `Storage.commit` call, one batch per part, and publishes results
   one at a time in line order (`src/session/writer.ts:71-80`, `writer.ts:170-192`). Publication is a macrotask apart
   (`writer.ts:194-270`, hop at `writer.ts:354-361`).
6. `Storage.commit` gives each batch its own seq, calls `receive(index, seq)` after durability, and returns
   `{kind:"stored"|"refused", stored, refused?}` (`src/types.ts:1380-1403`). A refusal stores the earlier batches only;
   no savepoints (`storage.ts:152-192`).

Group commit therefore reduces **calls/transactions/round trips**, not the number of logical commits or their rows.
At most 256 jobs may be outstanding (`CHANGELOG.md:254`; `docs/group-commit.md:1-18`).

### 3.2 Deferred streaming and tool progress (how writes are avoided)

- Answer partials: at most every `progress.partialIntervalMs` (default **100 ms**), one partial commit in flight,
  always `PROGRESS_COMMIT = { persistence: { kind: "deferred" } }` (`src/harness/agent.ts:37-41`,
  `src/harness/generation.ts:754-795`, `src/harness/live.ts:238-243`). `PartialChanges` records only new text/thinking
  as append ops and argument changes since the previous partial (`generation.ts:757-759`, 774-799). `finally` stops the
  throttle and awaits the in-flight commit (`generation.ts:821-825`).
- Tool output: same pattern at `progress.outputIntervalMs` (default 100 ms), adaptive byte rate, only changed leaf
  fields (`src/harness/tool.ts:951-1007`).
- `holdable()` accepts only document changes to existing conversation documents with `history: "latest"` and
  `fork: "initial"` at the stored version; any table write, new document, retirement, or migration makes the commit
  immediate (`src/session/transaction.ts:839-866`).
- A held commit is adopted in memory and shown to watches immediately; Storage sees it:
  - in the next commit that reads/writes `pi.live` (`takeHeld`, `session.ts:1145-1158`),
  - when the hold timer fires, default `persistWithinMs = 1000` (`agent.ts:37-41`;
    `session.ts:1297-1322`), which stores **all** held documents in one batch through the Writer
    (`session.ts:1251-1286`),
  - at close, or before a document leaves memory.
- Consequently a stream shorter than the window, or whose answer commit reads `pi.live`, adds **zero** extra Storage
  commits beyond the answer commit. A long stream adds roughly one batch per second (all held docs together), not one
  per partial. Project measurement: deferred progress cut storage transactions ~5.7x and disk writes ~2.9x for
  parallel-tool turns, 27x/9x for long answers (`CHANGELOG.md:143`).

### 3.3 Simple turn (no tool call)

From an existing conversation (root and its documents already committed), the minimal deterministic trace is **4
logical commits**:

| # | Where | Writes |
|---|---|---|
| 1 | `Conversation.submit()` → `admitSubmission` commit (`src/harness/submissions.ts:66-73`, `311-317`) | user input entry, submission row, `pi.live` (`run`/generation task id), generation task row (status pending), new IDs |
| 2 | scheduler reservation, `#reserve()` commit (`src/harness/scheduler.ts:1974-1982`, reserved record at 2044) | generation task row: pending→running |
| 3 | generation `prepare` commit (`src/harness/generation.ts:270-287`) | system entry/entries if the prompt/tools changed (always on the first turn), task row: running at `request` checkpoint; `latestEntryId` read only |
| — | generation `request` commit (`generation.ts:294-307`, `PROGRESS_COMMIT`) | **held, not stored**: `pi.live.generation = { attempt }`; a streaming partial also stays held |
| 4 | `answer()` commit (`generation.ts:959-966`; `concludeAnswer` at 984-1010; `endRun` at `src/harness/live.ts:286-321`) | assistant entry + `pi.usage` update, held `pi.live` changes folded in (base after generation cleared), submission placed→done, `pi.live.run` deleted, generation task terminal |

Count: 4 batches after the conversation exists; 5 if the conversation creation commit (conversation row + `pi.live`,
`pi.inbox`, `pi.usage`, `pi.provider`, agent doc; `src/harness/harness.ts:474-485`) is attributed to the first turn.
Each long stream adds one batch per fired `persistWithinMs` window. A synchronously fast model (as in tests) adds none.

### 3.4 One-tool turn

Code trace: **11 logical commits** after the conversation exists. The project's measured figure is **12 commits per
run** (`CHANGELOG.md:257`: “a run with one tool call stores 12 commits instead of 14”; `docs/group-commit.md:9-11`).

| # | Where | Writes |
|---|---|---|
| 1 | submit commit (`submissions.ts:66-73`, `311-317`) | user entry, submission, `pi.live.run`, generation #1 task |
| 2 | reserve generation #1 (`scheduler.ts:1974-1982`) | generation #1 pending→running |
| 3 | generation #1 `prepare` (`generation.ts:270-287`) | system entry/entries, generation #1 task at `request` |
| — | generation #1 `request` (`generation.ts:294-307`) | held `pi.live.generation.attempt` |
| 4 | `startToolRound` (`generation.ts:1178-1214`) | assistant (tool-call) entry, tool task row, `pi.live.tools` slot, `run.turns += 1`; takes held attempt and stores `pi.live` base |
| 5 | reserve tool task (`scheduler.ts:1974-1982`) | tool task pending→running |
| 6 | `commitIntent` second commit (`tool.ts:365-382`; first at 370-380 is held) | tool task at `execute` checkpoint (arguments, replay policy); no `pi.live` read, so held slot-`running` update is not taken here |
| 7 | tool `settle` (`tool.ts:1160-1276`) | tool-result entry, `pi.live` slot status done + entry id, tool task terminal; takes held slot-`running` ops and folds them into this `pi.live` change (base) |
| 8 | `endToolRound` (`generation.ts:1276-1330`) | `pi.live.tools` removed, generation #1 terminal + outcome receipt, next generation task created, `pi.live.run.taskId` handed over; held tool-output progress is folded here |
| 9 | reserve generation #2 (`scheduler.ts:1974-1982`) | generation #2 pending→running |
| 10 | generation #2 `prepare` (`generation.ts:270-287`) | generation #2 task at `request` (typically no new system entries) |
| — | generation #2 `request` (`generation.ts:294-307`) | held `pi.live.generation.attempt` |
| 11 | `answer()` (`generation.ts:959-966`) | assistant entry + usage, held attempt folded, submission done, `pi.live.run` deleted, generation #2 terminal |

The documented 12 is consistent with this 11-batch trace plus either the conversation-creation commit or one
`persistWithinMs` progress store in the measured run. I could not run the benchmark in this checkout to resolve which;
the trace is deterministic except for throttled progress stores.

The live-document test confirms the folding: its observed `pi.live` commit sequence for one tool call has 5
publications — submission, tool round (request attempt first), result (running status folded), tools-phase handover,
answer (second attempt first) (`test/harness-live-deltas.test.ts:131-166`). Before group commit it had separate request
and intent publications (`git show e5c6182ba -- …/harness-live-deltas.test.ts`, old lines 138-173).

### 3.5 How many `Storage.commit` calls, not batches?

The Writer sends all stored parts queued at the moment the previous call finishes as one call (`writer.ts:165-191`).
On local SQLite a phase usually awaits its own commit publication before the next phase starts, so the number of calls
is often close to the batch count; with any storage latency, several batches coalesce into one call. The correct
statement is: **4 or ~12 logical batches/seqs per turn; 1..N `Storage.commit` calls and SQLite transactions, with N ≤
batches**. The durable project does not persist a per-turn “call count”; its benchmark measures batch sizes and calls
(`docs/group-commit.md:293-300`).

### 3.6 Caches that avoid reads during a turn

Project statement: “A normal agent run makes no storage reads” (`CHANGELOG.md:256`). Mechanisms:

- `CachedStorage` wraps the Storage for a writable Session (`session.ts:300-307`): conversations LRU 4096, live tasks
  kept until terminal, ended awaited tasks, tasks LRU 256, written submissions LRU 256; write-through on publication,
  versioned in-flight reads (`src/session/cached-storage.ts:35-67`, `70-110`).
- `ConversationTails`: newest entry ID per conversation (4096) and newest head marker (256), updated from published
  writes (`src/session/conversation-tails.ts:1-30`, `50-96`; wired at `session.ts:309-320`, `383-409`).
- The Session keeps documents in memory with trackers/pins; the task-document index tracks task-scoped documents;
  the scheduler keeps the running conversation's context range (`CHANGELOG.md:256`; `session.ts:1163-1205`).
- Reads that do happen (cold conversation, task, document, entries) are ordinary SQLite reads; document reads use the
  base+tail indexed query (`storage.ts:660-695`).

### 3.7 Document revision writes in a turn

- Each changed document produces one revision row per storing commit, not one row per field: `#addDocument` pushes
  `(document_id, seq, kind, version, content)` (`commit.ts:397-410`), inserted in one multi-row statement per call
  (`commit.ts:470-475`).
- `pi.live` streamed partials are deltas; the answer/handover/settle commits write a base when idle
  (`live.ts:222-230`). Test: “stores partials as deltas and a complete base once nothing is in flight”
  (`test/harness-generation.test.ts:118-142`).
- For `history: "latest"`, a base deletes earlier revisions for that document in the same call
  (`commit.ts:401-417`, `465-469`); rewindable documents retain them.

## 4. SQLite pragmas, transactions, and statement shape

### 4.1 Connection setup (Node adapter)

`openNodeSqliteDatabase()` (`packages/chord/src/sqlite/node.ts:207-232`):

```text
PRAGMA journal_mode = WAL
PRAGMA synchronous = NORMAL
PRAGMA wal_autocheckpoint = 1000      -- DEFAULT_WAL_AUTO_CHECKPOINT_PAGES, configurable; 0 disables
busy timeout = 5000 ms                -- adapter default, passed to DatabaseSync
```

- Read-write opens create the parent directory and take the write lock immediately with `BEGIN IMMEDIATE`; read-only
  opens use `BEGIN` (deferred) and one snapshot (`node.ts:20-24`, `156-187`).
- Close runs `PRAGMA wal_checkpoint(TRUNCATE)` then closes (`node.ts:189-200`).
- One connection, a serial operation queue, and a 256-entry prepared-statement cache shared by transaction handles
  (`node.ts:30-80`, `123-139`).
- `README.md:1029` states the durability consequence: commits survive process crashes; the newest may be lost on power
  or host failure (WAL + NORMAL).

### 4.2 `SqliteStorage.commit`

`SqliteStorage.commit` (`src/storage/sqlite/storage.ts:152-196`):

1. one `db.transaction(...)` → `BEGIN IMMEDIATE` … `COMMIT`/`ROLLBACK`;
2. read `durable_metadata` once (`next_id`, `next_seq`);
3. `CommitState.read(transaction, tables, batches)` reads check state for all batches up front (IDs, document rows,
   addresses, versions) using `json_each(?)` array parameters (`commit.ts:170-320`);
4. each batch: Durable's checks in memory, assign next seq, stage rows;
5. `PendingWrites.flush` writes accepted rows **per table** in a few multi-row statements: `record_ids`,
   `conversations`, `entries`, `tasks` upsert, `submissions` upsert, `documents` upsert, revision delete + insert
   (`commit.ts:419-484`; statement builder `statements.ts:25-108`);
6. update `durable_metadata` once;
7. after `COMMIT`, call `receive(index, seq)` per accepted batch.

No savepoints (Durable Objects do not allow them); a refused batch ends the loop but the transaction commits the
prefix (`storage.ts:152-160`). A database error rejects the call and rolls back the whole transaction. Document reads
that need record+revisions at one state use a separate transaction (`storage.ts:587-591`).

### 4.3 Write amplification per batch

Each logical commit generally costs:

- one row per changed entry/submission/conversation/task;
- one document row for create/retire/update;
- one revision row per changed document;
- new `record_ids` rows for IDs it mints;
- one shared `durable_metadata` UPDATE per `Storage.commit` call (not per batch).

Rows are JSON records (whole record rewritten on task/submission update), so live task transitions replace the whole
JSON cell. There is no delta for table records (documents do have deltas).

## 5. JSONL backend (alternative layout)

Files (portable implementation, `src/storage/jsonl/storage.ts`, spec `docs/spec.md:7060-7105`):

```text
main.jsonl        table writes, document records/retirements, and one marker per logical commit
doc-<id>.jsonl    one document incarnation's content records
task-<id>.jsonl   live task replacements
*.reclaim         temporary replacement during reclamation
```

- `FORMAT_VERSION = 1`; marker shape `{format, type:"commit", seq, writes}`, sidecar shape
  `{format, type:"record", seq, ordinal, payload}` (`storage.ts:31-62`).
- `commit(batches, …)` appends every batch's sidecar records first, then **all** markers of the call in one
  `main.jsonl` write (`storage.ts:335-424`). Sidecars are per document/task, so writes scatter across small files
  instead of one DB.
- `fsync: true` flushes each affected sidecar and the directory before the main marker; default `fsync: false` gives
  process-crash consistency only (`storage.ts:84-96`, `393-425`; spec 7078-7105).
- Recovery truncates torn final lines, ignores/removes unconfirmed sidecar tails, applies confirmed records, and
  poisons the storage on uncertain append failure (`storage.ts:336-390`; spec 7106-7132). A read-only open writes
  nothing and its `commit()` rejects (`storage.ts:84-96`, `347`).
- It keeps the whole history in a `MemoryStorage` too, so memory grows with history (`README.md:1030`).
- Reclamation rewrites/removes sidecars only after the commit that makes them unnecessary; `main.jsonl` is not
  compacted (`storage.ts:387`, spec 7127-7132).
- No schema migration: format mismatch is corruption.

For rustX's “one SQLite per conversation + strict version refusal” baseline, JSONL is the closest alternative to
per-session files: one directory per Harness, many files per session, no schema version table, but a strict format
version check and in-memory history cost.

## 6. Evidence for the counts (and what I did not check)

- Simple turn = 4 batches: each row in §3.3 is a distinct `runtime.commit`/`Session.commit` with non-empty writes:
  submission (`submissions.ts:66-73`, `311-317`), reservation (`scheduler.ts:1982-2044`), preparation
  (`generation.ts:270-287`), answer (`generation.ts:959-966`, `984-1010`). The request/partial commit is explicitly
  deferred (`generation.ts:296-307`) and `holdable()` refuses non-document/table writes
  (`transaction.ts:845-865`), so it is not a Storage batch unless a window/timer intervenes.
- One-tool turn = 11 batches: §3.4; 12 is the project's measured figure (`CHANGELOG.md:257`,
  `docs/group-commit.md:9-11`) and the 5 `pi.live` publications are asserted in
  `test/harness-live-deltas.test.ts:131-166`. The 12th batch in that measurement is not identified in the docs; the
  most likely candidates are the conversation-creation commit or one progress-timer store.
- I did not run the durable tests/benchmarks (`node_modules` is absent; installing would mutate the checkout). I did
  not inspect a live SQLite file's `-wal`/`-shm` behavior or measure actual statement counts with `EXPLAIN`; the
  statement shape is from `commit.ts`/`statements.ts`.
- I did not evaluate rustX itself or its current schema-version code; this report only establishes pi durable's facts
  for the comparison.
- IndexedDB/Memory backends are mentioned only where they clarify the contract; they do not have SQLite layout or
  schema migrations.

## 7. Implications for the rustX restructure (facts only, no recommendation)

- pi durable already has the “one database per Harness, all conversations inside” shape. Its per-conversation cost is
  rows, not files; fork/subagent history is pointer-shared.
- Its “schema version” is a monotonic forward-migration counter with a newer-version refusal, not strict equality. To
  remove version checks entirely, one would drop `durable_schema` and the `applySqliteMigrations` call; the cost is
  losing upgrade handling for old files (v1 tasks table lacks `sleeping`, v3 changes indexed string encoding).
- Its write reduction comes from (a) deferred document-only progress commits held in memory, (b) folding held changes
  into the next `pi.live`-touching commit, (c) one 1 s timer storing all held documents in one batch, (d) group commit
  batching several logical commits into one `Storage.commit` call/transaction, and (e) caches eliminating per-turn
  reads. The number of logical commits/seqs is not reduced by group commit.
- The large per-turn write cost that remains is table-record JSON churn: each task checkpoint (`pending`→`running`→
  `request`→`execute`→terminal) rewrites the task's full record, and each entry/submission is a full JSON row. Document
  streaming is delta-encoded, but `pi.live` writes a base at every idle/handover boundary.
