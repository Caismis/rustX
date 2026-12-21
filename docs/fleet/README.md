# Fleet architecture

**Status · Draft for implementation review.** This document records the agreed first release, its rationale and outstanding engineering decisions. It describes proposed behavior. [Native architecture](../architecture.md) and [runtime invariants](../invariants.md) remain authoritative for existing behavior. No Fleet protocol version, detailed table schema or tool schema is assigned here.

**Reading guide.** “Must” describes a release requirement. “Candidate” identifies an implementation to evaluate. “Open” identifies a decision or proof still needed. “Deferred” records a deliberate scope boundary.

- [Scope and ownership](#scope-and-ownership)
- [Identity and lifecycle](#identity-and-lifecycle)
- [Authority and topology](#authority-and-topology)
- [Creation and professional environments](#creation-and-professional-environments)
- [Discovery, coordination and context](#discovery-coordination-and-context)
- [Publication, delivery and recovery](#publication-delivery-and-recovery)
- [Supervision and resource management](#supervision-and-resource-management)
- [Future reuse and recovery](#future-reuse-and-recovery)
- [Decision record and open work](#decision-record-and-open-work)
- [Implementation phases](#implementation-phases) and [detailed delivery plan](implementation-plan.md)
- [Verification and release gates](verification/README.md)

## Scope and ownership

A Fleet coordinates independent Root Sessions under one App Server. A user can assemble an existing team, ask a Root Session to assemble one in place, or change membership while work continues. Members keep their own Conversations, models, tools, permissions, Subagents and Workflows. A member can continue working independently after departure. Short-lived delegated work within a Session still uses native Subagents.

The design starts with the minimum facts needed to coordinate work. Established systems provide useful precedents. Each mechanism must also fit rustX's actual admission, persistence and recovery contracts.

```mermaid
flowchart TB
    User[User or client] --> API[App Server]
    API --> Control
    API --> Native
    subgraph Control[Fleet control plane]
        Team[Fleet and Run] --> Roster[Membership and topology]
        Roster --> Auth[Collaboration authority]
        Auth --> Board[Board and messages]
        Auth --> Spawn[Spawn coordination]
        Team --> Tasks[Shared tasks]
    end
    subgraph Native[Native owners]
        WM[Workspace management] --> SM[Session management]
        SM --> RT[Root Session execution]
        Inbox[Durable Inbox] --> Ledger[Conversation ledger]
        Ledger --> Context[Context engine]
        Context --> RT
        Permission[Native permission review] --> RT
    end
    Roster -. binding exclusion .-> SM
    Spawn --> WM
    Spawn --> SM
    Board --> Inbox
    Auth -. verified provenance .-> Permission
```

| Owner | Authoritative facts and responsibilities |
| --- | --- |
| Fleet | Team identity, name, active Run, Run history, member limit, membership history, directed edges, Board, shared tasks, coordination requests and their outcomes |
| Native Session and Conversation | Session settings, exact Conversation lineage, Inbox receipts, accepted input, canonical history, execution, Todo, Goal, native approvals and delivery cards |
| Native Workspace management | Registered paths, managed instances, template eligibility, creation provenance, use and deletion constraints. Users retain control of their project files |
| User ProductRoot | Scheduler definitions, revisions, targets and dispatch claims, even when created from a member Session |
| App Server and clients | Typed requests, observation and user controls. Client focus, attachment or disconnect never confers authority or defines membership |

Native owners expose narrow operations for binding exclusion, trusted inbound admission, permission evidence and resource creation. They need no knowledge of Board layout, team strategy or task progress. An App Server check alone cannot protect a native operation also reachable through other entry points.

One Fleet SQLite database under each ProductRoot owns all Fleets in that root. It stores Runs, Memberships, edges, the Board, tasks, reservations and command outcomes. A unique index on `SessionId` across effective Memberships includes stopped Fleets and excludes departed members. Native catalog publication and Conversation SQLite commits remain separate.

## Identity and lifecycle

```mermaid
erDiagram
    FLEET ||--o{ RUN : opens
    FLEET ||--o{ MEMBERSHIP : records
    SESSION ||--o{ MEMBERSHIP : joins_over_time
    SESSION ||--|{ CONVERSATION : owns
    WORKSPACE ||--o{ SESSION : hosts
    CONVERSATION ||--o{ MEMBERSHIP : binds_over_time
    MEMBERSHIP ||--o{ EDGE : sends_along
    MEMBERSHIP ||--o{ EDGE : receives_along
    FLEET ||--o{ TASK : owns
    RUN ||--o{ MESSAGE : publishes
    MESSAGE ||--o{ FILE_REFERENCE : carries
```

The diagram includes historical relationships. The following constraints apply to **current** relationships.

1. A Session has at most one effective Membership across all Fleets, including stopped Fleets. Enforce uniqueness on `SessionId`. Joining again allocates a fresh `MembershipId`.
2. Membership fixes `(FleetId, MembershipId, SessionId, ConversationId)` for its entire lifetime. Delivery uses the exact Conversation. Never redirect a retry to the currently selected branch.
3. Membership excludes branch creation, branch switching, deletion of the bound Session or Conversation, and deletion of a Workspace still in use. Native entry points must serialize these operations against joining. Reading history, continuing ordinary work and independent Session Fork remain available. Fork creates new Session and Conversation identities and inherits no membership. A fork may supply initial context for Spawn subject to native Fork constraints.
4. Residency and client attachment are independent. An unloaded member retains membership and consumes one slot. [Runtime residency](../runtime-residency.md) permits only one writable resident Conversation per Session. Cold acquisition must resolve the exact binding or fail safely.
5. One active `RunId` means collaboration is open. Each Start allocates a fresh ID. A stopped Fleet has none. Never reuse a Run or Membership identity as a later grant.

```mermaid
stateDiagram-v2
    [*] --> Stopped : Create
    Stopped --> Running : User starts a new Run
    Running --> Stopped : Stop or Stop All
    Stopped --> Deleted : Delete
    Running --> Deleted : Close collaboration and delete
    Deleted --> [*]
```

Running says nothing about progress. All Sessions may be unloaded, idle, busy with unrelated work or in error. No aggregate Idle, WaitingPeer, Paused, Stalled, Completed or Failed state drives the control plane. Operational failures still require diagnostics.

| Operation | Fleet effect | Native effect |
| --- | --- | --- |
| Start or Restart | Open a fresh Run, retain members, topology, tasks and history | No replay or automatic wakeup |
| Stop | Close admission, resolve competing commits, invalidate old grants and Fleet approvals, cancel unaccepted deliveries | Keep accepted work, execution and native approvals |
| Stop All | Perform Stop and capture the member targets at the operation boundary | Request native interruption for each selected member. Report success, pending, failure or uncertainty per target. Never interrupt a replacement execution on retry |
| Leave or Retire | End the specified Membership and its incident edges, cancel unaccepted deliveries **to** it, release unfinished assignments | Keep Session, files, accepted input and current execution |
| Delete Fleet | User may delete from either state. Close collaboration, settle outstanding operations, release all bindings and remove Fleet-owned records including Board, tasks and Run history | No cascade to native resources or accepted work |

Stop All follows native interruption semantics for children and background jobs. It does not erase user queues, disable schedules, delete Goals or promise permanent inactivity. A stop request and a confirmed interruption are distinct facts.

### Binding and commit order

**Join.** Serialize by Session in the native lifecycle owner. Under that protection verify the requested Conversation is the current, unarchived node, the Session is live, and no other node is resident or claiming residency. Wait for a conflicting transition to settle and revalidate, or reject. Retain protection through the Fleet commit. Apply the same checks to Invite and Spawn. Restore binding exclusion before reopening native writes after a crash.

**Native operations.** Protect [branch publication and selection](../../src/local_runtime/session_controller/lineage.rs), [deletion](../../src/local_runtime/session/deletion.rs) and [archive_thread](../../src/local_runtime/session_runtime_manager/sessions.rs) against Join. Reject archiving the bound node. Acquire exclusion before Switch unloads the old incarnation and keep it through selection. Recheck at branch publication and deletion commit even after successful preparation or preview. A committed deletion bars Join throughout cleanup.

Every writable [load](../../src/local_runtime/session_runtime_manager/lifecycle.rs), including [thread/resume](../../src/app_server/connection.rs) by Conversation ID, initialization retry and replacement, must check the exact binding at residency claim. An earlier catalog lookup is insufficient. Permit unload and subsequent load of the same Conversation. Coordinate with native storage-only access and retirement. Preserve read-only access to other nodes and independent Fork. Enforce these rules below client routing.

**Closing collaboration.** Serialize each delivery lane through acceptance. Before admission the dispatcher obtains a commit right for the exact Fleet, Run and recipient Membership, pinned to its Session and Conversation. An owner independent of the requesting client retains that right until the native write outcome is known or further writes are provably impossible.

1. Stop closes admission for the Run. Leave and Retire close the departing target and its live grants. Delete closes the entire Fleet. Record the closing intent durably so recovery continues the operation before admitting conflicting work.
2. Drain or fence outstanding writers. Reconcile uncertain results against the original Inbox after fencing. Cancellation, timeout and a failed lookup cannot establish absence. Keep unresolved closure visible and pending.
3. Commit closure, affected binding and task changes, and the command outcome together in Fleet SQLite before acknowledging success. Earlier accepted inputs survive. No late acceptance is possible. For Fleet deletion, resume physical cleanup from the durable deletion decision. Follow the [native deletion precedent](../session-deletion-ownership.md) while leaving Session files untouched.

**Lock order.** Acquire necessary Session protections in stable Session ID order before Fleet writes. Never acquire Session protection from a Fleet transaction. Keep registry mutex sections short and synchronous, with no database work, I/O or waits. Release Fleet transactions before waiting for Conversation SQLite, cold load, shutdown or writer settlement. Keep the logical commit right through native admission without holding those locks.

**Command identity.** Give every retryable mutation a stable caller-scoped operation identity and compare its semantic payload on reuse. This includes lifecycle changes, membership and edge edits, task changes, publication and resource creation. A retry reconciles the original outcome without a second effect. Conflicting reuse fails. Revision checks protect against a different operation based on stale state. Neither an operation ID nor a historical receipt grants fresh authority. After deletion, reject stale work without recreating its owner.

## Authority and topology

The first release supports peers, a hub with spokes, and mixtures of both. A user may configure the initial graph or approve later changes. The same Fleet may move between these patterns over time. A Creator records origin. A Coordinator describes work. Neither conveys administrative rights. A disconnected graph, isolated members and zero in-degree or out-degree are legal. Removing a member never removes its recruits or adds edges. Show affected relations and connectivity changes before approval. Repair requires an explicit authorized edit.

```mermaid
flowchart LR
    A[Coordinator] <--> B[Designer]
    A <--> C[Reviewer]
    B <--> D[Spawned specialist]
    E[Isolated member]
    B -. publishes .-> P[Public Board]
    P -. on-demand read .-> E
```

Here E can read B's post. B cannot wake E or delegate directly to E. The Board offers no private messaging guarantee. A visible file path also discloses that path to all members.

**Delegation.** When the user puts differently privileged Sessions in a Fleet and authorizes communication, the permitted direction includes delegation across permission levels. A `plan` member can ask an existing `full_access` peer to work. The receiver uses its own effective native policy, including explicit `ask` and `deny`. No permission intersection or additional privilege comparison applies to this message. Creating a higher-authority actor requires a separate decision.

**Operation matrix.** Agent operations are Root-only. Subagents and Workflow Agents receive no Fleet management grant. Ordinary collaboration is available in all three modes under its own tool classification and effective resource constraints. Privileged always requires human approval, including under `full_access`. Approval must use a path that supports the decision, respecting [Code Mode restrictions](../permission-modes.md).

| Operation | User | Root Agent |
| --- | --- | --- |
| Create a Fleet | Allowed | Eligible independent Root may create and join in place under native tool policy. It may request user activation during creation |
| Start or Restart | User decision | Cannot activate independently |
| Stop | Allowed | Privileged |
| Stop All or Delete | User only | Forbidden |
| Discover team, inspect cards, read Board and tasks | Allowed | Current member during an active Run |
| Publish a message | Running only, as User | Ordinary, subject to outgoing edges and current authority |
| Shared task operations and own supplemental description | Allowed | Ordinary, subject to [task permissions](#shared-work-records), no implicit delegation |
| Spawn | Allowed | Creation matrix below |
| Invite an existing Session, Leave, Retire, change another member's duties, edit topology or member limit | Allowed | Privileged |
| Direct input to a Session | Native user action regardless of Fleet state | No impersonation of human input |

A stopped Fleet retains its bindings. Users can manage retained relationships. Agent collaboration requires `FleetAuthority = (FleetId, RunId, MembershipId)`. Approval binds the exact operation and parameters, caller, Run and applicable target identities, including the target Membership or exact Session and Conversation for Invite. Revalidate at commit. An approval for a previous incarnation never authorizes a replacement. Keep historical delegation evidence after reception while rejecting fresh collaboration under expired grants.

## Creation and professional environments

A user may start with existing Sessions. A Root can create a team in place, invite existing Sessions or recursively spawn new Roots. Static and autonomous teams use the same mechanisms. Initial collaboration does not require a template service.

**Membership changes.** Invite binds an existing Root in place, retaining its native configuration, history and working directory. Leave ends the caller's own membership. Retire removes a specified member. Neither implies interrupt, deletion, reassignment of recruits or restoration of a former configuration. A user may also change membership while the team is stopped. Capacity and native binding exclusions still apply. A departing member can join another team only after release commits.

**Spawn intent.** The proposed fields are `name`, `brief`, optional `workspace`, `model`, `profile` and `approval_mode`. A profile selection must be valid for native Root creation. A Named Subagent Profile cannot be applied to a Root. Model selection may include a native reasoning level. Workspace inheritance means reuse of the directory and its configuration baseline. Resolve effective capabilities through native creation rather than blindly copying creator-specific Session overrides, approvals or trust. A template's eligibility alone cannot authorize a higher effective mode. Keep context selection independent of Workspace selection. Native Session Fork is an allowed context source where the native Fork contract permits it. It conveys no authority, does not copy the working directory and cannot bypass cross-Workspace reference restrictions. The precise combinations supported by the creation API remain open.

| Workspace source | Effect |
| --- | --- |
| `inherit` (default) | Use the creator's existing Workspace, including its current files |
| `existing(workspace_id)` | Use a selected eligible registered Workspace in place |
| `template(workspace_id)` | Request a new independently identified Managed Workspace initialized from native environment resources |

Fleet may submit authorized structured inputs **only at creation**. Native resolution applies Builtin → User → Workspace → Session precedence. Fleet cannot rewrite an existing Session's `session_config` through App Server, modify an existing project's `rustx.toml`, submit arbitrary TOML or inject arbitrary MCP servers. Users retain native configuration controls. No rollback of configuration is needed on departure. The Session's reserved working directory remains fixed. See [configuration](../configuration.md) and [native capture](../../src/local_runtime/configuration/capture.rs).

| Creator's effective mode | Target `plan` | Target `automatic` | Target `full_access` |
| --- | --- | --- | --- |
| `plan` | Allow | Approve | Approve |
| `automatic` | Allow | Allow | Approve |
| `full_access` | Allow | Allow | Allow |

Compare the actual resolved target mode even when omitted in the request. Native denials and independent trust checks still apply. The default initial edges connect only creator and recruit in both directions. No inherited edges or automatic Coordinator connection. Extra edges require approval. Combine all required approvals for the proposed Spawn into one all-or-nothing decision. Recheck material changes before commit.

```mermaid
sequenceDiagram
    participant A as Creator
    participant F as Fleet
    participant N as Native resource owners
    participant U as User
    A->>F: Spawn with stable operation identity
    F->>N: Resolve environment and effective authority
    opt Escalation or extra edges
        F->>U: Request one decision on the complete proposal
        U-->>F: Approve or reject
    end
    F->>F: On approval or ordinary allowance reserve capacity
    F->>N: Ensure Workspace and Session by operation identity
    N-->>F: Return exact identities and resolved facts
    F->>F: Revalidate caller, Run, target and binding exclusion
    F->>F: Commit Membership, initial edges and result together
    F-->>A: Return existing or new committed result
```

**Capacity and retries.** `max_active_members` is the sole Fleet business budget in release one. Effective memberships plus outstanding reservations must fit it. Count idle and unloaded members. Spawn and Invite compete atomically for the same capacity. Never lower the limit below occupancy. Avoid holding a reservation during unbounded human deliberation. A lost reply must not create another resource. Reconcile by stable operation identity, revalidate before binding, and release failed reservations. Stop, creator departure or deletion can prevent a pending binding. Retain already committed native resources with their origin, even after a failed bind. Clean incomplete private staging through its native owner.

### Workspace instantiation

Workspace management owns registration, discovery, instantiation, retention and deletion. Users can instantiate an environment without a Fleet. Track `WorkspaceId`, path, `kind` (`user` or `managed`) and template eligibility independently. The initiating user Workspace and user-registered Workspaces are candidates by default. Managed instances require explicit user publication before becoming candidates, including when initiating another Spawn. Keep managed paths independent of Fleet and member identities. Record source Workspace identity when available as historical provenance. An instance has no live dependency on later edits to its source.

The filesystem owner creates the instance within the same local or bound Execution Environment as its source. Reject cross-environment copies. A registered Client path need not exist on the Server. Preserve [native source precedence](../configuration.md) by copying only authored Workspace resources, never merged User or Session values.

| Allowed source | Treatment |
| --- | --- |
| `rustx.toml` | Parse and validate native types before copying. Reject literal credentials. Removing a required Provider field or dropping a shadowing definition could change effective behavior |
| Root `AGENTS.md` | Copy only the Workspace instruction file |
| `.agents/skills/`, `.agents/agents/`, `.agents/workflows/` | Copy supported definitions and complete reviewed Skill bundles including scripts and references |
| `.agents/mcp.toml`, `.agents/hooks/`, `.agents/plugins/` | Copy native declarations and definitions only. Resolve plugin packages and dependencies independently at the destination |

Exclude all other paths, including `.agents/tools/`, project files, Git state, caches, writer metadata, history and grants. Reject unsafe links, special files, escaping or unsafe absolute references, embedded credentials and unreviewable dependencies with redacted diagnostics. Check the files actually staged and reject source substitution during copying. Template publishers must review free-form text and bundled scripts for secrets and project data. Field validation alone cannot establish their contents.

Before use, rerun [native capture](../../src/local_runtime/configuration/capture.rs) at the destination. Diagnose missing dependencies and block launch on unsafe or unintended changes to the effective configuration. Check Product Host authorization, User hook grants for the destination and execution digest, MCP transport and tool contracts, Client credential permissions and plugin policy independently. There is no blanket Workspace trust grant. Never resolve secrets into the copy.

Reserve a caller-scoped creation `operation_id` and one destination before staging a blank or derived instance. The native Workspace owner records the destination and registration result durably. Recover by key before allocating again, including after publication or registration with a lost reply. Reject mismatched requests. Clean up only proven private incomplete staging. Later source edits or removal cannot change a committed instance.

## Discovery, coordination and context

### AgentCard and tools

A member can discover the entire roster, including disconnected members. Candidate query surfaces are `fleet_info` for self and team identity and `fleet_peers` for `list` and `describe`. The short list shows names, duties, native status and communication relationships. The detailed card combines three sources.

| Source | Fields | Trust and lifecycle |
| --- | --- | --- |
| Workspace declarations | Root `[agent].description`, Skill and Workflow descriptions | Reusable professional baseline for template discovery |
| Native Session | Effective Skills, Workflows, model, reasoning level, permission mode and observed status | Use the effective [capability snapshot](../../src/capabilities/snapshot.rs) when available. Distinguish unavailable facts from empty capabilities |
| Membership | Name, Membership ID, team duties and supplemental user or Agent description | Explicit claims cannot grant tools or override policy. Keep through Stop and remove from the current directory on departure |

Use the same descriptive fields (Root description, Skills and Workflows) for template discovery and member discovery. A prospective environment describes its declarations. An existing member reports what is effective in its Session. Keep capability visibility separate from reachability, including for isolated members.

Cards exclude private history, credentials, full tool schemas, System Prompt, default disclosure of absolute Workspace paths and inferred long-term experience. No additional model call, dedicated card editor or persistent copy of dynamic capabilities. Recompute when native changes take effect. A different membership has its own team description.

Candidate Root tool vocabulary follows the operations below. Keep App Server commands and tool calls on the same authorization and recovery paths. Tool names and grouping are provisional.

| Intent | Candidate surface | Effect |
| --- | --- | --- |
| Discover | `fleet_info`, `fleet_peers` | Inspect identity, roles, visible capabilities and authorized edges |
| Communicate | `fleet_post`, `fleet_board_read` | Publish or page through public records. Only addressed delivery wakes a receiver |
| Coordinate | `fleet_task` | Maintain shared progress without starting an execution |
| Assemble | `fleet_create`, `fleet_spawn`, `fleet_invite` | Establish a team, create a Root or bind an existing one |
| Reorganize | `fleet_leave`, `fleet_retire`, topology and settings edits | Change explicit relationships under approval |
| Close | `fleet_stop` | Request a privileged close. Start, Restart, Stop All and Delete remain user decisions |

### Shared work records

A Fleet Task records a piece of work, its current assignee if any, and reported progress. Persist `FleetId`, `TaskId`, title, description, creator (`User` or originating `MembershipId`), `assignee: Option<MembershipId>`, `progress: Option<String>`, status, revision and timestamps. Tasks persist across Runs. Use exact Membership identities for all member checks. Rejoining the same Session cannot recover rights from an earlier Membership.

```mermaid
stateDiagram-v2
    [*] --> Pending : Create
    Pending --> InProgress : Claim or assign
    InProgress --> InProgress : User reassigns
    InProgress --> Pending : Release or assignee leaves
    InProgress --> Completed : Complete
    Pending --> Completed : User completes
    Pending --> Cancelled : Cancel
    InProgress --> Cancelled : Cancel
    Completed --> [*]
    Cancelled --> [*]
```

`Pending` means unassigned. `InProgress` records a current assignment even if the Session is idle. `Completed` and `Cancelled` are terminal. Preserve their historical attribution and create a new task for follow-up work. Release keeps the work available. Cancellation ends it.

**Task permissions.** Only members can be assignees. Users can assign or reassign open work to any current member of the same Fleet without an edge, release assigned work, and complete or cancel any open task, including while stopped. Users can edit open work. Members require a current grant in the active Run. The table applies to open tasks unless stated otherwise.

`progress` starts empty and holds the latest bounded text report. The current assignee may report progress on assigned work. A report replaces the previous value and advances revision and timestamp without changing status. Retain it through reassignment, release and terminal transitions. It confers no ownership.

| Operation | Member rule |
| --- | --- |
| Read or create | Read all tasks, including terminal records. Create unassigned work |
| Claim for self | Only an unassigned `Pending` task |
| Assign to another member | Only an unassigned `Pending` task and a current target in this Fleet with a direct outgoing edge from caller to target |
| Reassign assigned work | User only, even if the caller created the task |
| Edit title or description | Only the creator while unassigned. Once assigned, only the user may change these fields |
| Report progress, release or complete | Only the current assignee |
| Cancel | Only the creator while unassigned, or the current assignee |

**Atomic changes.** In the same Fleet write transaction, verify current access to the result and look up the caller-scoped `operation_id` before checking `expected_revision`. Return the original outcome on an identical retry, reject changed payloads and disclose nothing to a caller who lost access. Create uses a stable operation identity. Every subsequent caller mutation, including user changes, claim, assignment, release, completion and cancellation, must supply `expected_revision`. Check scope, current authority, operation-specific permissions, state and revision in the same SQLite write transaction. Use a conditional update for claim and assignment matching Fleet, task, revision, `Pending` and a null assignee. Commit the task changes, timestamp, revision increment and operation outcome together. A generic edit cannot bypass a transition guard.

Exactly one contender can change a given revision. Reject stale writes without overwriting the winner. Return the latest authoritative task snapshot to a caller still entitled to read it. A denied or missing target must not disclose inaccessible data. The caller reviews the result before issuing a new change. Reconcile an uncertain retry by operation identity before considering a fresh mutation.

Removing an edge after assignment leaves the assignment intact. Leave or Retire atomically returns all unfinished work held by that Membership to `Pending`, clears the assignee and advances each affected revision and timestamp. Stop alone preserves assignments. An old completion request cannot overwrite a release or a later claim.

Task edits never grant execution authority, wake members or synchronize Session Todos. Send a normal authorized message with a task reference to request action. Completion is a progress report. No required assignee, deliverable, acceptance workflow, dependency DAG, deadline, automatic dispatch or automatic team completion follows from it.

### Four uses of context

| Use | First-release representation |
| --- | --- |
| Working memory | Native Conversation input, including adopted messages and native compaction |
| Persistent working material | Native Workspace files managed by the Agent or user. Multiple Sessions may share them |
| Deliberately shared context | Public Board, messages, tasks and structured file references |
| Recognized milestones or deliverables | No Fleet-level artifact system. Native Session delivery cards continue to serve users |

These uses overlap. They do not require four stores. A message may carry `files` containing an absolute `path` and optional `description`. Resolve member-relative paths against the sender's Workspace at publication. User posts require absolute paths because User has no implicit Workspace. Never infer them from the receiver's working directory. Persist the reference with the message and read the file only on demand through native tools. No copy, hash, snapshot, retention grant, virtual namespace or implied permission accompanies it. The receiver may see newer contents, a missing file or an inaccessible path. A shared App Server usually permits common host paths but cannot guarantee reachability. Use separately named iterations or explicitly copy a needed input. Native working directories provide no general confidentiality boundary.

Prefer native `UserContentBlock` representations at the receiving boundary. Carry structured datasets such as JSON as file references where appropriate. Keep the structured reference on the Board even if the model receives a readable path. No separate Fleet Part hierarchy, audio or video transport, automatic attachment import, or artifact submission is required. A future Fleet artifact would represent an explicit team milestone or deliverable with separate submission authority. Existing Session delivery cards do not imply such recognition.

### Input and evidence

```mermaid
flowchart LR
    Post[Authorized post] --> Board[Board commit]
    Board --> Inbox[Trusted native admission]
    Inbox --> Ledger[Canonical adoption]
    Ledger --> Freeze[Frozen request]
    Freeze --> Model[Model]
    History[Board or card query] --> Result[Tool result]
    Result --> Freeze
    Human[Direct user input] --> Inbox
```

Ordinary Fleet input retains `UserSource::Fleet` and native `InboundKind::Message`. A direct human turn remains Human, including from a Fleet view while stopped. Do not mirror ordinary private turns to the Board. Store enough information in the receiving Session to read the message after Fleet deletion, including original team and sender names and IDs, Run, message identity, body and file references. Historical provenance survives name changes.

| Fact | Source and lifetime |
| --- | --- |
| Historical provenance | Preserve the sender and original identities with the native message. Fork may display this history |
| Verified task evidence | Trusted Inbox admission atomically binds Fleet, Run, sender principal, Board message, recipient Membership, Session, Conversation and native message ID. Only canonical adoption in that original Conversation can establish task evidence. Accepted work can continue after Stop, departure or Fleet deletion |
| Live collaboration authority | Bind the original Attempt grant to the exact Fleet, Run and Membership. Revalidate at tool execution and commit. Join, Restart or rejoin cannot grant an old Attempt new authority |

A `UserSource::Fleet` tag, correlation string, Board read, summary, task edit or copied text alone proves no delegation. Verify the native association in [permission evidence](../../src/runtime/permission/task.rs), [live request preparation](../../src/agent/execution/request.rs) and [recovery](../../crates/rustx-durable/src/recovery_frontier.rs). Use the same adoption order everywhere. The latest ordinary Human input wins. Otherwise retain the existing task or select the first verified delegation. Preserve independent scheduled claims. Fleet input, including a User Board post, never establishes Human-only Schedule or Goal authority.

Recover evidence from original canonical facts across steering, compaction and process restart. Fork inherits neither executable delegation nor Fleet grants. Keep roster, Board and tasks out of the stable System Prompt. Apply tool changes at native capability refresh boundaries. Preserve [frozen requests and retries](../../crates/rustx-durable/src/sqlite/request/document.rs), including their input and catalog. A later request may have a changed catalog. A visible stale tool must still reject expired grants.

## Publication, delivery and recovery

Handoff and ongoing work use asynchronous native input. A member can finish its turn after sending a request. A later reply can start another Attempt or enter an active Conversation at a safe boundary. Do not hold a model call, require a reply, or park Code Mode while waiting for a peer.

**One durable owner per fact.** The Board records publication. The target's Durable Inbox records acceptance. The native ledger records adoption. No dedicated `fleet_deliveries` or second outbox table is required for this contract. Reliable acceptance does not promise model consumption, task completion, exactly-once external effects or the continued availability of a referenced file.

### Visibility and ordering

- Every current member can read the public Board during collaboration, including messages addressed to other members and earlier Runs. While stopped the Board is read-only for users. Reject all new posts, including untargeted posts and mentions. Direct Human turns remain available in member Sessions. A mention routes active delivery. It does not restrict visibility.
- Joining starts at the current Board head. No history replay, generated summary or inherited backlog. Query history and tasks on demand. Provide a `brief` or an explicit handoff message where needed.
- Every post requires the active Run. The sender principal is either `User` or a specific `MembershipId`. User may target any current member. For members validate sender membership and directed edges. Atomically persist the stable operation identity, message identity, immutable payload, publication order and exact recipient bindings. Expand `@all` once over eligible recipients. Joining later never changes that set. A sender leaving or an edge disappearing after publication does not retract a valid post.
- Until acceptance, the original Run and **target** Membership must remain valid. Stop, target departure and deletion prevent further acceptance under those identities. Rejoining or restarting creates fresh identities. Already accepted messages continue under native ownership.
- Within `(RunId, sender principal, recipient MembershipId)`, preserve Board publication order at native acceptance, including overlapping broadcasts. User has a separate lane even when posting from a member view. No global delivery order across senders or targets. This ordering does not serialize model execution, responses or side effects.

```mermaid
sequenceDiagram
    participant A as Sender A
    participant F as Board and dispatcher
    participant B as Inbox B
    participant C as Inbox C
    A->>F: Publish M1 to B and C
    A->>F: Publish M2 to B
    F->>B: Accept M1 under stable key
    B->>B: Commit M1
    Note over F,B: Reply lost and dispatcher restarts
    F->>C: Deliver M1 independently
    F->>B: Look up M1 acceptance
    B-->>F: Existing receipt
    F->>B: M2 may now commit
    Note over F,C: No need to wait for C to finish work
```

Candidate FIFO implementation. Index unsettled Board posts by Fleet and publication sequence. Scan bounded pages in order, tracking blocked sender and recipient pairs across pages. Resume fairly so a permanently unavailable target cannot starve later independent lanes. Resolve each earlier **target** receipt or permanent cancellation before allowing a later acceptance. Serialize competing scans of that lane through commit. Never use a whole broadcast's `settled` bit as proof that a specific recipient is still pending. An unavailable B can delay later A-to-B traffic without blocking A-to-C. Prove this with multiple messages before shipping.

### Commit and retry contract

1. **Publish once.** A retry of the same operation must return its prior result within the owning lifetime. Reject conflicting reuse. After deletion reject stale requests without resurrecting the Fleet. A fresh message ID on ambiguous retry defeats receiver deduplication. Resolve retries against the frozen original fan-out, not today's roster.
2. **Address once.** Use the original Conversation plus a deterministic correlation such as `fleet:<fleet_id>:<run_id>:<message_id>:<target_membership_id>`. Reserve that namespace for trusted producers. Validate uniqueness and encoding. A native `MessageId` belongs to the receiver's sequence domain and differs from the Board ID.
3. **Receive through one native path.** Reconcile any prior uncertain admission before retry. Keep target eligibility protected through native commit. The Inbox atomically allocates sequence, persists input and correlation. It can queue or atomically accept, adopt and begin an Attempt. If already accepted, do not resubmit or wake again. Native activation handles pending work even without client attachment.
4. **Settle once all targets are terminal.** A target is terminal if a durable receipt exists or its original eligibility is permanently lost. Receipt wins when both apply. Only then may `settled = true` be committed. A false bit can lag actual completion. It is a recovery optimization, never a receipt. A transient load or lookup failure provides no proof of absence.
5. **Recover from facts.** Reopen scans unsettled records. Cold access respects residency and native deletion fences. Ensure prior physical writes are closed before trusting a negative lookup. Diagnose persistent failures and conflicts. Do not guess success, silently drop later messages or replay uncertain side effects.

```mermaid
flowchart TD
    Scan[Unsettled message and frozen target] --> Receipt{Native acceptance known?}
    Receipt -->|Yes| Done[Target terminal]
    Receipt -->|Unknown| Retry[Reconcile or retry later]
    Receipt -->|Proven absent| Valid{Original Run and target valid?}
    Valid -->|No| Done
    Valid -->|Yes| FIFO{Earlier deliveries resolved for this lane?}
    FIFO -->|No| Retry
    FIFO -->|Yes| Commit[Guard admission through Inbox commit]
    Commit -->|Confirmed| Done
    Commit -->|Unknown or temporarily refused| Retry
    Done --> All{All frozen targets terminal?}
    All -->|Yes| Settle[Mark Board message settled]
    All -->|No| Scan
```

The flow describes a live target store. Where a target has permanently departed and its native history was explicitly deleted, exclude any late write and terminate retries without fabricating a receipt. Permanent per-target audit after native history deletion would require a separate retention requirement.

### Crash cuts

| Durable cut at failure | Recovery |
| --- | --- |
| Before Board commit | Never deliver. The caller reconciles the operation ID |
| Board committed, caller lost reply | Recover the original post, order and recipients |
| Target prepared, no receipt | Repeat eligibility and FIFO checks after fencing the old writer |
| Native acceptance committed, reply lost | Query the same correlation even if no pending row is visible |
| Pending adopted before dispatcher recovery | Canonical adoption cannot trigger a second delivery |
| Some targets accepted, others outstanding | Resolve each independently. Never settle on the first success |
| All terminal, Board update interrupted | Repeat the terminal check and finish settlement |
| Close races a native commit | A commit ordered before close survives. No new acceptance after successful close |
| Restart or rejoin before recovery | A new identity cannot validate an old target |
| Delete committed, physical cleanup interrupted | Resume cleanup, preserve native history and reject stale work |

The [native admission implementation](../../src/runtime/conversation_runtime/admission.rs) currently passes `None` for ordinary sourced correlation and stamps attempts with the local clock. [SQLite Inbox](../../crates/rustx-durable/src/sqlite/inbox.rs) compares source, kind, content and timestamp on correlated retries. Appending a key alone would allow conflicts on a new timestamp. Keep Board publication time separate from the first native acceptance timestamp. For trusted Fleet retries verify the immutable sender, target, intent and content, reuse the stored timestamp and return the original queued or adopted receipt without waking or starting an Attempt. Preserve other producers’ checks. Extend `lookup_inbound` beyond ID and sequence to validate the original association and distinguish conflicts, absence and unavailable storage. The [unique index](../../crates/rustx-durable/src/records/sql.rs) scopes correlation by Conversation and channel. [Pending mutations](../../crates/rustx-durable/src/inbox.rs) restrict user edits and removals to eligible Human input. Preserve these boundaries.

## Supervision and resource management

**Optional supervision.** A user can assign a regular Root Session to review public work periodically. Use an authorized native [Schedule](../scheduler.md) targeting `this_session` with a prompt, such as reviewing unresolved tasks every fifteen minutes, contacting reachable members only when useful and reporting decisions to the user. Native Goal can sustain the supervisor's own objective. Skills or Workflows can supply methods within their own grants. No scheduled invocation gains an automatic human approval or special Fleet access.

```mermaid
flowchart LR
    User[User] --> Schedule[ProductRoot Schedule]
    Schedule -->|this_session| Supervisor[Ordinary Root Session]
    Goal[Optional native Goal] --> Supervisor
    Supervisor -->|read when authorized| Board[Board and tasks]
    Supervisor -->|authorized edges only| Peers[Other members]
    Supervisor -->|report| User
```

A fixed target coalesces unfinished occurrences of the same schedule to the latest pending one. Offline time does not create a catch-up queue. A deleted fixed target pauses delivery. Stop, Leave, Retire and Delete Fleet do **not** disable the Schedule. A later trigger can still spend tokens, but cannot exercise stale Fleet authority. A supervisor assigned to Fleet A must verify the intended team before acting, even if the Session now belongs to B. Users can pause the Schedule separately. A periodic check trades latency and idle cost for optional supervision. Avoid unnecessary duplicate triggers from Goal and Scheduler.

There is no dedicated `@monitor`, automatic stall detector, business completion test, automatic Stop or shared Fleet Goal. A long-lived team may have no current objective. A future transferable team-owned objective would be a separate requirement. Member limits do not bound lifetime cost or eliminate message loops. Preserve native capacity, payload limits, queue backpressure and explicit Stop controls. No first-release cumulative Spawn, message, token or cost budget.

**Provenance and cleanup.** All Roots appear equally in the ordinary Session list. Preserve immutable creation provenance separately for Sessions and Managed Workspaces. Support labels, filters and explicit bulk operations, including cleanup by origin after Fleet deletion. Useful facts include origin type, original Fleet ID and name, direct creator identity and name, time and stable creation operation. Keep current membership separate from origin. No live foreign key may require a deleted Fleet to exist. Bulk actions report each outcome and respect membership, use, residency and native deletion protections. Never silently leave a Fleet or delete a shared Workspace as part of Session cleanup. No automatic garbage collection based on origin or inactivity.

**Member navigation.** The [static mockup](mockup.html) predates this decision. Its right-hand Session panel is superseded by the following default. Keep an independent Fleet destination and a lightweight entry from the member Session. Selecting a Member card opens that member's complete native Session in the full main area. Reserve side drawers for secondary information. A breadcrumb or the member list returns the user to the Fleet. Preserve the Session and Conversation binding, drafts and activity across navigation.

The default single-member view coexists with the requirement to observe, intervene in and operate multiple Sessions from the Fleet, including direct input, steering, approvals and native interruption. Preserve original targets and provenance. Control-plane shutdown does not revoke direct user authority. The exact layout for simultaneous work remains a separate interaction decision.

**Observation and pending actions.** Surface native execution, unloaded, approval, input, failure and uncertainty facts independently. An aggregate view must route each decision to its original owner. Fleet approval expiry must never dismiss a native interaction. Approval aggregation, token reporting and detailed views remain product design work. No aggregate activity metric controls collaboration.

## Future reuse and recovery

Fleet Template, Fleet Fork and Checkpoint/Restore have distinct value. All three are deferred. Preserve the following constraints now without requiring snapshot infrastructure on ordinary collaboration paths.

```mermaid
flowchart TB
    Definition[Team definition] -->|Template| Fresh[New Fleet with fresh work]
    Current[Fleet A at chosen progress] -->|Fork| Variant[Independent Fleet B]
    Current -->|Continue| Later[Fleet A later work]
    Current -. save .-> Point[Historical checkpoint]
    Point -->|Restore| Retry[Independent Fleet C]
    Later --> Kept[Original history preserved]
```

| Operation | Reuse | Boundary |
| --- | --- | --- |
| Fleet Template | Member definitions, duties, environment selection, policy intent, topology, limits | Template-local keys describe prospective members. Resolve environments and grants anew. Start without Board, tasks or Conversation history |
| Fleet Fork | A selected team's progress and relevant histories | New Fleet and independent members. Preserve sharing where work data is copied |
| Checkpoint and Restore | A saved historical cut from which to continue or retry | Rebuild a new instance. Preserve all later facts and independently evolved resources |

Honor linear facts. Restore adds a creation event. Never rewind another Session, overwrite an evolved Workspace, resurrect historical grants or replay messages, approvals, scheduler claims, tool executions or external effects. Allocate fresh operational identities. Retain historical provenance separately. User deletion remains an explicit independent operation. Neither global event sourcing nor append-only representations for all mutable records follow from this rule.

Keep organization definitions, team progress, native Session history, working data and live authority distinguishable. When carrying over a Board or task snapshot, map live assignees and edges to new Memberships while preserving historical authorship. Inherited posts are history only. Never enqueue them as new deliveries. Future designs must decide how to represent departed authors, unaccepted work, native Goals and independent external effects at the chosen cut.

Preserve stable identities and explicit relationships. Two Sessions sharing X should share one X' when duplicated together. Native Workspace duplication of data would differ from today's environment-only instantiation. Future copies must distinguish historical absolute paths from deliberately remapped references. Unstructured historical text, local services, external files and APIs may remain external. No current guarantee of reproducible file bytes, a global consistent cut or complete host restoration. Crash recovery continues from the latest committed facts. Restart opens a new collaboration period. Neither operation selects a historical cut.

## Decision record and open work

### Alternatives reviewed

| Alternative | Decision and rationale |
| --- | --- |
| Extend short-lived Subagents, or define a special Fleet Session | Independent Roots preserve their own lifetimes and delegation capabilities. Membership expresses the reversible relationship |
| Separate team modes, mandatory leader or independent RBAC | One graph covers peers and coordination. Native policies and explicit privileged operations cover authority |
| `fleet_wait`, reply obligations, wait watermarks, parked Code Mode, wait graphs and `WaitingPeer` | Pure asynchronous admission permits the current turn to end. Later input wakes native work. Business waiting can still occur |
| Internal monitor and progress inference | Idle can mean completion, waiting, failure or deliberate standby. Use voluntary supervision |
| Mutable Fleet shared directory, second configuration root, attachment store or Fleet artifacts | Shared native projects and cheap path references meet local collaboration needs. Formal submission, retention, approval and a team deliverable catalog would justify separate future work |
| Independent template designer or live capability references across directories | Copy native declarations once. Keep the resulting Workspace self-contained within documented limits |
| Per-recipient Fleet receipts, global delivery order or distributed transaction | Board and native receipts already own the necessary facts. Directional FIFO meets the ordering requirement. Preserve the verification limits below |
| Archive on Delete, hidden spawned Sessions, cascades or automatic cleanup | User-managed native resources survive disbanding. Stop preserves Fleet history and still occupies membership slots |
| Mandatory snapshots, copy-on-write storage or rollback | Keep historical identity and ownership clear. Defer storage choices to concrete reuse requirements |

### Open engineering register

| Area | Required resolution before the affected capability ships |
| --- | --- |
| Native binding | Map the binding and commit order to native guards and prove race winners through every writable entry point |
| Durable commands | Choose stable caller identity for tools and typed clients, payload equality, conflict handling, lost-reply lookup, retry retention, shutdown and deletion recovery. Preserve decisions across cancellation |
| Dispatch | Verify per-direction FIFO with overlapping broadcasts, competing workers, failed lookups and crashes. Define scanning, batching, backpressure, diagnostics and repair of permanently unavailable targets |
| Native integration | Implement trusted correlation and evidence, decide exact capability refresh and inactive-tool behavior, preserve steering, timestamps, cold recovery and historical evidence without reviving authority |
| Public contract | Finalize typed operations, error and observation schemas, root-only tool names, name and role edits, card freshness, field lengths and pagination |
| Creation | Specify Root profile selection and optional Fork context, initial brief admission, reservation recovery and native operation lookup. Verify that effective configuration changes cannot invalidate approval silently |
| Environment safety | Implement the allowlist and verify reference checks, redaction, authorization renewal, dependency diagnostics and private staging cleanup |
| Future work | Cross-server cooperation, private channels, stronger isolation, formal deliverables, optional additional template resources, transferable objectives, and the consistency and remapping contract for historical copies remain outside release one |

### Implementation phases

The [implementation plan](implementation-plan.md) divides release one into three phases and eight Issues. Each Issue has exactly one PR, with its own client scenario and [verification gate](verification/README.md#pr-gates).

| Phase | Implementation | GitHub Issue | Usable outcome | Verification |
| --- | --- | --- | --- | --- |
| 1. Professional environments | [WORKSPACE-01](implementation-plan.md#workspace-01) | [#729](https://github.com/Caismis/rustX/issues/729) | Create independent managed Workspaces from native templates | [Gate](verification/README.md#workspace-01) |
| 2. User-assembled teams | [FLEET-01](implementation-plan.md#fleet-01) | [#730](https://github.com/Caismis/rustX/issues/730) | Bind existing Roots, manage topology and disband a stopped Fleet | [Gate](verification/README.md#fleet-01) |
| 2. User-assembled teams | [FLEET-02](implementation-plan.md#fleet-02) | [#731](https://github.com/Caismis/rustX/issues/731) | Start Runs and deliver User Board posts through the native Inbox | [Gate](verification/README.md#fleet-02) |
| 2. User-assembled teams | [FLEET-03](implementation-plan.md#fleet-03) | [#732](https://github.com/Caismis/rustX/issues/732) | Exchange asynchronous messages between authorized Roots | [Gate](verification/README.md#fleet-03) |
| 2. User-assembled teams | [FLEET-04](implementation-plan.md#fleet-04) | [#733](https://github.com/Caismis/rustX/issues/733) | Coordinate tasks, AgentCards, file references and native Sessions | [Gate](verification/README.md#fleet-04) |
| 3. Agent-assembled teams | [FLEET-05](implementation-plan.md#fleet-05) | [#734](https://github.com/Caismis/rustX/issues/734) | Let Roots propose a team and invite existing members with approval | [Gate](verification/README.md#fleet-05) |
| 3. Agent-assembled teams | [FLEET-06](implementation-plan.md#fleet-06) | [#735](https://github.com/Caismis/rustX/issues/735) | Spawn specialists and record native resource origins at creation | [Gate](verification/README.md#fleet-06) |
| 3. Agent-assembled teams | [FLEET-07](implementation-plan.md#fleet-07) | [#736](https://github.com/Caismis/rustX/issues/736) | Recruit recursively and manage retained resources by origin | [Gate](verification/README.md#fleet-07) |

WORKSPACE-01 and FLEET-01 can start independently. The Fleet Issues build on one another in order. FLEET-06 also requires WORKSPACE-01 for template instantiation. Capture immutable origin when each native resource is created in FLEET-06 so FLEET-07 can filter and manage it after disbanding.

### Engineering precedents

[Claude Code Agent Teams](https://code.claude.com/docs/en/agent-teams) informs independent contexts and shared-file coordination. Antigravity CLI 1.5.32 Swarm informed starting at the Board head, non-cascading removal and separating context choice from working-directory choice. Its branch behavior does not establish the rustX Membership rule. [A2A](https://a2a-protocol.org/latest/specification/) informs capability discovery. No A2A network protocol or independent Part hierarchy is required.

[AWS transactional outbox](https://docs.aws.amazon.com/prescriptive-guidance/latest/cloud-design-patterns/transactional-outbox.html), [idempotent requests](https://aws.amazon.com/builders-library/making-retries-safe-with-idempotent-APIs/), [RabbitMQ confirmations](https://www.rabbitmq.com/docs/confirms) and [SQLite atomic commit](https://www.sqlite.org/atomiccommit.html) motivate distinct publication, acceptance and recovery facts. [Prompt caching](https://developers.openai.com/api/docs/guides/prompt-caching) motivates stable prefixes. The [verification appendix](verification/README.md) distinguishes protocol evidence from implementation evidence.
