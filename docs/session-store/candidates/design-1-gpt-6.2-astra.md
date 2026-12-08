# A Session writer for rustX

## Problem

A user prompt currently crosses inbox, model, publication, canonical and observer APIs that can each open a transaction. The warmed store fixture at `947dea653` records 7 commits for text and 13 for one tool. Production already combines ordinary final settlement, but adds partial flushes and observer readiness work. Each resident conversation has its own durable authority, with graph edges published through a separate catalog. Move the durability boundary to `sessions/<sid>/store.sqlite`. Keep the conversation as the unit of execution, authorization and context. [rustX fixture](/home/capi/Documents/codes/rustX/crates/rustx-durable/src/sqlite/turn_write_work_tests.rs:112) · [Production settlement](/home/capi/Documents/codes/rustX/src/agent/execution/model_settlement.rs:50) · [Grounding and measurements](/tmp/store-research-rustx.md)

## Usage (caller’s view)

The runtime manager opens a Session once. A conversation handle addresses one conversation and carries its rights. Submit returns when the input is durable, even when a busy conversation must leave it queued. Reading history includes the selected lineage. A continuation cursor belongs to the original read cut.

```rust
use rustx_durable::{History, SessionStore, Submit};

let store = SessionStore::open(session_allocation).await?;
let conversation = store.conversation(&conversation_id).await?;
let accepted = conversation.apply(Submit { request_id, input }).await?;
reply_to_sender(accepted.value.submission_id);
let page = conversation.read(History::first(page_size)).await?;
```

**1. Model settlement.** `AgentExecution::commit_model_output` already knows the admitted model request and the final block. The store owns conditional placement of steering input, hooks due at the boundary, assistant append and terminalization. The native observer consumes the ordered commit subscription. The caller needs only the decision to continue or return. [Current caller](/home/capi/Documents/codes/rustX/src/agent/execution/model_settlement.rs:8)

```rust
use rustx_durable::{ConcludeGeneration, ModelOutcome};

let settled = conversation.apply(ConcludeGeneration {
    claim: request.claim,
    outcome: ModelOutcome::from_completion(completion, assistant)?,
    hooks: frozen_boundary_hooks,
}).await?;
agent_loop.follow(settled.value.next);
```

**2. Fork before a prompt.** The controller passes the source cut seen by the user and the selected message. The writer resolves inherited entries and validates the boundary. Creating the branch and making it the current node share a commit. An eligible before-user cut returns the prompt contents for the unsent editor. [Current caller](/home/capi/Documents/codes/rustX/src/local_runtime/session_controller/lineage.rs:148)

```rust
use rustx_durable::{BranchAt, Fork};

let created = source.apply(Fork {
    request_id: operation_id,
    observed: history_cut,
    boundary: BranchAt::BeforeUser(message_id),
}).await?;
router.select(&session_id, &created.value.node_id);
editor.restore(created.value.editor);
```

**3. Child admission.** Staging can reserve a physical incarnation and perform inert process preparation. The parent passes the durable grant to the supervisor before sending `Delegate`. A retry resolves to the same owned conversation. The conversation opens empty and receives an explicit delegation through its own inbox. [Child process owner](/home/capi/Documents/codes/rustX/src/runtime/subagent/process.rs:17) · [Current child open](/home/capi/Documents/codes/rustX/src/local_runtime/composition/subagent_child.rs:641)

```rust
use rustx_durable::{AdmitChild, Dispatch};

let owned = parent.apply(AdmitChild {
    request_id: launch_id,
    owner: delegating_claim,
    child: reserved_child,
    authority: frozen_spec,
}).await?;
match owned.value {
    Dispatch::Granted(grant) => child_plane.activate(staged_process, grant).await?,
    Dispatch::AlreadyAdmitted(id) => child_plane.reconcile(staged_process, id).await?,
}
```

## Shape

Use eight tables. Conversations own entries, tasks and submissions. A branch references a frozen prefix in a parent conversation. An agent child references its owning task and conversation and starts a fresh history. Documents own revisions. One Session-wide sequence numbers successful semantic changes. Append order within a change is explicit. Scoped typed operations are the only way to express a durable decision. `Fork` cannot supply a destination path, `ConcludeGeneration` requires a generation claim, and only presentation updates can be held. This encodes ownership and durability in the interface. The application supplies domain decisions such as a provider outcome and an authorized hook plan. The store handles validation, reads needed to decide, grouping, retries and publication. [pi records](/home/capi/Documents/codes/pi/packages/durable/src/storage/sqlite/migrations.ts:14) · [pi transaction ownership](/home/capi/Documents/codes/pi/packages/durable/src/session/transaction.ts:374)

Within a process, a bounded channel feeds one blocking writer per open Session. Commands are data. Their reducers run in queue order on a transaction-local view. There is no callback across an `await` under the SQL writer and no speculative cache visible to model/tool code. Across processes the controller owns the writer. Its child receives a scoped store endpoint on a separate inherited descriptor. Streams and task progress have per-producer preview state, merged when observed or folded into a commit. Shared sequence allocation and a multi-record transaction are genuine Session-wide invariants. This applies *separate before serializing shared state*, *boundary discipline* and *encode lessons in structure*. [pi writer](/home/capi/Documents/codes/pi/packages/durable/src/session/writer.ts:71) · [rustX control versus observation IPC](/home/capi/Documents/codes/rustX/src/runtime/subagent/ipc.rs:1)

## Synthesis decision

Runner 1 candidate for Phase B. Its distinctive choice is to serialize typed domain commands at the SQLite writer and let every producer prepare independently. The orchestrator owns candidate comparison and selection.

## Tradeoffs accepted

- We accept slower cold folds and ancestry traversal in exchange for immutable entries and removal of the derived tables and their transactional maintenance.
- We accept losing uncommitted previews on process death in exchange for a duration-independent write budget on a plain turn. Final answers, tool intent, accepted inputs and outcomes still require durable receipts.
- We accept one writer and one storage failure domain per Session in exchange for atomic cross-conversation operations and a single archive snapshot.
- We accept changing the interactive Fork destination to a node of the addressed Session in exchange for local pointer forks of any depth. An explicit independent **Clone** remains a materializing operation with separate ownership. The distinction is visible in the controller, clients and tests.

## Alternatives considered

| Shape | What the caller would have to know |
|---|---|
| Give every conversation a SQLite connection and use `BEGIN IMMEDIATE` as the arbiter | SQLite would order transactions, but every runtime would own lock retries, partial timers, sequence visibility and a close barrier. No writer could group parent and child requests already queued in other processes. |
| Expose pi’s general transaction callback with public append, upsert, create and retire primitives | It hides SQL, but each execution caller must assemble the exact inbox, task, document and terminal changes, and a child cannot delegate a Rust closure. The same effect could be authorized by two different write recipes. |
| Point forks into other Session files from the destination | It keeps the old Fork UI and cheap writes, at the cost of opening other Sessions for ordinary history, pinning their lifetimes through deletion, and coordinating multi-file export. Independent deletion and a self-contained Session file are stronger constraints here. |

## Open questions and risks

- Does the operator prefer the old independent Fork command strongly enough to treat it as an explicit **copy of a cut**? The candidate uses a local branch for Fork and an independent copy for Clone. The current controller and deletion tests demonstrate the distinction. [Fork contract](/home/capi/Documents/codes/rustX/src/local_runtime/session_controller/lineage.rs:169) · [Ownership semantics](/home/capi/Documents/codes/rustX/docs/session-deletion-ownership.md:16)
- How much of a long interrupted answer should a cold reopen show? This candidate keeps only its most recent durable boundary. Pi’s separate one-second persistence deadline would increase the count on a long stream. [pi hold timer](/home/capi/Documents/codes/pi/packages/durable/src/session/session.ts:1251)
- Does a cold conversation with hundreds of nested forks, a large compacted prefix or a long-running archive meet the runtime’s latency and WAL-space budgets? Query plans, paged cold reads and real App Server measurements must answer this. The existing fixture measures neither. [Runtime benchmark](/home/capi/Documents/codes/rustX/benchmarks/runtime/turn-growth.py)

