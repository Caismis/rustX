# rustX Session store: one SQLite file per Session, generic records (candidate 2)

Runner 2 of 2. Grounding: `/tmp/store-domain-map.md`, `/tmp/store-research-rustx.md`, `/tmp/store-research-pi.md`, pi
`packages/durable/src/{storage/sqlite,session,harness}`, `apps/p2/src/runtime/host-dirs.ts`. rustX citations are HEAD
`947dea653` unless marked otherwise.

Thesis in one paragraph: each Conversation has exactly one writer process, so the design gives each Conversation its own
in-memory sequence and keeps no global counter row. All writes are typed `Transition`s, planned as pure functions over
in-memory Conversation state, and stored by one group-commit writer thread per (process, Session file). Commit count
comes down by deferring facts whose loss leaves a crash state that already exists today, and by fusing each external
effect's prerequisite facts into one commit: 2 commits for a text turn and 4 for a one-tool turn (pi: 4 / 11). Landing
order is shrink, then fuse, then reshape, then relocate.

## Problem

Today every Conversation, fork node and child agent has its own SQLite file
(`sessions/<sid>/conversations/<cid>/conversation.sqlite`, `src/local_runtime/session/creation.rs:412-421`,
`src/runtime/subagent.rs:58-69`) with 72 tables, 29 of them derived indexes (`/tmp/store-domain-map.md` §2). A fork
copies history eagerly through read cut, id remap, artifact byte copy and one seed transaction
(`src/local_runtime/session/lineage.rs:143-300`, `crates/rustx-durable/src/sqlite/canonical.rs:375-610`). A warmed
turn costs 7/13 commits in the store fixture (`sqlite/turn_write_work_tests.rs:112-140`) and 5+P / 11+P on the
production path, plus TEMP readiness commits (`/tmp/store-research-rustx.md` §3.2). The public surface is 283 trait
methods referenced 1,256 times from `src/` (`/tmp/store-domain-map.md` §3).

Constraints the shape must honor:

- One file per Session: `sessions/<sid>/store.sqlite`, the layout p2 uses (`apps/p2/src/runtime/host-dirs.ts:1-38`).
- Child agents run in separate OS processes (`src/runtime/subagent/process.rs:864-920`, `--subagent-child`) and today
  write their own Conversation. So one file has writers in several processes.
- Wire contracts stay: `RuntimeEventEnvelope.sequence` is "monotonic within the conversation"
  (`crates/rustx-types/src/events/types.rs:211-213`), `read_events(after_sequence, limit)`
  (`store/journal.rs:128-132`), App Server input acceptance replies after the accept commit
  (`src/app_server/command.rs:366-380`).
- No version stored or checked. No migration; existing runtime roots are reset (`src/local_runtime/session.rs:86-105`
  already documents reset).
- rusqlite 0.40 is the only SQLite dependency (`crates/rustx-durable/Cargo.toml:18`); `imbl` and `parking_lot` are
  already workspace dependencies.

The non-obvious part is where the commit reduction comes from. pi gets 4/11 from deferred documents plus group commit,
but it still stores one commit per scheduler phase (`/tmp/store-research-pi.md` §3.3-3.4). rustX's phases are
transitions inside one Agent Loop that already knows the next transition. This design fuses adjacent transitions whose
intermediate state has no distinct crash recovery, and keeps a commit only where an external effect needs a durable
fact first: acknowledging input, sending a tool's side effect, and finishing a turn.

## Usage (caller's view)

README excerpt for `rustx-durable`:

```text
A Session is one SQLite file, sessions/<sid>/store.sqlite. Open it once per process with SessionStore::open.

Writing: take a ConversationLease (an flock owned by the product root), then store.conversation(lease)
returns the ConversationWriter. All writes to that Conversation go through writer.commit(transition).
A transition describes what happened ("the model turn settled with this assistant message"); the store
plans the rows, assigns sequences and positions, and returns a Receipt once the rows are durable.
Streaming partials go through writer.hold(delta): visible to watchers at once, stored with the next
commit or within PERSIST_WITHIN.

Reading: store.reader() returns a SessionReader over read-only connections. It reads any Conversation in
the file, including forks (parent history is read through the parent pointer) and children.

Creating: a fork or a child is a row in `conversations`; fork history is never copied.
```

Call site 1, model turn settlement (`src/agent/execution/model_settlement.rs`, replacing
`self.store.settle_model_turn(ModelTurnSettlement{..})` at `:77-89`):

```rust
let receipt = self.conversation.commit(SettleModelTurn {
    attempt: &self.request.attempt_id,
    request: &self.request.request_id,
    completion,                         // provider usage, finish reason
    assistant: prepared.message(),
    // Tools that start now (auto-approved, no pre-tool hook) get ToolExecutionStarted in this commit.
    start_tools: &ready_tools,
    // No tools: the attempt ends here; any queued steering input is adopted in the same commit.
    end: (!has_tools).then_some(TurnEnd { finish_reason, adopt_queued: steering }),
})?;
self.publish(receipt);                  // watchers see it only after durability
```

Call site 2, fork a tree node (`src/local_runtime/session/lineage.rs:206-300`, replacing read cut + remap + seed):

```rust
let reader = store.reader();
let through = reader.fork_point(&source, message_id, side)?;   // inclusive message Position
let node = store.create_conversation(NewConversation::Fork {
    id: ConversationId::new_v7(&identities),
    parent: source.clone(),
    through,
    node: NodeRecord { node_id, label, created_at },
})?;                                                             // one INSERT, O(1)
```

Call site 3, child agent (parent `src/runtime/subagent.rs`, child `src/local_runtime/composition/subagent_child.rs:641-666`):

```rust
// Parent process: one commit writes the ownership fact, the subagent task, the authority
// document and the child's conversations row (owner = parent conversation + task).
let admitted = parent.commit(AdmitSubagent { agent_id, authority, child: child_id.clone(), spec })?;

// Child process (--subagent-child): same file, its own writer thread, only its own Conversation.
let store = SessionStore::open(&SessionDir::new(&product, &session_id)?)?;
let lease = product.lease_conversation(&session_id, &child_id)?;      // exclusive flock
let child = store.conversation(lease)?;   // refuses if the parent never committed the row
```

## Shape

### Load-bearing decisions

1. **No global counter.** Each Conversation has exactly one writer process at a time (a `ConversationLease`, an flock;
   see the ownership section). That writer allocates the Conversation's `Position`s from memory, starting at
   `MAX(position)+1` read once at lease time. The file has no `durable_metadata`/`record_ids` row and no `next_seq`, so
   two processes writing different Conversations never touch the same row. pi needs `next_id`/`next_seq`
   (`storage/sqlite/storage.ts:170-192`) because any Harness job can write any Conversation; rustX's Agent Loop already
   gives each Conversation one owner (`/tmp/store-domain-map.md` §4), so the global counter would be a hot row with no
   job to do. This differs from pi on purpose.