## Next implementation step

Move the current model-start and model-settlement consumers to request claims and canonical entry outcomes, including a real provider/one-tool run and cold recovery, before changing where the data lives.

## Appendix A. Crate surface and module ownership

Keep `rustx-durable` as the crate name. Use `rustx-identity`, `rustx-types`, `rustx-conversation`, `tokio`, `serde`, `rusqlite` and the existing file utilities. Keep host filesystem permissions and execution grants at composition. The following is a signature sketch. Named payload types represent domain values, with field lists shown where they affect storage or ordering. They carry no `RuntimeEventEnvelope`, transport DTO, SQL row, raw JSON patch or connection. [Dependencies](/home/capi/Documents/codes/rustX/crates/rustx-durable/Cargo.toml:9)

```rust
pub struct Seq(i64);                       // Session-local, zero denotes the empty prefix
pub struct EntryPosition { seq: Seq, ordinal: u32 }
pub struct HistoryCut { session: SessionId, conversation: ConversationId, through: Seq }
pub struct Committed<T> { pub at: Seq, pub value: T }
pub struct SessionStore { inner: Arc<SessionOwner> }
pub struct Conversation { id: ConversationId, endpoint: ScopedEndpoint }
pub struct SessionSnapshot { reader: SnapshotReader } // owns a pinned read transaction
pub enum Dispatch<T> { Granted(T), AlreadyAdmitted(TaskId) }
pub struct GenerationClaim { task: TaskId, epoch: ClaimEpoch, conversation: ConversationId }
pub struct ToolClaim { task: TaskId, epoch: ClaimEpoch, conversation: ConversationId }
pub struct ChildGrant { task: TaskId, conversation: ConversationId, incarnation: Incarnation }
pub enum BranchAt { BeforeUser(MessageId), AfterAssistant(MessageId), ThroughCut }
pub struct Fork { pub request_id: RequestId, pub observed: HistoryCut, pub boundary: BranchAt }
pub struct Forked { pub node_id: SessionNodeId, pub conversation: ConversationId,
                    pub editor: Vec<UserContentBlock> }
pub enum ChildOwner { Delegation(ToolClaim), Workflow(WorkflowNodeClaim) }
pub struct AdmitChild { pub request_id: RequestId, pub owner: ChildOwner,
                        pub child: ReservedChild, pub authority: FrozenAgentAuthority }
pub struct Submit { pub request_id: RequestId, pub input: AcceptedInput }
pub struct SubmissionReceipt { pub submission_id: SubmissionId }
pub struct PrepareGeneration { pub task: TaskId, pub invocation: InvocationSelection,
                               pub expected_context: ContextHead }
pub struct PreparedRequest { pub claim: GenerationClaim, pub cut: HistoryCut }
pub struct ConcludeGeneration { pub claim: GenerationClaim, pub outcome: ModelOutcome,
                                pub hooks: BoundaryHooks }
pub enum ModelOutcome { Answer(FinalAnswer), Calls(ToolRound), Failed(GenerationFailure) }
impl ModelOutcome {
    pub fn from_completion(provider: ProviderCompletion, assistant: PreparedAssistant)
        -> Result<Self, StoreError> { todo!() }
}
pub struct AfterGeneration { pub next: NextAction }
pub struct BeginTool { pub task: TaskId, pub approval: EffectAuthorization }
pub struct ConcludeTool { pub claim: ToolClaim, pub outcome: ToolOutcome }
pub enum Preview { Model(GenerationPreview), Tool(ToolPreview) } // typed claim + producer offset
pub struct History { page: HistoryPageRequest }
impl History { pub fn first(size: PageSize) -> Self { todo!() } }

/// Only the crate can associate an operation with its result and its reducer.
pub trait Change: private::Sealed + Send + 'static { type Output: Send + 'static; }
pub trait Read: private::Sealed + Send + 'static { type Output: Send + 'static; }
impl Change for Submit { type Output = SubmissionReceipt; }
impl Change for PrepareGeneration { type Output = Dispatch<PreparedRequest>; }
impl Change for ConcludeGeneration { type Output = AfterGeneration; }
impl Change for BeginTool { type Output = Dispatch<ToolClaim>; }
impl Change for ConcludeTool { type Output = NextAction; }
impl Change for Fork { type Output = Forked; }
impl Change for AdmitChild { type Output = Dispatch<ChildGrant>; }
impl Read for History { type Output = HistoryPage; }

impl SessionStore {
    pub async fn create(allocation: NewSessionAllocation, root: NewRoot)
        -> Result<Self, StoreError> { todo!() }
    pub async fn open(allocation: OwnedSessionAllocation) -> Result<Self, StoreError> { todo!() }
    pub async fn conversation(&self, id: &ConversationId) -> Result<Conversation, StoreError> { todo!() }
    pub async fn snapshot(&self) -> Result<SessionSnapshot, StoreError> { todo!() }
    pub fn subscribe(&self) -> CommitSubscription { todo!() }
    pub async fn close(self) -> Result<(), StoreError> { todo!() }
}
impl Conversation {
    pub async fn apply<C: Change>(&self, change: C) -> Result<Committed<C::Output>, StoreError> { todo!() }
    pub async fn read<Q: Read>(&self, query: Q) -> Result<Q::Output, StoreError> { todo!() }
    pub async fn preview(&self, update: Preview) -> Result<(), StoreError> { todo!() }
}
impl SessionSnapshot {
    pub fn conversations(&self, page: GraphPageRequest) -> Result<GraphPage, StoreError> { todo!() }
    pub fn schedules(&self, page: SchedulePageRequest) -> Result<SchedulePage, StoreError> { todo!() }
    pub fn archive(&self, target: &mut impl ArchiveSink) -> Result<(), StoreError> { todo!() }
}

// Internal. One input variant per business operation, validated on receipt.
// The private associated implementation binds input, reply and codec together.
fn decide(command: DomainCommand, current: DecisionInputs, ids: &mut CandidateIds)
    -> Result<Decision, Refusal> { todo!() } // pure, gives existing receipt or finite edits + result
fn store_group(db: &mut Connection, jobs: Vec<WriterJob>, holds: &mut HeldPreviews)
    -> Result<Vec<JobOutcome>, StorageFailure> { todo!() } // TODO: validate/apply in FIFO order, COMMIT once
fn visible_segments(reader: &SnapshotReader, cut: HistoryCut, upper: EntryBound)
    -> Result<Vec<Segment>, StoreError> { todo!() } // TODO: tighten upper at every parent edge
```

The following core domain shapes are decoded once at the persistence boundary. An owned child gets no inheritance edge. A task checkpoint carries only its own kind’s input and controls. The lifecycle reducer derives the indexed `kind` and `status` columns from this typed state and omits those fields from `record` JSON. Each `Change` decides from the row in the transaction and can emit entries and record replacements together.

```rust
enum ConversationOrigin {
    Root(SessionNodeId),
    Fork { node: SessionNodeId, parent: ConversationId, through: EntryPosition },
    Agent { owner: OwnedTask },
}
struct OwnedTask { conversation: ConversationId, task: TaskId }
struct Entry { id: EntryId, owner: ConversationId, position: EntryPosition, body: EntryBody }
enum EntryBody {
    Message(MessageBlock), System(SystemChange), Compaction(CompactionHead),
    Outcome(ExecutionOutcome), Domain(DomainFact),
}
enum TaskCheckpoint {
    Run(RunState), Generation(GenerationState), Tool(ToolState), Child(ChildState),
    Background(BackgroundState), Auxiliary(AuxiliaryState), Compaction(CompactionState),
    Workflow(WorkflowState), Hook(HookState), Interaction(InteractionState),
}
enum SubmissionState {
    Queued(EditableInput), Placed(EntryId), Done(SubmissionResult),
    Withdrawn(Withdrawal), Unanswered(UnansweredReason),
}
enum DocumentScope { Session, Conversation(ConversationId), Task(TaskId) }
struct DocumentAddress { scope: DocumentScope, key: DocumentKey }
enum DocumentKey {
    SessionSettings, SessionSummary, CurrentNode, Goal, Authority,
    Live(ProducerId), Title, Schedule(ScheduleId), WorkflowDefinition(DefinitionDigest),
    Artifact(ArtifactId), Upload(UploadBatchId), NodeVisibility,
}
```