2. **The Journal is the entry spine.** `entries` holds exactly the Event Journal, keyed `(conversation_id, position)`,
   and `RuntimeEventEnvelope.sequence` is the position, so the wire sequence stays gap-free. Context-bearing events
   carry their bodies: `InboundTurnAdopted` holds the adopted user messages (it already lists them,
   `rustx-types/src/events/types.rs:478`), `AssistantMessageCommitted`/`ToolMessageCommitted` hold the message,
   `CompactionCompleted` holds the summary and the new head, and `ModelRequestStarted` holds the system prompt and tool
   catalog when they changed since the previous request. Each message is stored once, instead of as a ledger row plus an
   event row plus transcript/observation rows. `Position` replaces five counters in
   `rustx_store` (`next_inbound_sequence`, `next_event_sequence`, `next_transcript_position`, `surface_revision`,
   `logical_step_sequence`, `/tmp/store-domain-map.md` §1.1). Per principle-single-source-of-truth.
3. **Pointer forks with continuing positions.** A fork row stores `parent_id` and `parent_through` (an inclusive
   position). The fork's own positions start at `parent_through + 1`, so a Conversation's history is one ascending
   position sequence across the chain, read with one recursive query. Message ids keep the existing
   `<conversation>-message-<n>` form (`lineage_remap.rs:27-37`). Inherited messages keep their origin id, new ones use the
   fork's id with `n` continuing the parent's ordinal at `through`, so ids stay unique and remapping disappears.
4. **Transitions are typed, planning is pure, storage is a row list.** A caller names what happened (`SettleModelTurn`).
   `Transition::plan(self, &ConversationState) -> Plan` is a pure function. It returns rows, the in-memory state
   delta, and the receipt. It is the only place that knows which facts go together, so the "reference event must not
   split from its authority" rule (`store/journal.rs:44-50`) holds because no API exists to split them, not because a
   runtime check refuses it. Per principle-encode-lessons-in-structure and principle-boundary-discipline.
5. **Admit optimistically, publish on durability.** The planned state delta is applied to the writer's *admitted*
   state under the Conversation mutex, which is then released. The caller blocks until the writer thread reports the
   batch durable, then the delta is published to watchers. A storage error poisons the Session store, as in pi
   (`docs/group-commit.md` §2 "Storage failure is fatal"). So later commits never build on rows that did not land.
   Releasing the mutex before durability lets parallel tool completions of one Conversation join one group commit.
6. **Held state is document state.** Stream partials, the in-flight `ModelRequestStarted` and tool progress are
   `hold()`s. They are visible to watchers at once, written with the next `commit` of that Conversation, or written by
   the writer thread's timer after `PERSIST_WITHIN` (1 s, pi's `persistWithinMs`, `harness/agent.ts:37-41`). The existing
   coalescer keeps its 100 ms cadence (`crates/rustx-publication/src/coalescer.rs:33-41`). Its flush becomes a `hold()`,
   not a transaction.
7. **No derived tables.** Everything marked **[D]** in `/tmp/store-domain-map.md` §2 is computed on read from decoded
   entries. The writer keeps the current context (`imbl::Vector<Arc<Entry>>` from the latest head) in memory, so the hot
   path makes no reads. That matches pi's "a normal agent run makes no storage reads" (`CHANGELOG.md:256`).

### Module map (`crates/rustx-durable/src`, replacing `sqlite/*`, `store/*`, `observation/*`, `read_layout/*`)

| File | Owns | Visibility |
|---|---|---|
| `lib.rs` | re-exports `SessionStore`, `SessionDir`, `ConversationWriter`, `SessionReader`, transitions, records | pub |
| `session.rs` | open file, conversation lifecycle (create/fork/child/retire), lease binding | pub types, private fields |
| `conversation.rs` | `ConversationWriter`, `ConversationState`, `commit`, `hold` | pub |
| `transition/*.rs` | one file per domain (`turn.rs`, `inbound.rs`, `tool.rs`, `subagent.rs`, `compaction.rs`, `schedule.rs`, `hook.rs`, `workflow.rs`, `auxiliary.rs`); sealed `Transition` impls | pub structs, private `plan` |
| `records.rs` | `Entry`, `EntryBody`, `DocumentKind` impls, `TaskKind` | pub |
| `reader.rs` | `SessionReader`: chain history, events, documents, tasks, fork point | pub |
| `view.rs` | pure functions over `&[Arc<Entry>]` that replace `ObservationStore` (turns, windows, transcript pages) | pub |
| `writer.rs` | writer thread, group commit, held-flush timer | private |
| `sql.rs` | DDL, connection setup, `Row` to SQL | private |
| `artifacts.rs` | `ArtifactStore`, rooted at `sessions/<sid>/files/<cid>/` | pub |

A write goes `caller -> conversation.rs -> transition/<domain>.rs (pure) -> writer.rs/sql.rs`. A read goes
`caller -> reader.rs -> sql.rs`, or `view.rs` over in-memory entries. Each trace crosses three files at most.

### Type sketch