`EntryPosition` can express an inclusive upper bound including `(0,0)` even though actual entry positions have positive seqs and ordinals. `Seq` itself admits zero only as the empty-prefix sentinel. Session allocation capability types live at the file ownership boundary and are composed by the product controller. Keep `rustx-durable` independent of the application crate. Export a read-only existing-Session snapshot constructor taking `ReadSessionAllocation` for archive/inspection when no managed writer is resident. It acquires the shared allocation guard and opens SQLite without creation. Its signature is `SessionSnapshot::open(allocation: ReadSessionAllocation) -> Result<SessionSnapshot, StoreError>`.

`HistoryCut`, the claims and positions have private constructors. A parsed cursor is revalidated against scope, position and visibility. Make `prepare`, tool start and child admission replies distinguish `Granted(T)` from `AlreadyAdmitted(TaskId)` even on transport retry. Dispatch grants are single-use and have private fields. A worker consumes its grant once and owns the matching settlement token through completion. A `PreparedRequest` allows the adapter to assemble context through its cutoff. Request preparation compares the context head read while resolving configuration against the writer’s current head. When placement adds the selected input, it recomputes the cutoff in the same decision and the caller renders against that committed cut. A context conflict retries preparation before any provider call. `EffectAuthorization` includes the actual frozen tool identity, arguments and approval/replay policy. A generation result cannot run a tool. Only the successful *first* `BeginTool` admission releases an effect permit to the winning executor. A replayed receipt confirms the claim and phase, and supplies no second dispatch permit. The pipe/client must recover a lost grant as uncertain, even if that prevents an execution from starting. Apply the same one-shot grant rule to provider dispatch and child activation. [Existing treatment of uncertain dispatch](/home/capi/Documents/codes/rustX/docs/auxiliary-execution.md)

`CommitSubscription` is a public, bounded, ordered subscription. Each durable notification includes its `Seq`. Subscribe before taking the initial snapshot, discard through its cutoff, and resnapshot on lag. Durability never depends on a client draining a channel. Live previews use separate volatile notifications. Conversation reads include `History`, `ContextAt`, `CurrentTask`, `Inbox`, `ReadDocument` and `InspectEntry`. Typed commands for input editing, schedule/Hooks/Workflow operations, compaction installation, upload publication and child physical settlement follow the same `Change` contract. Implement each accepted domain command once, beside its typed result and reducer. There is no public arbitrary `write_entry`, `set_task`, `append_event`, or backend trait to reimplement in the runtime.

| Planned module under `crates/rustx-durable/src/` | Owns |
|---|---|
| `lib.rs`, `session.rs` | Export the value types and sealed traits. Owner lifecycle, scoped endpoint, admission, ordered notifications and close. Concrete transport stays private. |
| `turn.rs`, `lineage.rs`, `operations/{workflow,schedule,hooks,auxiliary,files}.rs` | Domain inputs, allowed transitions, required reads, idempotent results. `turn.rs` decides settlement across the run, its tasks, submissions and entries. `lineage.rs` owns both edge creation and the history segment algorithm. |
| `sqlite.rs` and `schema.sql` | Single connection owner, row codecs, ID/sequence allocation, transaction execution, read snapshot and DDL. Typed tags select encoding, indexes use ordinary columns; JSON payloads contain only the remaining fields. |
| `view.rs` | Pure history/context/observation folds from typed records, immutable message content locators and pagination. `rustx-conversation` continues to implement the in-memory Surface. |
| `artifacts.rs` | Existing immutable file writer/seal/ranged read. The Session root and capability determine ownership. Mutable workspace upload byte operations remain with `local_runtime/session/uploads.rs`. |

A maintainer tracing an ordinary settlement reads the runtime call, `turn.rs` and `sqlite.rs`. Internal elaboration returns an ordered edit list, including edits for associated resources. This is the *minimize reader load* and *laziness protocol* choice. A caller can neither import the SQL codec nor forget half of a terminal transition.

## Appendix B. Complete SQLite schema

The following DDL is the entire application schema. Create it once on an exclusively allocated new Session, in the transaction that inserts metadata, the Session owner ID 0, the root conversation and its initial documents. Existing opens use noncreating mode, read the bound Session identity and operate on the current schema. A missing table, malformed record, foreign owner or unreadable file is an ordinary data/storage error. No catalog format, archive suffix, event-envelope storage version, definition version, DB signature check, user/application version pragma, migrations or shape fingerprints. Business sequence numbers, claim epochs, workflow digests and document revisions identify actual data. Wire negotiation still belongs to the transport. [pi host path](/home/capi/Documents/codes/pi/apps/p2/src/runtime/host-dirs.ts:36) · [Current rustX open](/home/capi/Documents/codes/rustX/crates/rustx-durable/src/sqlite/schema.rs)

```sql
CREATE TABLE durable_metadata (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    session_id TEXT NOT NULL UNIQUE,
    next_id INTEGER NOT NULL CHECK (next_id > 0),
    next_seq INTEGER NOT NULL CHECK (next_seq > 0)
) STRICT;
CREATE TABLE record_ids (
    id INTEGER PRIMARY KEY CHECK (id >= 0),
    class TEXT NOT NULL CHECK (class IN ('session','conversation','entry','task','submission','document')),
    CHECK ((id = 0) = (class = 'session'))
) STRICT;
CREATE TABLE conversations (
    id INTEGER PRIMARY KEY REFERENCES record_ids(id),
    public_id TEXT NOT NULL UNIQUE,
    node_id TEXT UNIQUE,
    created_seq INTEGER NOT NULL CHECK (created_seq > 0),
    parent_id INTEGER REFERENCES conversations(id),
    as_of_seq INTEGER,
    as_of_ordinal INTEGER,
    owner_conversation_id INTEGER REFERENCES conversations(id),
    owner_task_id INTEGER,
    CHECK ((parent_id IS NULL) = (as_of_seq IS NULL)),
    CHECK ((parent_id IS NULL) = (as_of_ordinal IS NULL)),
    CHECK (parent_id < id AND as_of_seq >= 0 AND as_of_seq < created_seq AND as_of_ordinal >= 0),
    CHECK ((owner_conversation_id IS NULL) = (owner_task_id IS NULL)),
    CHECK (owner_conversation_id < id AND owner_task_id < id),
    CHECK ((node_id IS NULL) = (owner_task_id IS NOT NULL)),
    CHECK (parent_id IS NULL OR owner_task_id IS NULL),
    FOREIGN KEY (owner_conversation_id, owner_task_id) REFERENCES tasks(conversation_id, id)
) STRICT;
CREATE UNIQUE INDEX single_root ON conversations((1)) WHERE parent_id IS NULL AND owner_task_id IS NULL;
CREATE INDEX branch_parent ON conversations(parent_id) WHERE parent_id IS NOT NULL;
CREATE UNIQUE INDEX child_owner ON conversations(owner_task_id) WHERE owner_task_id IS NOT NULL;
CREATE TABLE tasks (
    id INTEGER PRIMARY KEY REFERENCES record_ids(id),
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    parent_task_id INTEGER,
    kind TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending','running','waiting','sleeping','terminal')),
    changed_seq INTEGER NOT NULL CHECK (changed_seq > 0),
    record TEXT NOT NULL CHECK (json_valid(record)),
    UNIQUE(conversation_id, id),
    CHECK (parent_task_id < id),
    FOREIGN KEY (conversation_id, parent_task_id) REFERENCES tasks(conversation_id, id)
) STRICT;
CREATE INDEX recover_tasks ON tasks(status, kind, conversation_id) WHERE status <> 'terminal';
CREATE INDEX owned_tasks ON tasks(parent_task_id, id) WHERE parent_task_id IS NOT NULL;
CREATE TABLE entries (
    id INTEGER PRIMARY KEY REFERENCES record_ids(id),
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    commit_seq INTEGER NOT NULL CHECK (commit_seq > 0),
    ordinal INTEGER NOT NULL CHECK (ordinal > 0),
    kind TEXT NOT NULL,
    head INTEGER REFERENCES entries(id),
    record TEXT NOT NULL CHECK (json_valid(record)),
    UNIQUE(conversation_id, commit_seq, ordinal)
) STRICT;
CREATE INDEX context_heads ON entries(conversation_id, commit_seq DESC, ordinal DESC) WHERE head IS NOT NULL;
CREATE TABLE submissions (
    id INTEGER PRIMARY KEY REFERENCES record_ids(id),
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    request_key TEXT NOT NULL,
    accepted_seq INTEGER NOT NULL CHECK (accepted_seq > 0),
    changed_seq INTEGER NOT NULL CHECK (changed_seq >= accepted_seq),
    status TEXT NOT NULL CHECK (status IN ('queued','placed','done','withdrawn','unanswered')),
    request_digest BLOB NOT NULL,
    record TEXT NOT NULL CHECK (json_valid(record)),
    UNIQUE(conversation_id, request_key)
) STRICT;
CREATE INDEX pending_inbox ON submissions(conversation_id, accepted_seq, id) WHERE status = 'queued';
CREATE TABLE documents (
    id INTEGER PRIMARY KEY REFERENCES record_ids(id),
    owner_id INTEGER NOT NULL REFERENCES record_ids(id),
    kind TEXT NOT NULL,
    member TEXT NOT NULL,
    created_seq INTEGER NOT NULL CHECK (created_seq > 0),
    retired_seq INTEGER CHECK (retired_seq >= created_seq),
    CHECK (id <> owner_id)
) STRICT;
CREATE UNIQUE INDEX current_document ON documents(owner_id, kind, member) WHERE retired_seq IS NULL;
CREATE INDEX historical_document ON documents(owner_id, kind, member, created_seq DESC);
CREATE TABLE document_revisions (
    document_id INTEGER NOT NULL REFERENCES documents(id),
    seq INTEGER NOT NULL CHECK (seq > 0),
    form TEXT NOT NULL CHECK (form IN ('base','delta')),
    content TEXT NOT NULL CHECK (json_valid(content)),
    PRIMARY KEY(document_id, seq)
) STRICT, WITHOUT ROWID;
```