```rust
// ---------- session.rs ----------
/// `sessions/<sid>/` confined under the product root. The only path math for a Session.
pub struct SessionDir { root: PathBuf, id: SessionId }
impl SessionDir {
    pub fn new(product: &ProductRoot, id: &SessionId) -> io::Result<Self> { todo!() }
    pub fn store_path(&self) -> PathBuf { self.root.join("store.sqlite") }
    pub fn files(&self, c: &ConversationId) -> PathBuf { self.root.join("files").join(c.as_str()) }
    fn lease_path(&self, c: &ConversationId) -> PathBuf { self.root.join("leases").join(c.as_str()) }
}

/// One open Session file in this process: one writer thread, a small read-connection pool.
/// Cheap to clone. At most one per (process, file): `open` is memoized by the product controller.
#[derive(Clone)]
pub struct SessionStore { inner: Arc<SessionInner> }

impl SessionStore {
    /// Creates the file and tables if absent (`CREATE TABLE IF NOT EXISTS`). No version row is read or written.
    pub fn open(dir: &SessionDir) -> Result<Self, StoreError> { todo!() }
    pub fn reader(&self) -> SessionReader { todo!() }

    /// Binds the exclusive lease to the Conversation's writer. Loads `ConversationState`:
    /// next position, context from the latest head through the parent chain, open attempt from
    /// own events after the latest attempt terminal, queued submissions, live document.
    /// Refuses a Conversation with no row, or a retired one.
    pub fn conversation(&self, lease: ConversationLease) -> Result<ConversationWriter, StoreError> { todo!() }

    /// One transaction: the conversations row, plus `ForkPolicy::Copy` documents copied from
    /// the parent at `through`. Idempotent: same id + same spec returns the existing row.
    pub fn create_conversation(&self, spec: NewConversation) -> Result<ConversationRecord, StoreError> { todo!() }

    /// Marks retired. Rows stay while any fork or child points at them (tombstone).
    pub fn retire_conversation(&self, c: &ConversationId, lease: &ConversationLease) -> Result<(), StoreError> { todo!() }
}

pub enum NewConversation {
    Root  { id: ConversationId, node: NodeRecord },
    Fork  { id: ConversationId, parent: ConversationId, through: Position, node: NodeRecord },
    // Children are created by the parent's `AdmitSubagent` transition, never directly.
}

/// Exclusive flock on `sessions/<sid>/leases/<cid>`. Owned by the product root layer
/// (`src/runtime/local_storage.rs`), consumed by `SessionStore::conversation`.
pub struct ConversationLease { conversation: ConversationId, _lock: Flock<File> }

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Position(NonZeroU64);

pub struct ConversationRecord {
    pub id: ConversationId,
    pub origin: Origin,
    pub node: NodeRecord,            // label, created_at; replaces catalog `SessionNode`
    pub retired: bool,
}
pub enum Origin {
    Root,
    Fork  { parent: ConversationId, through: Position },
    Child { owner: ConversationId, agent: AgentId },
}

// ---------- conversation.rs ----------
pub struct ConversationWriter {
    id: ConversationId,
    store: SessionStore,
    state: parking_lot::Mutex<Admitted>, // admitted state, held items, poison flag
    published: watch::Sender<Arc<ConversationState>>,
    _lease: ConversationLease,
}

impl ConversationWriter {
    /// Plans `t` against the admitted state, admits it, folds held items this commit covers,
    /// enqueues the batch, then blocks (yielding Tokio workers via `blocking_wait`) until durable.
    /// Publishes the state delta before returning. `Refusal` means nothing was admitted.
    pub fn commit<T: Transition>(&self, t: T) -> Result<T::Receipt, CommitError> { todo!() }

    /// In-memory only until the next commit or `PERSIST_WITHIN`. Never blocks on storage.
    pub fn hold(&self, h: Held) { todo!() }

    /// Published state: context, open attempt, queued inbound, live document.
    pub fn state(&self) -> Arc<ConversationState> { todo!() }
    pub fn watch(&self) -> watch::Receiver<Arc<ConversationState>> { todo!() }
}

pub enum Held {
    RequestStarted(ModelRequestStart),        // becomes the ModelRequestStarted entry when stored
    Partial { request: RequestId, frames: Vec<PublicationFrame> },  // live document append
    ToolProgress { call: ToolCallId, progress: ToolProgress },      // ToolExecutionProgress entry when stored
}

/// Immutable snapshot. Planners read it; `view.rs` renders it.
pub struct ConversationState {
    pub next: Position,
    pub context: imbl::Vector<Arc<Entry>>,     // from latest head, chain-resolved
    pub attempt: Option<OpenAttempt>,          // attempt, turn, started tools
    pub queued: imbl::Vector<Arc<Submission>>,
    pub live: Option<Arc<LiveDocument>>,
    pub contribution_heads: imbl::HashMap<(ProducerId, SemanticKey), Position>, // stored as the Contributions document
}

// ---------- transition/mod.rs ----------
mod sealed { pub trait Sealed {} }
pub trait Transition: sealed::Sealed {
    type Receipt;
    #[doc(hidden)]
    fn plan(self, state: &ConversationState, held: &HeldItems, now: Timestamp)
        -> Result<Plan<Self::Receipt>, Refusal>;
}
#[doc(hidden)]
pub struct Plan<R> {
    rows: Vec<Row>,                 // private enum: Entry, Submission, Task, Document, DocumentRevision
    delta: StateDelta,              // applied to admitted state at admission
    consumes_held: HeldMask,        // which held items this batch stores
    receipt: R,
}
```

The transition set is closed and mirrors today's combined linearization points:

```rust
// transition/inbound.rs
pub struct AcceptInput<'a> { pub correlation: Option<&'a str>, pub message: UserMessage, pub human: bool }
pub enum Accepted { Started { attempt: AttemptId, at: Position }, Queued { sequence: u64 }, Duplicate { sequence: u64 } }
pub struct EditQueued { .. }   pub struct RemoveQueued { .. }

// transition/turn.rs
pub struct SettleModelTurn<'a> {
    pub attempt: &'a AttemptId,
    pub request: &'a RequestId,
    pub completion: ProviderCompletion,
    pub assistant: &'a AssistantMessage,
    pub start_tools: &'a [ToolCallId],      // tools that start now: no approval, no blocking hook
    pub hooks: HookSettlement,              // pre-tool / stop hook state from today's ModelTurnSettlement
    pub end: Option<TurnEnd>,               // Some = no tools: TurnCompleted + AttemptCompleted
}
pub struct TurnEnd { pub finish_reason: FinishReason, pub adopt_queued: bool }
pub struct EndAttempt { pub attempt: AttemptId, pub how: AttemptTerminal }   // cancelled, timed out, failed, limit

// transition/tool.rs
pub struct StartTools<'a> { pub calls: &'a [ToolCallId] }                     // after approval
pub struct CompleteTool<'a> { pub call: &'a ToolCallId, pub result: ToolResult,
                              pub next_turn: bool }                          // true when it is the round's last

// transition/subagent.rs
pub struct AdmitSubagent { pub agent: AgentId, pub authority: PrivateAgentAuthority,
                           pub child: ConversationId, pub spec: SubagentSpecRecord }
pub struct SettleSubagent { .. }   // terminal published / proven / settled, one struct per today's fact pair

// transition/compaction.rs: AdmitCompaction, AcceptChunk, CompleteCompaction (writes the head entry)
// transition/schedule.rs, hook.rs, workflow.rs, auxiliary.rs: one struct per existing combined method
/// Facts with no combined authority. Construction refuses variants owned by another transition.
pub struct AppendEvent(StandaloneEvent);
pub struct StandaloneEvent(RuntimeEvent);
impl TryFrom<RuntimeEvent> for StandaloneEvent { type Error = OwnedElsewhere; fn try_from(e: RuntimeEvent) -> Result<Self, OwnedElsewhere> { todo!() } }
```

Records and reader:

```rust
// records.rs
pub struct Entry { pub conversation: ConversationId, pub position: Position, pub at: Timestamp, pub body: EntryBody }
/// One Journal fact. Context-bearing variants carry their message bodies (see decision 2).
/// The envelope's `schema_version` is a wire constant filled on read, never stored.
pub struct EntryBody(StoredEvent);
pub enum ContextRole { None, Messages, SystemChange, Head(Position) }   // drives the `context` column
impl EntryBody { pub fn context(&self) -> ContextRole { todo!() } pub fn envelope(&self, e: &Entry) -> RuntimeEventEnvelope { todo!() } }
pub trait DocumentKind: sealed::Sealed {
    const KIND: &'static str;
    const HISTORY: History;          // Latest | Rewindable
    const FORK: ForkPolicy;          // Copy | Fresh
    type Value: Serialize + DeserializeOwned;
}
// Goal(Latest, Copy), Title(Latest, Copy), Live(Latest, Fresh), Stats(Latest, Fresh),
// Authority(Latest, Fresh, key=AgentId), Schedule(Latest, Fresh, key=ordinal),
// WorkflowDefinition(Rewindable, Copy, key=digest), SessionMeta(Latest, session scope)

// reader.rs
pub struct SessionReader { pool: ReadPool }
impl SessionReader {
    pub fn conversations(&self) -> Result<Vec<ConversationRecord>, StoreError> { todo!() }
    /// Messages, system and compaction entries visible in `c`, walking the parent chain.
    pub fn history(&self, c: &ConversationId, range: PositionRange) -> Result<Vec<Arc<Entry>>, StoreError> { todo!() }
    /// Context from the latest head (what the next request sees).
    pub fn context(&self, c: &ConversationId) -> Result<Vec<Arc<Entry>>, StoreError> { todo!() }
    /// Own journal only (a fork starts a fresh execution epoch).
    pub fn events(&self, c: &ConversationId, after: Option<Position>, limit: usize) -> Result<EventPage, StoreError> { todo!() }
    pub fn document<D: DocumentKind>(&self, scope: Scope, key: &str) -> Result<Option<D::Value>, StoreError> { todo!() }
    /// Resolves a message id (decoded to its origin key), checks it is visible in `c`, applies the side.
    pub fn fork_point(&self, c: &ConversationId, m: &MessageId, side: LineageSide) -> Result<Position, StoreError> { todo!() }
    /// The request as sent, rebuilt: the newest system change at or before it, the context at its
    /// position, and its ModelRequestStarted record (model, configuration).
    pub fn request(&self, c: &ConversationId, r: &RequestId) -> Result<ReconstructedRequest, StoreError> { todo!() }
    pub fn tasks(&self, filter: TaskFilter) -> Result<Vec<TaskRecord>, StoreError> { todo!() }
}
```

**Interface depth.** The public write surface is `commit`, `hold`, `state` and `watch`, plus about 30 transition
structs that carry data and no methods. That surface replaces 283 trait methods. It hides row planning, position
allocation, held folding, group commit, busy waits and fork-chain resolution. Callers still see domain types only:
no SQL, `Row` or connection type is public (per design-red-flags "Information leakage"). The cost is that the
transitions are big structs. They mirror today's combined methods because those methods are the real atomicity
boundaries.

**Validation.** It happens at three boundaries: `TryFrom<RuntimeEvent>` for `StandaloneEvent`, `Transition::plan`
(state-dependent rules such as "a tool completion needs a started call"), and row decode on read. A decode failure is
`StoreError::Corrupt`, not a version error. Inside the boundary, types are trusted.

**Idempotence.** `AcceptInput` with a known correlation returns `Duplicate`, so retries are exact. `create_conversation`
is idempotent by id. `CompleteTool` for an already-completed call is refused with `Refusal::AlreadySettled`, and the
caller treats that refusal as success. Crash halfway: one transaction per batch, so no partial rows.

### DDL (`sql.rs`; executed on every open, no version row)

```sql
PRAGMA journal_mode = WAL;            -- refuse to proceed unless it returns 'wal'
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
-- default page_size (4096); wal_autocheckpoint default 1000; existing yielding busy handler (sqlite.rs:614-690)

CREATE TABLE IF NOT EXISTS conversations (
  id             TEXT PRIMARY KEY,
  parent_id      TEXT REFERENCES conversations(id),
  parent_through INTEGER,
  owner_id       TEXT REFERENCES conversations(id),
  owner_agent    TEXT,
  created_at     INTEGER NOT NULL,
  retired_at     INTEGER,
  record         TEXT NOT NULL CHECK (json_valid(record)),   -- NodeRecord
  CHECK ((parent_id IS NULL) = (parent_through IS NULL)),
  CHECK ((owner_id IS NULL) = (owner_agent IS NULL)),
  CHECK (parent_id IS NULL OR owner_id IS NULL)
) STRICT;
CREATE INDEX IF NOT EXISTS conversations_by_parent ON conversations(parent_id) WHERE parent_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS conversations_by_owner  ON conversations(owner_id)  WHERE owner_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS entries (
  conversation_id TEXT    NOT NULL REFERENCES conversations(id),
  position        INTEGER NOT NULL CHECK (position > 0),
  context         INTEGER NOT NULL CHECK (context IN (0, 1, 2, 3)), -- none, messages, system change, head
  kind            TEXT    NOT NULL,                                  -- RuntimeEvent variant
  head            INTEGER,                                           -- CompactionCompleted only
  at              INTEGER NOT NULL,
  record          TEXT    NOT NULL CHECK (json_valid(record)),
  PRIMARY KEY (conversation_id, position),
  CHECK ((context = 3) = (head IS NOT NULL))
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS entries_context ON entries(conversation_id, position) WHERE context <> 0;
CREATE INDEX IF NOT EXISTS entries_heads   ON entries(conversation_id, position) WHERE context = 3;

CREATE TABLE IF NOT EXISTS submissions (       -- pending inbound, schedule commands, hook submissions
  conversation_id TEXT    NOT NULL REFERENCES conversations(id),
  id              INTEGER NOT NULL,            -- inbound sequence (wire value)
  channel         TEXT    NOT NULL,            -- 'inbound' | 'schedule' | 'hook'
  correlation     TEXT,
  status          TEXT    NOT NULL CHECK (status IN ('queued', 'adopted', 'removed', 'done')),
  record          TEXT    NOT NULL CHECK (json_valid(record)),
  PRIMARY KEY (conversation_id, id)
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX IF NOT EXISTS submissions_by_correlation
  ON submissions(conversation_id, channel, correlation) WHERE correlation IS NOT NULL;
CREATE INDEX IF NOT EXISTS submissions_queued ON submissions(conversation_id, id) WHERE status = 'queued';

CREATE TABLE IF NOT EXISTS tasks (             -- in-place state machines with no journal form
  conversation_id TEXT NOT NULL REFERENCES conversations(id),
  id              TEXT NOT NULL,
  kind            TEXT NOT NULL,               -- 'hook_run' | 'hook_occurrence' | 'scheduled_start'
  status          TEXT NOT NULL CHECK (status IN ('pending', 'running', 'waiting', 'terminal')),
  due_at          INTEGER,
  record          TEXT NOT NULL CHECK (json_valid(record)),
  PRIMARY KEY (conversation_id, id)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS tasks_open ON tasks(status, due_at) WHERE status <> 'terminal';

CREATE TABLE IF NOT EXISTS documents (
  scope    TEXT    NOT NULL,                   -- '' = Session, else conversation id
  kind     TEXT    NOT NULL,
  key      TEXT    NOT NULL DEFAULT '',
  revision INTEGER NOT NULL,                   -- newest stored revision (a counter, not a format version)
  retired  INTEGER NOT NULL DEFAULT 0 CHECK (retired IN (0, 1)),
  PRIMARY KEY (scope, kind, key)
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS document_revisions (
  scope    TEXT    NOT NULL,
  kind     TEXT    NOT NULL,
  key      TEXT    NOT NULL,
  revision INTEGER NOT NULL,
  form     TEXT    NOT NULL CHECK (form IN ('base', 'append')),  -- append: text suffixes per block (live)
  position INTEGER,                                              -- owning conversation position when stored
  content  TEXT    NOT NULL CHECK (json_valid(content)),
  PRIMARY KEY (scope, kind, key, revision)
) STRICT, WITHOUT ROWID;
```