`record_ids` is a permanent typed namespace. Only the writer claims positive IDs and it inserts a row’s family at mint time. Cross-family re-use is refused by that boundary; FK existence alone does not enforce its tag. Use monotonic integers internally. Keep existing typed public Session, conversation and node identities. `MessageId` resolves directly to an entry using an opaque, reversible Session/entry identity minted for canonical messages. Normalize message IDs once when building a new entry. Other context links use the same entry ID. There is no table scanned by stringifying every message. `root = parent IS NULL AND owner_task_id IS NULL`. The state of a retired branch can be represented by a visibility document. Graph edges and referenced entries are immutable until Session removal. A subagent task can own one stable child conversation and multiple physical activations; its task receipt binds the active incarnation. Ownership and parentage always reference smaller IDs, so neither relation permits cycles. A transaction validates task kind, live state and rights and applies the matching tag for every inserted row.

Use `member=''` for a singleton kind. Family kinds require a validated nonempty member. Document owner is the reserved Session ID 0, a conversation or a task. The private domain definition for each document kind fixes scope, latest/rewindable retention and fork behavior. The writer creates the first base, materializes a revision from the last base and ordered deltas in the same snapshot, writes at most one revision per address per logical change, and enforces one active incarnation. Latest-only live bases replace prior tails atomically. Rewindable bases retain prior revisions. Many short domain documents can use base replacements exclusively. Only live text/tool fields need typed incremental deltas; avoid a general JSON patch interpreter.

Enable `foreign_keys=ON`, WAL and `synchronous=NORMAL` on the writer, use SQLite’s default page size and autocheckpoint and the existing bounded busy handling. Do not rewrite/check the page-size header on an existing file. Normal WAL durability covers a process crash under a healthy OS, with newest commits at risk on host power loss. Readers use read-only connections and a pinned deferred read transaction for a multi-query snapshot. `-wal`/`-shm` are SQLite sidecars while open. Source records live in exactly one SQLite database in each Session. [pi SQLite implementation](/home/capi/Documents/codes/pi/packages/durable/src/storage/sqlite/storage.ts:152) · [rustX baseline](/tmp/store-domain-map.md)

## Appendix C. Read paths, lineage and resource lifetime

| Question | Read from the records |
|---|---|
| Which messages belong in the next request? | Pin a cut. Starting at the addressed conversation, collect `(conversation, upper)` segments. On each edge tighten `upper = min(upper, edge_bound)` lexicographically. Read segments oldest ancestor first, by `(conversation_id, commit_seq, ordinal)`. A context head entry names the start of the effective range and any retained summary or selected references. Rebuild the effective context from visible entries and pinned invocation settings. A plain transcript includes the pre-compaction originals. Cache the active context in the runtime and advance on committed notifications. |
| What does this client show or page next? | Page the same traversal at the same cut. The cursor carries Session, conversation, cutoff, direction and last position. Original immutable bodies are addressable by entry/block within the visible lineage. Check that visibility even when the ID already identifies the physical row. Compute headers, statistics and ranges on demand. Give volatile previews a stream identity and offset that expires at settlement. Current tasks/submissions are current views. An earlier entry cutoff cannot reconstruct overwritten mutable state. For a consistent multi-family read use one pinned SQLite snapshot. |
| Which task can run after reopen? | Scan `recover_tasks` for nonterminal checkpoints. Inspect parent/task links and submission state for waiting work. Terminal tasks are queryable by ID. For the live run, read generation/tool tasks and merge only their own progress docs. Interleave two conversations without inheriting attempts, tool claims, deadlines, inbox or child authority. |
| Which item was submitted twice? | A scoped `request_key` encodes command family and the transport/client operation identity. Compare the digest of normalized original input, even after an edit. Return the stored materialization/receipt on an exact duplicate. Reject a conflicting reuse. A queued submission records editable content, order, actor, seal/eligibility and the original identity. Withdrawal is a durable terminal state. Placement CASes `queued`, writes the canonical entry and stamps its entry ID in that same transaction. |
| How do definitions, revisions and schedules read? | Point lookup by `(owner,kind,member)`. For rewindable values select the live incarnation at the bound, then latest preceding base and its delta tail. For Session schedule discovery scan conversation IDs and current schedule docs in one read transaction, fold due/timezone and rebuild the scheduler’s in-memory due heap. Liveness is checked again in the writer before effects. No per-node file opens or persisted due cache. |
| How do I list Sessions? | Enumerate published `sessions/<sid>/` directories under the product lifecycle owner. Read one bounded Session summary document per file, or serve it from memory indexed by sid. Update human activity within submission admission. Current node, workspace binding, display name/title source and lifecycle state live in Session documents. An unreadable published Session is an error for that row. There is no per-human-prompt rewrite of `catalog.json`. |

**Exact branch boundaries.** `as_of_seq` is a Session commit sequence. The edge also carries `as_of_ordinal`, because settlement may append an assistant and several queued user messages in one commit. Number entries from 1 within a logical change. A `BeforeUser` at `(s,k)` freezes `(s,k-1)`, and `AfterAssistant` freezes `(s,k)`. `ThroughCut` takes all entries through the observed seq (use the maximum ordinal). `(0,0)` represents the empty prefix. Validate that the target was visible and eligible *at the observed cut*, including active context/compaction rules. Multiple parents through different historical revisions choose different immutable edges. A nested cut may precede the immediate parent’s birth and still name a visible grandparent entry. A parent’s later entries, revisions and task settlements cannot change the child. Tail/head lookup can traverse newest segment first and stop after the required page. Fork transaction cost is one graph row, its ID and constant local initialization/receipt writes; boundary lookup may visit ancestors or parse the selected message. [pi’s entry-bounded reader](/home/capi/Documents/codes/pi/packages/durable/src/storage/sqlite/storage.ts:386) · [rustX boundary selection](/home/capi/Documents/codes/rustX/src/local_runtime/session/lineage.rs:480)

**Forked state.** Only canonical history, compaction entries and explicitly inheritable state (e.g. goal/configuration values) are read through. A rewindable document resolves from the nearest local incarnation eligible at that segment’s cut; a local tombstone shadows its ancestor. Its first mutation on the branch creates a local base. At a partial-commit bound, use document state just before that commit. The writer resolves the bound using an indexed existence query for any later ordinal in the segment at the same seq. If none exists, document changes through that seq are visible. Session configuration/current-node metadata and upload registry are Session-scoped. Execution state such as attempt counters, budgets, authority, pending work, live output and schedules are never activated by inheritance. Frozen authority is established by explicit admission. Summaries carry covered entry refs and an immutable head entry; reactivating one appends another head entry after checking visibility and expected current head. An old projection cannot recover request witnesses. [pi document fork selection](/home/capi/Documents/codes/pi/packages/durable/src/session/forks.ts:26)

**Independent copies.** `/tree`, `/fork`, Retry-before-user and fork-at-projection all return a new node in the addressed Session. Update the native transition result, App Server command routing and both clients to select `(existing sid, new node)`; preserve restored editor contents. A fork no longer appears as another Session in listing. `/clone` explicitly creates a separately deletable Session. A bounded snapshot export streams only the selected node’s visible history, effective compaction dependencies, permitted state, referenced sealed artifacts and applicable registered workspace uploads into a privately allocated destination. Rebind entry/asset references for that new Session, omit executable tasks, audits and siblings, and give the root a fresh execution epoch. On success publish the directory atomically; on a failed copy leave the source intact and clean only the proven staging allocation. Independent Clone has O(selected bytes) cost and no cross-file parent pointer. This exception follows the existing explicit independent-copy contract and applies only to Clone. [Controller commands](/home/capi/Documents/codes/rustX/src/local_runtime/session_controller/lineage.rs:124) · [Current upload lineage](/home/capi/Documents/codes/rustX/docs/session-uploads.md)

**Archive, files and deletion.** Give the owner a confined Session directory with mode 0700 and 0600 DB/files. Seal managed artifact bytes before committing the metadata that exposes them. Keep one artifact namespace under `sessions/<sid>/files/`, keyed by a confined `(producer conversation, ArtifactId)` pair. Preserve per-producer monotonic, lifetime-bounded allocation, including failed reservations, in owner documents. The key is an identity; visibility checks grant access. Authorize read by a visible reference or producing scope, even within the Session. A pointer fork reuses the immutable file. Retain the streaming hash and same-buffer verification behavior. Replace the old reservation-file seal (`RTXART01` header and format-tag check) with length and a full-file SHA-256 in the settled artifact document. For ranged inspection, hash each buffer while collecting the bounded requested segment and release it only after verifying the full digest. For streaming ZIP export, spool the exact verified bytes privately or withhold the completed archive until verified. An external equal-length rewrite still fails verification. This trades indexed range cost for one authoritative seal per artifact. Allocation/seal changes belong to the producing feature’s fences; when a tool publishes a new artifact at completion, fold its reference and ready seal into its `ConcludeTool` transaction. [Existing seal format](/home/capi/Documents/codes/rustX/crates/rustx-durable/src/artifacts/seal.rs:11) Keep private output and process-incarnation working directories distinct from immutable history. [Artifact writer](/home/capi/Documents/codes/rustX/crates/rustx-durable/src/artifacts.rs:454) · [pi host files](/home/capi/Documents/codes/pi/apps/p2/src/runtime/host-dirs.ts:40)

Uploads remain **mutable workspace files** resolved under the frozen workspace from their Session-owned batch/name. Keep claim → exclusive no-follow file creation/fsync → ready or failed, with a Session upload document and command receipt. CAS readiness only after verifying the allocation. Pending/failure records remain cleanup authority; lost response resolves by the original receipt. Same-Session branches share current upload contents. Independent Clone preflights and copies selected workspace uploads under new Session receipts. Content already embedded in managed output keeps its sealed file semantics. A prepared or orphan sealed file between FS sync and SQL commit grants no visibility; a cleanup pass holding lifetime exclusion identifies only known private staging or unreferenced sealed allocations. [Upload contract](/home/capi/Documents/codes/rustX/docs/session-uploads.md:1)

Create a fresh Session under a private staging directory, close/checkpoint and fsync it, then rename without clobber under the product ownership lock and fsync the parent. Use an externally reserved sid for retry and verify the creation identity before returning an existing result. Keep the product ConversationId reservation namespace for permanent nonreuse after deletion; it is a creation-only file, outside the turn path. A prepared ID may be consumed on rollback as today. Only a published directory is listable. Retain the product controller’s single-owner admission. Store current selection and branch visibility in the same SQLite transaction as graph changes. Reads of multiple Sessions for a list have per-Session cuts, as opposed to a single atomic catalog generation. Reuse lifecycle exclusion around publication/deletion for stable membership when needed. [Product ownership](/home/capi/Documents/codes/rustX/src/runtime/local_storage.rs) · [Previous catalog protocol](/home/capi/Documents/codes/rustX/src/local_runtime/session/catalog_commit.rs)

Archive holds Session allocation access plus one read snapshot through the stream. Include the graph, entries once, typed/redacted task and submission views, public document revisions and authorized immutable attachments. Preserve bounded output and cancellation. Capture the immutable artifact references under that snapshot and verify the same bytes exported. Retain upload metadata; the archive’s treatment of mutable external bytes must be explicit and cannot promise their historical content. Never export raw DB pages, credentials or child launch authority. Exclude superseded inspection-only members and use an unnumbered archive manifest. Long snapshots can pin the WAL; cancellation immediately releases the snapshot. Session deletion fences admission, drains writer and previews, checks physical child settlement, takes exclusive lifetime access, revalidates the deletion revision, publishes a private deleting/tombstone allocation by rename, and cleans exactly owned paths. Use its durable cleanup plan and resume it after a crash; preserve the old barrier against touching unrelated user workspace files. Hide a removed node while references remain; keep its immutable prefix/files until Session deletion. [Archive producer](/home/capi/Documents/codes/rustX/src/session_archive.rs:86) · [Deletion authority](/home/capi/Documents/codes/rustX/docs/session-deletion-ownership.md)

## Appendix D. Writer, streaming, failure and replay