Latest-history documents delete earlier revisions when a base is stored (pi `commit.ts:401-417`). Rewindable documents
keep them, and `position` lets a fork copy "as of `through`". Fork history read (`reader.history`):

```sql
WITH RECURSIVE chain(id, upto) AS (
  SELECT :c, 9223372036854775807
  UNION ALL
  SELECT p.parent_id, MIN(chain.upto, p.parent_through)
  FROM conversations p JOIN chain ON p.id = chain.id
  WHERE p.parent_id IS NOT NULL)
SELECT e.conversation_id, e.position, e.context, e.kind, e.at, e.record
FROM chain JOIN entries e
  ON e.conversation_id = chain.id AND e.position <= chain.upto AND e.context <> 0
WHERE e.position BETWEEN :from AND :to
ORDER BY e.position;
```

Segments cannot overlap: a fork's own positions are all greater than `parent_through`, and the parent contributes only
positions up to it.

**Count: 6 tables, 8 secondary indexes.** Today the
file has 72 tables and 99 indexes (`/tmp/store-research-rustx.md` §2.1). A context-bearing entry updates the PK plus
`entries_context`; any other event updates the PK only. Today a text turn adds 58 index entries to `events` alone
(`turn_write_work_tests.rs:112-140`); here a text turn adds about 10 index entries in total.

## Per-turn commit trace

Unit: one logical commit is one `ConversationWriter::commit` that stores rows. It is one SAVEPOINT inside a group
transaction (next section). A `hold` stores nothing. Rows are written into `entries` (E), `submissions` (S), `documents`
plus `document_revisions` (D) and `tasks` (T). The baseline is a warmed, idle Conversation with auto-approved tools and
no hooks, the same scenario as `turn_write_work_tests.rs`.

Why merging is safe: a commit is needed only before an effect that must not repeat or be lost silently. The effects are
acknowledging input to a client, running a tool, and ending the turn. Every other fact either rides with the next of
these or is lost on crash, leaving a state that recovery already handles today.

### Text turn: 2 commits (pi 4; rustX fixture 7, production 5 + P + readiness)

| # | Transition | Rows | Today's commits it replaces |
|---|---|---|---|
| 1 | `AcceptInput` on an idle Conversation | S `submissions` (status `adopted`, correlation); E `InboundTurnAdopted` with the user message; E `AttemptStarted`; E `TurnStarted` | accept (`sqlite/inbox.rs:201-219`), adopt (`inbox.rs:435-465`), attempt+turn (`sqlite/attempt_start.rs:12-71`) |
| — | `hold(RequestStarted)` | none (held: system change, model, configuration) | request start (`sqlite/request.rs:85-200`) |
| — | `hold(Partial)` every 100 ms | none (live document appends) | `stage_publication_frames` flushes (`sqlite/publication.rs:96-140`) |
| 2 | `SettleModelTurn { end: Some(..) }` | E `ModelRequestStarted` (from held); E `ModelRequestCompleted`; E `AssistantMessageCommitted` with the message; E `TurnCompleted`; E `AttemptCompleted`; D `Live` retired; D `Stats` base | settlement (`sqlite/final_settlement.rs:413-644`) |

Across both commits that is 8 entry rows, 1 submission row, 2 document rows and 1 revision row. The readiness TEMP commits
(`sqlite/observation/store.rs:1514-1708`) and the per-prompt `catalog.json` rewrite (`session/metadata.rs:93-117`) do
not exist. A stream longer than `PERSIST_WITHIN` (1 s) adds one stored batch per elapsed second, holding all held
items of that Conversation, as pi does (`session.ts:1297-1322`). The acceptance reply
(`src/app_server/command.rs:366-380`) still follows commit 1's durability, so the handshake is unchanged.

Crash between 1 and 2: the store has an open attempt with `TurnStarted` and no `ModelRequestStarted`. Recovery issues
the request again. Today a crash after request start ends with an unsettled request that recovery also restarts. The
difference is the lost record that a request was sent, listed under dropped guarantees.

### One-tool turn: 4 commits (pi 11; rustX fixture 13, production 11 + P₁ + P₂ + readiness)

| # | Transition | Rows | Today's commits it replaces |
|---|---|---|---|
| 1 | `AcceptInput` | as text #1 | accept, adopt, attempt+turn |
| — | `hold(RequestStarted)`, `hold(Partial)` | none | request start #1, frame flushes |
| 2 | `SettleModelTurn { start_tools: [c], end: None }` | E `ModelRequestStarted`; E `ModelRequestCompleted`; E `AssistantMessageCommitted` (with tool use); E `ToolCallRequested`; E `ToolExecutionStarted`; D `Live` base | settlement #1, `ToolExecutionStarted` (`agent/execution/tools.rs:726`) |
| — | `hold(ToolProgress)` | none | `ToolExecutionProgress` appends (`tools.rs:301`) |
| 3 | `CompleteTool { next_turn: true }` | E `ToolExecutionProgress` (latest, from held, if any); E `ToolExecutionCompleted`; E `ToolMessageCommitted` with the result; E `TurnStarted`; D `Live` base | `ToolExecutionCompleted` (`tools.rs:966`), result batch (`sqlite/canonical.rs:980-1059`), `TurnStarted` #2 (`agent/execution/step.rs:426-437`) |
| — | `hold(RequestStarted)`, `hold(Partial)` | none | request start #2, frame flushes |
| 4 | `SettleModelTurn { end: Some(..) }` | as text #2 | settlement #2 |

Commit 2 must be durable before the tool runs. It is the fused "Started is durable before Completed can be produced"
rule from `tools.rs:720-724`. A tool that needs approval or a blocking pre-tool hook gets `start_tools: []` in commit 2
and a `StartTools` commit after approval: 5 commits on that path. Today that path has the same extra commit. N
parallel tools are N `CompleteTool` commits, and group commit stores the ones that finish together in one transaction.

### Counts summary

| | rustX fixture | rustX production | pi | this design |
|---|---:|---:|---:|---:|
| Text turn, logical commits | 7 | 5 + P + R | 4 | **2** |
| One-tool turn, logical commits | 13 | 11 + P₁ + P₂ + R | 11 | **4** |
| Tables written per text turn | ~28 | ~28 | 5 | 4 |