1. `SessionRuntimeManager` owns the open/closing registry keyed by canonical product root plus sid. Concurrent opens join the same opening future. Root, branches, observers and the auxiliary executor clone scoped endpoints. Evicting a conversation drops only its in-memory state. Guard new opens through close so acquiring a new writer cannot race SQLite teardown. The product-controller writer flock excludes other product controllers; hold a non-inherited exclusive Session writer lock for every writable open and a distinct shared Session allocation lifetime guard for writer/readers. An exclusive deletion guard excludes both. The writer lock and lifetime guard use different file descriptions/objects. Acquiring a second writer fails closed. Readers take shared lifetime access and open the DB read-only, with no schema setup or checkpoint. Keep the writer lock through writer join/checkpoint/DB close. [Current connection/close](/home/capi/Documents/codes/rustX/crates/rustx-durable/src/sqlite.rs) · [Existing lock roles](/home/capi/Documents/codes/rustX/docs/session-deletion-ownership.md:40)
2. Keep the real child process and control/observation channels. Pass a dedicated inherited Unix stream endpoint using the existing child execution descriptor setup pattern. Bind the parent end to `(sid, child id, owning task, incarnation)`. No new service or listening socket. Use a private bounded codec for the closed command/query set, paged reads and chunked transfers under existing semantic byte limits. Stage large payloads outside the queue, enforce per-connection and aggregate byte/queue limits and reject partial transports before admission. The child never obtains SQLite writer access or a path-based authority to open one. Root dispatch restricts each request to the bound scope and drops stale incarnation calls. Child cannot issue `Fork`, Session management or parent-scoped commands. During inert preparation only startup reads of the frozen spec/empty context are permitted; activate the scoped endpoint after the owner commit. EOF cancels future admissions. In-flight accepted writes may have committed; confirm by operation identity on reattachment. Control Hello and all other wire handshakes keep their existing version checks. Physical staging rollback targets the incarnation only. [Control channels](/home/capi/Documents/codes/rustX/src/runtime/subagent/ipc.rs:19) · [Existing descriptor relay](/home/capi/Documents/codes/rustX/src/local_runtime/session_runtime_manager/execution/delegation.rs:187)
3. `mpsc` with finite capacity (start at 256 as in pi) sends jobs from all conversations. The writer takes the first ready job immediately and drains currently available jobs up to the count/byte limit; work that arrives during I/O becomes the next group. No artificial wait to fill a batch. For `[A1, B1, A2]`, `BEGIN IMMEDIATE`, read metadata once, evaluate in FIFO order using cached prepared statements on the same transaction, apply A1, then B1, then decide A2 against their resulting state. The writer can see its own prior writes. Concurrent callers cannot observe uncommitted state. Pure decisions and all domain checks finish before their job’s first SQL mutation. A refused stale claim/CAS, conflicting key, or duplicate with an existing receipt contributes zero writes, allocations, new seqs or notifications. Replay uses the original acceptance/settlement seq. Queued-edit or later status timestamps cannot replace it. Continue processing independent jobs after a domain refusal. Update metadata once if a job changed records, then one `COMMIT`. Only allocate candidate IDs/seqs for accepted decisions. With only duplicates/refusals, end the read/check transaction by rollback, with zero write commits. [Group commit semantics and bounds](/home/capi/Documents/codes/pi/packages/durable/docs/group-commit.md) · [pi batched storage](/home/capi/Documents/codes/pi/packages/durable/src/storage/sqlite/commit.ts:419)
4. Deliver accepted results and committed notifications in sequence order after successful SQL commit. Each change gets its own seq even when SQLite commits three at once. Mutable rows expose current state at read time; immutable entries and rewindable revisions preserve logical cuts within a group. Readers that require the current consistent database state see either side of the entire transaction. Event subscribers receive the individual committed changes and can build each intermediate view. Cancellation before admission does nothing. Cancellation or dropped reply after admission never aborts another caller’s job. A SQL statement error rolls back the whole group and publishes none. A commit with uncertain outcome faults/seals the Session writer, resolves all waiters with an explicit storage/unknown outcome, and permits only confirmation/reopen. Never publish provisional successes, including ones staged before a later failing SQL statement. Exact-replay receipt identity belongs in the durable records: request digest/typed original result for keyed commands in `submissions`, claim epoch/phase and terminal outcome in `tasks`, linked entry ID for assistant/tool outcomes. A stale different result conflicts. No blind resend of a model/tool effect. Confirm persisted state from a fresh snapshot with the owning writer fenced off. Per-command idempotency and the one-shot grants implement *make operations idempotent*.
5. **Preview cadence and fold.** Keep a coalesced buffer for each `(conversation, active task, epoch, producer)`; overlapping tool calls have different producer IDs. Send trailing preview deltas to the writer/observers at most once per 100 ms per producer, one request in flight. Retain only the latest bounded display value and new suffix since the last fold. Slow observers resnapshot. Limit previews to the presentation budget and expose truncation; the provider assembler still owns the complete canonical result subject to current output limits. A preview receipt means memory-only. Delta/base revision writes belong only to the existing latest-only live document for that producer; it is initialized with admission. On the next durable change **in the same conversation** fold its visible pending previews into that SQL transaction using producer offsets. An authoritative terminal replaces its preview with an idle base and writes the final entry; closes/stops the producer first. Consume pending offsets only after commit, retain holds on a domain refusal, discard stale offsets and reject updates for a closed/superseded claim. Commit failure cannot turn a preview into an acknowledged fact. Other conversations never overwrite or persist these producer buffers as another run’s output. [pi throttle and terminal fence](/home/capi/Documents/codes/pi/packages/durable/src/harness/generation.ts:754) · [pi hold eligibility/folding](/home/capi/Documents/codes/pi/packages/durable/src/session/transaction.ts:839)
6. A clean Session close seals admission, waits for admitted work/child replies, drains and stores surviving held document changes together in one final maintenance group, releases snapshots as appropriate and closes SQLite. An interrupted producer is fenced by epoch. Reopen recovers from the task checkpoint, can show only the last stored preview as interrupted and must never synthesize a final answer from it. This candidate intentionally omits pi’s independent `persistWithinMs=1000` disk timer. The 100 ms clock is the *memory flush cadence*. Elapsed time alone never triggers a SQLite write. If periodic durable progress becomes a product requirement, a stream lasting `t` seconds may need roughly `t` additional timer transactions; that alters the hard bound for long streams. [pi hold timer and close](/home/capi/Documents/codes/pi/packages/durable/src/session/session.ts:1251)

### Commit traces

Assume an existing warmed Session and conversation, one accepted input, ordinary answer, no retries, workflow/hook work, concurrent commands or forced close. Count each nonempty durable decision as a separate batch and pessimistically give every batch its own SQLite write transaction. The budget holds with zero cross-conversation grouping, and for arbitrary stream duration. SQL rows, WAL frames and physical fsyncs are different metrics. A clean shutdown of an idle settled conversation has no outstanding holds. A nonempty administrative close of an interrupted run is a separate operation.

| Commit | Text turn | Required records at the point of acknowledgement |
|---|---|---|
| T1 | `Submit` | Keyed queued input plus pending generation/run task (if idle), activity metadata. The model cannot see unplaced content. |
| T2 | `PrepareGeneration` | CAS pending claim; select/place eligible input, append user + changed system entries, set generation `running/request` with pinned model/options and context cutoff. Confirm before provider I/O. |
| — | Preview ticks | In-memory latest-only document changes, zero SQLite write transactions. |
| T3 | `ConcludeGeneration(Answer)` | Append final assistant entry with usage, finish generation and run, finish placed submissions, clear live progress; optionally place newly eligible steering into its successor here. Publish after commit. |

**Text = 3 logical batches, at most 3 SQLite write transactions (target 4, current fixture 7).** There's no separate reservation before request preparation: the scheduler may prepare the selection speculatively but dispatch requires the atomic claim. Idle queued entries retain edit/remove until T2. A busy submission does not create a competing run.

| Commit | One-tool turn | Required records/side-effect fence |
|---|---|---|
| U1 | `Submit` | Same as T1. |
| U2 | `PrepareGeneration` for request A | Same as T2; await grant before calling the provider. |
| U3 | `ConcludeGeneration(Calls)` | Assistant tool-call entry with validated proposal/ordered args, usage, waiting run, pending owned tool task and its live base. No effect yet. |
| U4 | `BeginTool` | Validate approval, cancellation and scoped owner. CAS pending→running/execute, persist effect identity, immutable args and replay class. Only the first successful dispatch grant can start execution. |
| U5 | `ConcludeTool` | Persist result and observed status/cost, terminalize tool, append canonical tool-result entry, settle round and enqueue next generation in the same transaction if last. Clear tool preview. |
| U6 | `PrepareGeneration` for request B | Claim pending generation, freeze context through committed tool result, confirm before provider I/O. |
| U7 | `ConcludeGeneration(Answer)` | Same as T3. |

**One tool = 7 logical batches, at most 7 SQLite write transactions (target 11, current fixture 13).** Pi separates scheduler reservations from preparation and intent, and separates result settlement from round handover. RustX may fold those pairs because the claim before an effect and the committed result before the next generation still bound both external calls. Parallel tools have separate task rows and completed results. For a multi-call batch, hold individual outcomes in their terminal task records and have the last `ConcludeTool` append the ordered result entries by proposal ordinal atomically, then schedule the next generation once. A prior crash leaves a recoverable waiting run, with no second execution for a completed call. [pi generation→tool commit](/home/capi/Documents/codes/pi/packages/durable/src/harness/generation.ts:1178) · [pi reference counts](/tmp/store-research-pi.md) · [rustX current counts](/tmp/store-research-rustx.md)

At each unacknowledged boundary, reopen sees the last whole SQLite group. Pending work may be claimed. A generation whose `request` claim survived may have contacted the provider; mark interrupted and apply explicit retry policy with a fresh physical request identity. A non-replayable tool whose `execute` claim survived without a result becomes `unknown`, requires reconciliation/proven termination and cannot be automatically redispatched. There is no exactly-once external side-effect promise. A known terminal result admitting the next request atomically prevents duplicate tool entries or a stranded run. The same rule applies to workflows, child seal/delivery and scheduled effects. Additional hooks, retries, compactions, background work, scheduling commands and child admission have their own causally required commits; count them separately in workload traces.

## Appendix E. Replace the old public contracts

The 283-method count measures distinct store methods. The 1,256 references include types, fixtures, identity accessors and repeated callers across traits; they are not 1,256 independent operations. The counts below are inventory at `947dea653`. Remove methods and their last callers together. Do not implement the old trait union atop the new store. [Grounded inventory by method and table](/tmp/store-domain-map.md)

| Current concern and entry point | Destination and caller change |
|---|---|
| `ConversationStore` union, `SqliteConversationStore` opens, `ConversationStoreBinding`, auxiliary/presentation handles | Manager injects `SessionStore` or a scoped `Conversation`. Replace the 26 production open sites with lifecycle-owner create/open or scope lookup. Replace `conversation_id()` forwarding with the bound domain identity. Tools, archives, schedulers and child composition stop constructing database paths. `src/durable/mod.rs` need only expose the new domain exports. |
| `CanonicalStore` (40), `ProjectionStore` (24) | Ordered typed entries carry user/assistant/system/tool results and compaction/head changes. `ContextAt`, `History`, `Fork`, compaction-install (expected head, coverage refs, summary and operation id). `src/context/compaction.rs`, conversation runtime and Session lineage stop loading or installing remapped seeds. Keep `ConversationSurface` for rendering/context logic. |
| `JournalStore` (15), `RequestStore` (11), publication (8), contribution lookup (2) | Replace ad hoc appends at `src/agent/execution/{start,step,tools,model_settlement,publication}.rs` with claims, conclude operations and `preview`. Historical model inspection reads selected model/options, cutoff, outcome and usage. Store prompt/system *changes* that affect later context as system entries. A producer/semantic contribution claim that enforces dedup has a typed task or keyed submission receipt. Source authentication and head caches disappear. |
| `ObservationStore` (121), interaction audit (3) | Current checkpoint and SSE subscriptions consume ordered commit receipts plus ephemeral preview updates. Historical detail pages read from actual entries, selected outcome entries or document revisions. `src/runtime_client/{host,projection,checkpoint,trace}` and `src/runtime/observation.rs` become the DTO adapters: strip routes/fields that demand exact request Source, show unavailable on old evidence-dependent views, recompute supported ranges/page totals. Update Web/TUI callers of removed fields. No readiness mark/write, synthetic Journal events or trace Merkle nodes. |
| Inbox (15), inbound capability (17) | Root/child/host admission passes `Submit`, edit or withdrawal, with keyed durable receipts. `PrepareGeneration` and concluders select/adopt inside the writer. Interaction/ask-user admission uses a task with bound target/provider, a request entry where audit is required, and a keyed response receipt. A shutdown seal and pending selection race through one ordered owner. |
| Auxiliary (19), generated titles | `auxiliary` task with purpose, trigger, admitted source, bounded attempts, redacted invocation, usage/uncertainty and outcome. Write new physical request identity and dispatch claim before each call, bounded by existing ordinal/retry limits. Preserve owner isolation from primary runs. Keep a title document with accepted text, provenance and manual-name precedence. Unique request key for the title source prevents regeneration after restart. Auxiliary candidate output otherwise stays with its consumer. Replace `src/runtime/auxiliary` and `src/local_runtime/session/title`; archive reads the task/outcome record. |
| Schedule (10) and scheduled workflow (13) | Rewindable schedule definition/status documents, command submissions keyed by scope and operation; optimistic generation check at admission. Scheduled tick uses occurrence identity `(schedule, scheduled time, generation)` to create a workflow task once. The workflow task references an immutable definition document revision (bytes, digest and frozen revision), parameters and accepted node/loop/branch outcomes. Run/step tasks own claim, applied effects, waits and terminal receipts, per-effect keys deduplicate on recovery. Preserve exact program binding and uncertain effect handling. `src/local_runtime/session_runtime_manager/schedule.rs`, `src/runtime/workflow.rs` and its tool path consume typed operations. |
| Hooks (18), goals and agent authority | Hook occurrence/rule/tool task records freeze input/phase/budget/claim epoch; unvetted input is a queued submission. Domain reducer checks gates and cancellation before promotion and writes resulting entry/claim with the transition. Goal changes are rewindable documents and user-visible goal entries when needed. Authority is a task/conversation-scoped frozen document reached only via capability. Runtime computes deadline checks and budget updates with the existing monotonic/cumulative budget policy; recovery uses the stored decision. |
| Background, subagent, workflow AgentRuns and Tool Plane | Task kinds for background process, owner agent, interaction and effect. Keep task→child ownership in SQL; pending/owned/running/terminal **and** separate physical settlement evidence are distinct checkpoints. Child activation/recovery uses a fresh incarnation. Registry commits child delivery as one parent submission plus terminal receipt after its physical proof; unresolved children remain deletion blockers. Execution plane retains supervision, cancellation, reaping and effect reconciliation. A successful durable write cannot prove a process died. |
| Archive, artifacts, uploads, list/switch/delete | Use the single allocation and pinned snapshot described in C. Replace `session_archive/{auxiliary,projection}.rs` and `session_ownership.rs` traversals over independent databases. Stream each retained public record once; derive branch history from the manifest graph. Move managed-output binding/registry metadata to owner documents when it is durable Session state. Keep actual workspace files, output streams and staging under their filesystem owners. |

**Disposition of the 67 event variants.** Classify every variant of `RuntimeEvent` exhaustively during caller conversion. Attempt/turn/request and execution starts/terminals become tasks; messages and model-visible contributions become entries. Stage, timer, retry, cancellation and wait decisions that affect future behavior become checkpoints (immutable outcome entries only where a historical fact itself is product data). Invocation topology, interaction settlements, background delivery, child physical proof and workflow branch/effect receipts retain distinct typed fields in their respective task/submission or entry records. Hook budgets/approval and accepted configuration/goal changes use the corresponding typed document or task. Tool progress and transient activity become held previews; display-only counters/trace decoration are folds. Never replay a task’s *current state* as a fabricated historical event. Remove the generic writeable execution Journal and its 40-plus indexes. [RuntimeEvent families](/home/capi/Documents/codes/rustX/crates/rustx-types/src/events/types.rs:255) · [Current observation and publication surfaces](/tmp/store-domain-map.md)

### Guarantees relinquished or narrowed