P is partial flushes, and R is readiness commits. Both are 0 here unless a stream outlasts `PERSIST_WITHIN`. Proof
obligation for landing: the L0 counter test (below) must assert these numbers against the production Agent Loop, not
a fixture.

## Single writer, group commit, cross-process ownership

### Within one process: one writer thread per Session file

`SessionStore::open` starts one OS thread (`rustx-session-writer`) that owns the only write connection. Every
`ConversationWriter` of that Session in this process sends `Batch { conversation, rows, done: oneshot }` over a
`std::sync::mpsc` channel. The loop, modelled on pi `writer.ts:165-192`:

```rust
loop {
    let first = rx.recv()?;                       // block for work
    let mut group = vec![first];
    while let Ok(b) = rx.try_recv() { group.push(b); if group.len() == 256 { break } }  // pi's outstanding cap
    let tx = conn.transaction_with_behavior(Immediate)?;   // busy handler yields (sqlite.rs:614-690)
    for b in &group {
        tx.savepoint()?;  write rows;  release      // a refused batch rolls back alone
    }
    tx.commit()?;                                 // one fsync-free WAL commit (synchronous=NORMAL)
    for b in group { b.done.send(outcome) }       // in admission order
}
```

The group commit collects every batch that queued while the previous transaction ran, so concurrent Conversations
(a parent and its in-process children, parallel tool completions) share one transaction. rusqlite supports SAVEPOINTs,
so unlike pi on Durable Objects (`storage.ts:152-160`), a refused batch does not split the group. Refusals should not
happen anyway, because planning validated the batch against admitted state. A SQL error fails the whole Session store:
every `ConversationWriter` is poisoned, and the process reopens it. That matches pi's "storage failure is fatal"
(`docs/group-commit.md` §2).

The same thread runs the held-flush timer. Each Conversation with held items older than `PERSIST_WITHIN` gets one
batch of its held rows. Close drains the channel, flushes held items, runs `wal_checkpoint(TRUNCATE)` and closes
(pi `chord/src/sqlite/node.ts:189-200`).

Reads never use the writer connection. `SessionReader` uses a pool of `ReadPool` connections (default 4,
`query_only=ON`). WAL gives them snapshot isolation. `ConversationWriter::state()` serves the hot path from memory.

### Across processes: leases per Conversation, SQLite's lock per transaction

A child agent process opens the same `store.sqlite`, starts its own writer thread and writes only its own
Conversation. Two rules make that safe without a shared counter:

1. **Lease.** `ConversationLease` is an exclusive `flock` on `sessions/<sid>/leases/<cid>`, taken through the existing
   product-root ownership layer (`src/runtime/local_storage.rs:676-800`, `ConversationAccess`/`ConversationExclusion`).
   Only the lease holder may construct that Conversation's `ConversationWriter`, so positions, submissions and
   documents scoped to it have one allocator. The parent process takes leases for the root and fork nodes, and the
   child process takes its own. The parent never writes the child's rows after `AdmitSubagent`. It sends input over the
   existing control channel (`subagent/process.rs:864-920`), as today, and does not write the child's `submissions`
   directly.
2. **SQLite file lock.** Transactions from different processes serialize on WAL's single-writer lock. `BEGIN IMMEDIATE`
   with the existing yielding busy handler waits instead of failing. Group commit keeps each process at one
   transaction per drained queue, so contention is a few transactions per turn per process.

Session-scoped writes (`documents` with `scope=''`, such as Session metadata and titles, and `conversations` rows) go
through the root Conversation's writer, or through `create_conversation`. These take a Session lease on
`leases/_session`, held by the main process. A child process cannot create Conversations: only `AdmitSubagent` in
its parent can. That keeps the lease graph a tree with one owner per row.

What happens if two actors write? The same Conversation from two processes cannot happen, because the second
`flock` fails and `conversation()` returns `LeaseHeld`. Two different Conversations in one transaction-wait queue
write disjoint primary keys (`conversation_id` is the leading key of every per-Conversation table). So the only
shared state is the WAL lock itself. Per principle-separate-before-serializing-shared-state, there is no merge to do.

A crashed child releases its flock when the kernel closes the descriptor. Its last committed batch is intact, and
held items are lost, as in pi. The parent's existing physical-settlement proof (`SubagentPhysicalSettlementProven`)
is unchanged.

Checkpointing: any connection may run auto-checkpoint. A long reader in another process can hold the WAL from
resetting. Archive export takes a read snapshot over the whole file, which is shorter than today's per-node opens
(`src/session_archive.rs:127-163`).

## Guarantees dropped or weakened

Where each rustX table group goes (keeps the rustX-only features as record kinds):

| Today (`/tmp/store-domain-map.md` §1) | Here |
|---|---|
| `message_ledger`, `surface_ops`, `canonical_tool_calls`, `events` | `entries` (Journal spine with message bodies) |
| `pending_inbound`, `inbound_correlation` | `submissions` channel `inbound` |
| `schedule_commands`, `hook_submissions` | `submissions` channels `schedule`, `hook` |
| `schedules`, `schedule_control` | `Schedule` documents (key = ordinal; key `''` = control) |
| `scheduled_workflow_starts/effects`, `hook_occurrences`, `hook_runs` | `tasks` |
| `workflow_definition_snapshots`, `workflow_snapshot_chunks` | `WorkflowDefinition` rewindable documents keyed by digest |
| `workflow_run_snapshots` | digest field of the `WorkflowStarted` entry |
| `goal_state`, `agent_authorities`, `contribution_emission_heads` | `Goal`, `Authority`, `Contributions` documents |
| `auxiliary_calls/requests/retries` | `AuxiliaryCallStarted/RetryScheduled/CallSettled` entries (they exist already) |
| `auxiliary_title_calls/sources` | `Title` document (value and consumed source positions) |
| `projection_*`, `compaction_operations` | `Compaction*` entries; `CompactionCompleted` carries summary and head |
| `publication_streams/frames/proposals` | `Live` document (held appends, base at settlement) |
| `rustx_store`, `lifecycle_state`, `request_owners`, `bootstrap_identity` | in-memory fold at lease time, or deleted |
| 29 **[D]** tables, `inherited_*`, `request_*`, `native_input_*`, trace/association tables | deleted |
| `catalog.json` nodes, `conversation-reservations/` | `conversations` rows |

Dropped or weakened, each with its replacement:

1. **Exact request reconstruction (weakened).** `request_snapshot_payloads` is gone. `reader.request` rebuilds the
   request from the context at its position, the newest system change and the `ModelRequestStarted` record. If
   request assembly code changes between send and read, the rebuilt request can differ from the bytes sent. Archive
   `requests.jsonl` becomes "as rebuilt".