1. **Storage compatibility and diagnosis.** Existing per-conversation roots, incompatible record payloads and historical archives have no upgrade path or version-specific failure diagnosis. Consumers start with a fresh root. Remove all persisted format gates and diagnostic version fields, including export/sidecar wrappers under this storage boundary. Wire versions continue to negotiate with peers.
2. **Original request proof.** Lose the frozen serialized primary invocation, selected-input Merkle witnesses, request source pages/scalars/root and exact association/definition/Trace reproduction, including original hook-transformed bytes, source geometry, temporary inputs and exact historical upload path renderings. Record the actual invocation selection, cutoff and outcome sufficient to understand a turn. Rebuilding from canonical entries plus current renderer can produce different bytes. Persisted request IDs still identify one dispatch attempt.
3. **Journal replay and time travel.** Lose dense conversation-local event, inbound/ledger/surface/transcript counters as shared cursor protocols, exact replay of all 67 runtime event envelopes, every intermediate task status, historical presentation holes/frontiers and arbitrary old compound read cuts. Use Session seq plus entry ordinal, immutable entries, rewindable document histories and single pinned snapshots. Incoming idempotency, latest status and terminal proof remain durable. A disconnected subscriber may have to resnapshot.
4. **Publication.** A displayed prefix can disappear on process death; there is no 100 ms durable guarantee, per-frame durable-before-release, exact frame replay or original transient tool argument byte stream. Settled tool arguments needed to execute remain frozen. The model completion, publication terminal and accepted answer coalesce. Separate P (provider), U (released) and C (canonical) crash/audit cuts, including rejected or incomplete publication histories, are lost outside the coarse task outcome. Ordinary final settlement already coalesces these today. The tool’s durable intent remains mandatory before an external effect. [Existing publication guarantee](/home/capi/Documents/codes/rustX/crates/rustx-publication/src/lib.rs:3) · [Production exception](/home/capi/Documents/codes/rustX/src/agent/execution/model_settlement.rs:76)
5. **Inspection cost and authenticity.** Lose fixed cold lookup costs independent of history, exact raw/ranged bytes of derived source and preview views, page-by-page native witness validation, readiness watermarks, and complete audit projection at any historical cut. Supported public pages/response bytes stay bounded; scanning or decoding to produce them can cost more CPU/memory. Entry content, typed receipts and sealed artifacts retain their own integrity/permission checks.
6. **Lineage and deletion independence.** A pointer fork has the same sid, inherits stable entry identities and shares immutable backing files; the old remapped IDs, permanent separate branch database and artifact/upload copies, and ability to delete a source Session while retaining its Fork as a separate Session are gone. Hidden ancestors consume space until Session deletion. Clone retains independent storage, at a copying cost. Mutable workspace uploads can change for all nodes in the same Session.
7. **Temporal provenance and compaction.** Lose the independently frozen source `(surface revision R, observation/journal cut C)` and inherited response/turn/auxiliary witness tables. A later completion cannot enrich a historical branch at a fixed entry bound. Retain visible author, messages, compaction summary/ranges and explicit head changes; no authenticated checkpoint coverage/fingerprint ancestry or inherited Summary-generation audit closure. Auxiliary per-call outcomes, limited attempts and uncertainty survive; exhaustive globally ordered audit offsets, historical confirmations of every prior intermediate phase and inherited audit membership do not.
8. **Physical isolation and global views.** Concurrent conversations in one Session share the write queue, checkpoint, DB failure domain and WAL. Listing all Sessions no longer offers an atomic cross-Session cut of activity/metadata. A long pinned archive can grow the WAL. Cross-conversation visibility is still scoped; the file alone does not grant child or user authority. The old per-conversation ability to continue writing if the parent writer process is absent is lost.
9. **Archive and UI contract.** Exports no longer supply the old versioned layout, reconstructed requests, journal/audit/provenance streams or an exact transcript of released live frames. Give clients the new inspectable records under named members, with explicit redaction. Native/client fields or actions that relied on unavailable proofs change as part of the same slice. Database seqs and bounded receipt pages replace old locator/cursor shapes.

## Appendix F. Independently landable slices

Change a domain’s callers and authoritative writes together. Keep normal entry points working at every landing. Each intermediate commit serves new Sessions end to end. Incompatible schema steps use clean test/runtime roots per the repo’s reset policy. No runtime mode switch, mirror, read-through to the old layout, data copier for upgrades or dual-write period. Source-level changes can be large where a transition spans domains. Independent Clone is a product operation, not an upgrade mechanism.

| Unit | Atomic scope of change | End-to-end evidence for that unit |
|---|---|---|
| 1. Simplify the product contract on the working store | Convert model start/settlement to claim + entry outcome semantics on the current backend. Move context consumption and supported inspection/archive views to entry-based reconstruction. Delete exact request/Trace consumers, corresponding writes, stale tests/fields and version gates together. Coordinate with the already-in-progress version removal on this branch. | Submit text and a tool through the normal App Server, inspect public context/outcome, export, restart and continue. Verify wire Hello negotiation and fresh-root reopen. |
| 2. Shrink the per-conversation implementation before changing topology | Land vertical slices using the final record families in the existing per-conversation database and its existing transaction owner. First canonical entries/submissions/generation/tool decisions plus volatile previews; then auxiliary/title/compaction; then hooks/goals; then schedules/workflow/child effects. In each slice the transaction can update already-converted and remaining domain records atomically in the same file. Delete the replaced table family, trait methods and observation writes at the same landing. Migrated observations derive from new authority. Keep cross-file lineage materialization on the working product until graph cutover. | Each subunit runs its own ordinary workflow through entry, execution, reopen and supported inspection. Cover queued edit/withdraw and recovery on either side of intent, auxiliary budget, repeat compaction, one scheduled effect restart, hook gate and physical child proof. Count plain text/tool writes once the turn slice lands. |
| 3. Make the writer a real runtime dependency | Introduce bounded FIFO/group commit per existing file and narrow typed operations. Route the real subprocess child’s scoped storage calls to its owning parent using the descriptor lane while the controller still binds each existing file. Convert management readers to snapshots with lifetime guards. Remove direct writable constructors/close calls from composition, tools and child. | Concurrent turns, duplicate receipt after lost ACK, killed child/parent, queued CAS conflict, forced SQLite failure and archive during a running turn. Assert all committed replies correspond to recoverable rows and one physical commit can cover multiple logical seqs. |
| 4. Change physical layout and graph ownership in one product switch | Move the writer owner from a conversation allocation to its Session. New/create/open, tree/Fork/Clone, child admission/inspection, archive, delete, uploads/artifacts, catalog listing and both clients switch together. Key state by graph rows and scopes. Use pointer forks and explicit independent Clone. Remove all per-conversation DB paths, catalog graph publication, seed/remap and inherited/readiness tables. Leave only the eight-table schema. | One real Session with root, two nested forks including an inherited boundary, two children and concurrent authoring. Check one `store.sqlite`, correct before/after entries including a same-seq tie, child owner isolation, current-node restore and independent Clone after source removal. Archive at a pinned cut; delete with live-reader and unproven-child barriers. |
| 5. Verify the production cost and remove remaining scaffolding in its owning slice | Drive the normal App Server and real store traces; eliminate accidental empty, observer, catalog and setup writes in the responsible owner if measured. Update the warmed store fixture and cost documentation to compare like workloads. | Count successful outer write COMMITs, logical seqs, extended preview duration, setup/administrative commits, WAL bytes/frames and cold-read work separately, with isolated text/one-tool turns and a concurrent group. The acceptance ceilings are 4/11. Measure the proposed 3/7 and publish actual values. Compare fresh and 512-turn roots using the real turn-growth probe. |

### Evidence from this sketch

I executed the DDL against SQLite 3.45.1 with foreign keys enabled. The schema created eight tables. I inserted a root, a task-owned child, two entries in one commit, a fork between them, a later entry on the fork, and a nested fork back into the original commit. The selected entry IDs were `[4,5]` on the root, `[4,7]` on the first branch, `[4]` on the nested branch and `[]` on the owned child. The composite ownership foreign key rejected a child whose proposed owner task lived in another conversation. A duplicate live document address failed. `foreign_key_check` returned no violations.

A second in-memory SQL exercise performed the successful turn transitions in separate outer transactions, updating metadata, tasks, entries, submissions and live/Session documents. SQLite’s statement trace counted **3 COMMITs for text and 7 for one tool**, excluding bootstrap. The final states had two/four canonical entries respectively, terminal tasks and no dangling foreign keys. This validates the proposed transaction grouping on the schema. Provider integration, cache behavior, cross-process failure recovery, lock throughput and actual rustX I/O require the landing checks above. Current working-tree edits are concurrent; baseline counts and table inventories refer to the supplied `947dea653` research. [rustX inventory](/tmp/store-domain-map.md) · [pi inventory](/tmp/store-research-pi.md)