2. **Request start durable before send (dropped).** `ModelRequestStarted` is held. After a crash mid-request the store
   has no record that a provider request went out, so usage and cost of that request are lost, and recovery sends it
   again.
3. **Partial durability bound (weakened).** It was at most 100 ms or 64 KiB of streamed output lost
   (`coalescer.rs:33-41`). Now watchers still see partials every 100 ms, but storage happens within `PERSIST_WITHIN`
   (1 s). A crash can lose up to 1 s of output that a client already saw.
4. **Tool progress durability (weakened).** Each `ToolExecutionProgress` was its own commit. Now the latest progress
   is held and stored with the next commit or within 1 s, and intermediate progress values are not stored.
5. **Publication audit trail (dropped).** `publication_audits`, `publication_proposals` and the frame log disappear.
   The P<U<C ordering of a stream is not stored after settlement. Only the settled message and the terminal event
   remain. A non-canonical settlement keeps its reason in the `ModelRequestFailed` entry.
6. **Bounded ranged reads without decoding (dropped).** Content segments, frontiers and headers let readers fetch
   64 KiB slices without decoding a record. Now a read decodes the whole entry JSON. Binary content stays in
   artifacts, so this matters for large text tool results only.
7. **Content-addressed dedup (dropped).** Tool catalogs, configurations and association sets were shared by digest
   (`request_configurations`, trace catalogs, Merkle nodes). Now a system change is stored in full whenever it changes.
8. **External-change detection of binary artifacts (weakened).** `canonical_binary_segments` kept 64 KiB chunk
   digests. A whole-file digest in the content block remains, so a change is still detected but not located.
9. **Observation readiness frontier (dropped as a separate state).** The rule "publish only after durable" holds
   because `commit` publishes after durability. The extra TEMP-table readiness transactions are gone.
10. **Storage isolation between branches (weakened).** Every node had its own file, so corruption, a stuck writer or
    a lock on one node never touched another. Now all Conversations of a Session share one file and one WAL write
    lock across processes.
11. **Branch deletion frees space (weakened).** A node with forks or children is retired as a tombstone. Its entries
    and its `files/<cid>/` artifacts stay while any descendant points at them. Artifacts are no longer byte-copied per
    branch, so a fork reads its parent's artifact files.
12. **Forks independent of their source (dropped).** A fork's history requires the parent rows to exist. Deleting the
    whole Session deletes all of them together.
13. **Identity consumed forever (weakened).** `conversation-reservations/` guaranteed that a Conversation id was never
    reused, even after deletion. Now ids are unique per Session file by primary key, and UUIDv7 makes collisions
    across Sessions practically impossible.
14. **Schema shape and identity verification at open (dropped).** `verify_schema_shape` and the
    `rustx_store.conversation_id` file binding (`schema.rs:113-205`) go. A foreign or damaged file fails at row decode
    with `StoreError::Corrupt`.
15. **Per-prompt durable `last_prompt_at` in the catalog (moved).** It becomes a query over human
    `InboundTurnAdopted` entries at listing time, cached by the product controller. Cold listing opens each Session
    file once.

Kept: one atomic fact per external effect, exactly-once input by correlation, gap-free per-Conversation event
sequences on the wire, forks starting a fresh execution epoch (their own Journal is empty; only context is inherited),
historical compactions (every `CompactionCompleted` stays readable), and crash consistency under WAL +
`synchronous=NORMAL`, as today.

## Migrating the 283 methods / 1,256 references

About 60 items replace the 283 methods: roughly 30 transition structs, 4 `ConversationWriter` methods, about 12
`SessionReader` methods and about 15 `view.rs` functions. The counts below are trait totals and write-shaped method
names from `git show HEAD:crates/rustx-durable/src/<file>`, plus `src/` call-site counts from
`/tmp/store-domain-map.md` §3.

| Trait (methods, `src/` sites) | Writes become | Reads become |
|---|---|---|
| `CanonicalStore` (40, 543) | `AcceptInput`, `SettleModelTurn`, `CompleteTool`. `initialize` becomes `create_conversation`. `initialize_lineage` (25) is deleted | `load_head`/`load_canonical` (241) become `state().context` or `reader.context`; the rest are `view.rs` |
| `JournalStore` (15, 444) | `append_event` (123) becomes `commit(AppendEvent(..))`; combined methods become their transitions | `read_events` (204) becomes `reader.events`; `presentation_frontier` (67) becomes `state().next` |
| `ObservationStore` (121, 420) | the 6 readiness marks are deleted | about 15 `view.rs` functions (turns, windows, transcript pages, content slices, trace facts). Callers sit mostly in `src/runtime_client/{host,projection,trace}` |
| `ProjectionStore` (24, 193) | `commit_projection` becomes `CompleteCompaction` | `view::projection_timeline`; `read_lineage_cut` (43) and `inherited_*` are deleted |
| `RequestStore` (11, 79) | `commit_model_turn_start` becomes `hold(RequestStarted)` | `read_request_snapshots` becomes `reader.request` |
| `PublicationStore` (8, 12) | `stage_*` becomes `hold(Partial)`; terminal moves into `SettleModelTurn` | `state().live` |
| `AuxiliaryStore` (19, 193) | `AuxiliaryStart/Retry/Settle` | `view::auxiliary_calls` over entries |
| `InboxStore`, `ConversationInboundCapability`, `ConversationInteractionAudit` (35, ~880) | `AcceptInput`, `EditQueued`, `RemoveQueued`, `AdoptQueued`; the narrow capability trait becomes `&ConversationWriter` | `select_pending_batch`/`load_pending` become `state().queued`; `conversation_id` (202) becomes `writer.id()` |
| `ScheduleStore`, `ScheduledWorkflowStore`, `HookStore` (41, ~155) | `transition/{schedule,workflow,hook}.rs` | `reader.tasks`, `reader.document::<Schedule>` |
| `ConversationStore` root (7) | `presentation_reader`/`auxiliary_writer` are deleted: reads use `SessionReader`, and cancellation scopes are the caller's | |

Non-trait surface: `SqliteConversationStore` (527) becomes `ConversationWriter` or `SessionStore`.
`ConversationStoreError` (310) becomes `StoreError` or `CommitError`. `ConversationStoreBinding` (19) becomes
`Arc<ConversationWriter>`. `ArtifactStore` (93) keeps its API and changes its root. `crate::durable::` (1,256)
keeps the facade path (`src/durable/mod.rs`), so the import lines stay and the work is at call sites.

Mechanics: migrate one domain per landing step, compiler-driven. Delete the old trait methods in the same change that
adds their replacement, so a caller can never pick between two ways. Crate tests (29,953 lines) mostly assert derived
table contents and go with those tables. The replacements are one plan test per transition (pure:
`plan(state) -> rows`), the production commit counter, and fork-chain read tests.

## Landing sequence

Each unit is one PR. Each leaves the product working, with `cargo test` green and the App Server turn-growth probe
(`benchmarks/runtime/turn-growth.py --turns 32`) passing. Each one resets the runtime root, which is already the
documented policy (`src/local_runtime/session.rs:86-105`). The order is shrink, then fuse, then reshape, then relocate.
The early units remove the most code for the least risk, and the file move comes last, when every table already has
the Session schema.

| Unit | Change | Verifiable by | Commits text/tool after |
|---|---|---|---|
| L0 | Production commit counter: an Agent Loop test over the scripted provider counts COMMITs and WAL frames for a warmed text and one-tool turn. It replaces `turn_write_work_tests.rs` as the regression lock | the test locks today's numbers (5/11, plus readiness) | 5+R / 11+R |
| L1 | Remove version gates: `SQLITE_SCHEMA_VERSION`, the `rustx_store.schema_version` check, the catalog version, page-size and shape checks (`schema.rs:135-205`, `catalog_file.rs:28-33`). Default page size | open of a fresh root, existing tests | unchanged |
| L2 | Shrink: delete the 29 **[D]** tables, readiness TEMP commits, the `request_source_*`/`native_input_*`/trace/association tables and `ObservationStore`'s index maintenance. Reads go to `view.rs` functions over decoded canonical rows and events | `view.rs` golden tests against recorded L1 outputs for the same scripted sessions; WAL frames per turn drop | 5 / 11 |
| L3 | Fuse and hold, still per-Conversation files: introduce `ConversationWriter::{commit, hold}` and transitions for the turn path (`AcceptInput`, `SettleModelTurn`, `CompleteTool`), deleting the methods they replace. Request start, partial flushes and progress become holds | L0 counter asserts 2 / 4; crash tests kill the process between each commit pair and check recovery | **2 / 4** |
| L4 | Reshape, domain by domain, still per-Conversation files: (a) schedules, hooks and workflows to `documents`/`tasks`; (b) inbound to `submissions`; (c) ledger, Surface and `events` to `entries`; (d) projection, publication and auxiliary to entries and documents. Each sub-unit deletes its old tables and trait methods | per-domain plan tests; the table count falls each step until the file has the 6 tables | 2 / 4 |
| L5 | Relocate: `sessions/<sid>/store.sqlite`, `SessionStore` writer thread with group commit, `ConversationLease`, `conversations` rows replacing `catalog.json` nodes and `conversation-reservations/`. Children open the Session file. Forks still seed rows through the existing read cut, now as `INSERT` into the same file | a two-process test (parent plus `--subagent-child`) writing concurrently; a group-commit test where 8 Conversations finish together in one transaction | 2 / 4 |
| L6 | Pointer forks: `NewConversation::Fork` plus the chain read. Delete `LineageReadCut`, `lineage_remap`, `initialize_lineage`, artifact copy and the `inherited_*` code | fork, clone and tree tests compare context with L5 eager forks for the same cut; fork cost is O(1) rows | 2 / 4 |

L3 comes before L4 on purpose. It delivers the operator's commit target while the old storage shape is still in
place, so the counter test proves the fusion independently of the schema work. Every unit after it must keep 2 / 4.

## Synthesis decision

Left for arena. Grafting notes for the synthesizer: decisions 1 (no global counter), 2 (the Journal is the entry
spine) and the fused commit trace stand on their own. A base that keeps pi's `durable_metadata`/global `seq` can
still take the fused transitions and get 2 / 4, but its cross-process writes then contend on one row.

## Tradeoffs accepted

- We accept a closed set of about 30 transition structs that mirror today's combined methods, in exchange for
  atomicity rules that callers cannot break.
- We accept losing up to 1 s of streamed output and the record of an in-flight request on crash, in exchange for
  2 / 4 commits instead of 5+P / 11+P.
- We accept per-Conversation positions with no store-wide commit sequence, in exchange for leases with no shared hot
  row between processes. Store-wide ordering of events from different Conversations exists only as `at` timestamps.
  rustX has no reader that needs it today.
- We accept decoding whole entries on read and keeping the current context in memory, in exchange for deleting 29
  index tables and their write cost.
- We accept tombstoned branches and shared artifacts, in exchange for O(1) forks.
- We accept one WAL write lock per Session across parent and child processes, in exchange for one file and one
  archive snapshot. Group commit bounds the contention.
- We accept no format check at open, in exchange for no gates. A file from a different build fails at decode, which
  reads as corruption.

## Alternatives considered

- **pi verbatim (global `next_id`/`next_seq`, `record_ids`, generic tasks for attempts, turns and tools, `pi.live`).**
  It lost because rustX's Journal is already the task log: attempts, turns and tools would be written twice, as task
  rows and as events, unless the 67-variant event wire contract were replaced. That contract must stay. The global
  counter also makes every cross-process commit update one row. Its interface depth is similar, but it hides less:
  the caller would schedule task checkpoints itself.
- **Keep per-Conversation files and only fuse commits.** This is L3 on its own. It meets the commit target, but not
  the one-file requirement or O(1) forks, so it is a landing step, not a destination.
- **One writer process per Session, with children sending writes over IPC.** This gives true single-writer semantics
  and a global seq. It lost because every child commit becomes a cross-process round trip, and a parent crash stalls
  children that today run independently. It exposes a new wire protocol and hides nothing the lease does not.
- **Message entries separate from event entries (pi's `entries` plus a journal table).** It lost because each message
  would be stored twice, or the event would point at the entry, which brings back today's ledger and event split.

## Open questions and risks

- Is losing the in-flight `ModelRequestStarted` acceptable for billing and usage accounting? If not, hold it only
  until the first streamed byte and store it then. That adds 1 commit per request: 3 / 6.
- Do the Web Console or TUI rely on publication audits or P/U/C replay after settlement? `src/runtime_client/` is the
  place to check before L2.
- Can `ToolExecutionStarted` ride in the settlement commit when tools need approval? This design says no, and that path
  costs one extra commit.
- Risk: in-memory context for very long Conversations. `imbl::Vector<Arc<Entry>>` from the latest head is bounded by
  compaction, but a Conversation that never compacts grows without bound, as it does in pi.
- Risk: whole-entry decode for large tool results on the presentation path. Mitigation: cap inline results and move
  the overflow to artifacts, which rustX already does for binary content.
- Risk: a long-running reader in a child process blocks WAL reset and the WAL grows. Mitigation: short read
  transactions in `SessionReader`, plus monitoring of WAL size in the turn-growth probe.
- Risk: the observation API (121 methods, 420 sites) has the most callers. L2 must keep their semantics through
  `view.rs`. Its golden tests are the main protection.
- Does any caller need a Session-wide order across Conversations, for example an archive interleaving parent and child
  events? If so, add a `commit_seq` column filled by the writer thread from `MAX()+1` inside the group transaction.
  That costs one read per group and does not need a counter row.

## Next implementation step

Write the L0 production commit counter test over the real Agent Loop, so every later unit is measured against
locked numbers.
