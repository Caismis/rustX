# Fleet implementation plan

**Release one · Three phases, eight Issues, eight PRs.** Deliver exactly one PR per Issue. Link the corresponding GitHub Issue, merge its prerequisites first and provide evidence for its [verification gate](verification/README.md#pr-gates). The [architecture](README.md) defines the contracts. All implementation gates remain pending.

| Phase | PR scope | GitHub Issue | Demonstrable outcome | Requires |
| --- | --- | --- | --- | --- |
| 1. Professional environments | [WORKSPACE-01](#workspace-01) | [#729](https://github.com/Caismis/rustX/issues/729) | Create independent managed Workspaces from native templates | None |
| 2. User-assembled teams | [FLEET-01](#fleet-01) | [#730](https://github.com/Caismis/rustX/issues/730) | Bind existing Roots, manage topology and disband a stopped Fleet | None |
| 2. User-assembled teams | [FLEET-02](#fleet-02) | [#731](https://github.com/Caismis/rustX/issues/731) | Start Runs and deliver User Board posts through the native Inbox | [FLEET-01](#fleet-01) |
| 2. User-assembled teams | [FLEET-03](#fleet-03) | [#732](https://github.com/Caismis/rustX/issues/732) | Exchange asynchronous messages between authorized Roots | [FLEET-02](#fleet-02) |
| 2. User-assembled teams | [FLEET-04](#fleet-04) | [#733](https://github.com/Caismis/rustX/issues/733) | Coordinate tasks, AgentCards, file references and native Sessions | [FLEET-03](#fleet-03) |
| 3. Agent-assembled teams | [FLEET-05](#fleet-05) | [#734](https://github.com/Caismis/rustX/issues/734) | Let Roots propose a team and invite existing members with approval | [FLEET-04](#fleet-04) |
| 3. Agent-assembled teams | [FLEET-06](#fleet-06) | [#735](https://github.com/Caismis/rustX/issues/735) | Spawn specialists and record native resource origins at creation | [WORKSPACE-01](#workspace-01) and [FLEET-05](#fleet-05) |
| 3. Agent-assembled teams | [FLEET-07](#fleet-07) | [#736](https://github.com/Caismis/rustX/issues/736) | Recruit recursively and manage retained resources by origin | [FLEET-06](#fleet-06) |

```mermaid
flowchart LR
    subgraph P1[Phase 1]
        W[WORKSPACE-01]
    end
    subgraph P2[Phase 2]
        F1[FLEET-01] --> F2[FLEET-02] --> F3[FLEET-03] --> F4[FLEET-04]
    end
    subgraph P3[Phase 3]
        F5[FLEET-05] --> F6[FLEET-06] --> F7[FLEET-07]
    end
    F4 --> F5
    W -->|Template Spawn| F6
```

WORKSPACE-01 and FLEET-01 can start in parallel. Existing Roots can collaborate without templates. FLEET-06 is the first PR that combines both paths.

## Delivery rules for every PR

1. Start by reproducing the relevant native behavior. Resolve the listed engineering questions against source and tests within the agreed ownership and protocol boundaries. Keep each intermediate change usable. Record any contract discrepancy in the architecture review.
2. Deliver the native operations, persistence, typed App Server requests, errors and observations, applicable Root tools, client interactions, diagnostics and recovery together. Use existing owners and the repository's protocol generation, compatibility and versioning rules. Candidate tool names below describe intent. Final schemas belong to the implementing PR.
3. Scope every retryable mutation to a stable caller and operation identity. Compare semantic payloads, return the original result on a matching retry and reject conflicting reuse. Reconcile unknown outcomes before issuing new writes. A revision prevents stale edits by a different operation. Historical identifiers and receipts never confer fresh authority. Never recreate deleted owners on retry.
4. Keep Fleet within one App Server. Native systems own execution, configuration, files, Conversations, permissions and recovery. Fleet owns organizational and coordination facts. Client focus and attachment do not establish membership. Enforce native constraints across all entry points, including CLI, TUI and Web Console.
5. Include unit, integration, fault and relevant browser evidence with the PR. Map model actions to real guards and commit points, replay counterexamples and test uncertain outcomes. Follow [repository checks](../../CONTRIBUTING.md) and [product design](../../DESIGN.md). Update [native architecture](../architecture.md), [invariants](../invariants.md), protocol and tool references as applicable. Keep the verification evidence current. Never mark a release gate complete from a bounded model alone.

## Phase 1 · Professional environments

### WORKSPACE-01

[#729](https://github.com/Caismis/rustX/issues/729) · [Verification gate](verification/README.md#workspace-01)

**Deliver native Workspace Template and Managed Workspace together.** A user should be able to create two independent design projects from the same environment and start ordinary Root Sessions in both, without creating a Fleet.

**Start with native discovery.** Trace [configuration capture](../../src/local_runtime/configuration/capture.rs), [directory registration](../../src/local_runtime/environment/workspaces.rs) and [Execution Environment ownership](../../src/local_runtime/session_runtime_manager/execution/machine_environment.rs). Implement the [Workspace allowlist and authorization rules](README.md#workspace-instantiation) in the filesystem owner. Keep source and destination in one local or bound Execution Environment.

**Build in this order**

1. Reuse native registration and stable `WorkspaceId`. Track path, `User` or `Managed` kind, template eligibility and usage separately. Support a blank Managed Workspace with a real independent directory outside any Fleet or member identity. Distinguish unregistering from deleting files. Respect active use and native deletion barriers.
2. Discover permitted sources. The initiating user Workspace and user-registered Workspaces are candidates by default. Managed instances require explicit user publication even when they later initiate a Spawn. Reuse Root description, Skill and Workflow descriptions for discovery. Eligibility does not grant execution permissions.
3. Reserve a durable caller-scoped create `operation_id` and destination before private staging. Provide lookup for blank and derived instances in WORKSPACE-01. Recover registration by operation and directory identity after interruption. Return the original Workspace on a matching retry, reject conflicting reuse and never recreate a deleted instance. Persist source identity when available. Remove only incomplete private staging.
4. Expose typed operations and Web Console controls to register, browse, inspect, mark template eligibility, create blank or derived instances, start native Sessions, filter by origin and clean up safely. Keep ordinary configuration editing on native paths. There is no runtime synchronization with the source.

| Resource | Required treatment |
| --- | --- |
| `rustx.toml`, root `AGENTS.md`, `.agents/skills/`, `.agents/agents/`, `.agents/workflows/` | Validate typed configuration and supported definitions. Include complete reviewed Skill bundles. Preserve native precedence |
| `.agents/mcp.toml`, `.agents/hooks/`, `.agents/plugins/` | Copy declarations and definitions only. Recheck Host authorization, hook grants, MCP transport and tool contracts, Client credential permissions and plugin policy |
| All other paths including `.agents/tools/`, User and Session overrides, source, data and history | Exclude. Reject literal credentials, unsafe references and unsafe links with redacted diagnostics. Re-resolve effective configuration before launch and report missing dependencies |

**Merge gate.** Create blank and template-derived instances through the product. Confirm independent paths, expected effective capabilities and permissions, explicit publication, no inherited trust, no copied working data and continued operation after source edits or removal. Race deletion with use, fail each copy and registration boundary, retry after acknowledgement loss and verify one instance. Run the [Workspace fault and authorization matrix](verification/README.md#workspace-01). No new template format, editor, registry, Git worktree or clone is needed.

## Phase 2 · User-assembled teams

### FLEET-01

[#730](https://github.com/Caismis/rustX/issues/730) · [Verification gate](verification/README.md#fleet-01)

**Deliver a stopped Fleet.** Users create a team, bind existing Roots, inspect connectivity, edit edges and member limits, remove members and disband. Start with [residency](../runtime-residency.md), [deletion](../session-deletion-ownership.md) and [lineage](../../src/local_runtime/session_controller/lineage.rs). Enforce the [binding and commit order](README.md#binding-and-commit-order) below client routing.

- Use one Fleet SQLite database per ProductRoot. Persist teams, member limits, Membership history, directed edges and command outcomes. Enforce global uniqueness of `SessionId` across effective Memberships, including stopped Fleets. Each join creates a fresh immutable `(FleetId, MembershipId, SessionId, ConversationId)` independent of residency and attachment.
- Join only the current unarchived node with no conflicting residency. Serialize with competing joins, branch publication, selection, archive, deletion, unload and replacement. Block archiving or deleting the binding and loading another writable node through Resume, initialization retry or any native path. Preserve history reads, independent Fork and exact-target cold load.
- Support user-managed joining, removal and graph edits. Count idle and unloaded members toward `max_active_members`. Never lower it below occupancy. Permit peers, hubs, disconnected components and isolated members. Removal drops incident edges only. Show connectivity consequences before approval. Never cascade to recruits or silently reconnect peers.
- Restore exclusion before accepting native writes after reopen. Deleting a stopped Fleet releases all bindings and recovers interrupted cleanup without deleting native resources.

**Merge gate.** Bind two existing Roots without templates. Race all writable entry points, preserve exact cold reload and independent Fork, and disband safely after a lost reply.

### FLEET-02

[#731](https://github.com/Caismis/rustX/issues/731) · [Verification gate](verification/README.md#fleet-02)

**Deliver user-controlled Runs and reliable Board delivery.** Add Runs, ordered Board records and paged reads to the Fleet store. Trace [native admission](../../src/runtime/conversation_runtime/admission.rs), [SQLite Inbox](../../crates/rustx-durable/src/sqlite/inbox.rs) and [permission evidence](../../src/runtime/permission/task.rs). Run state controls collaboration independently of execution status.

**Close protocol.** Hold a commit right for the Run and target Membership through physical Inbox commit. Persist close intent, bar new rights, drain or fence writers and reconcile uncertain writes before committing closure. Recover after caller cancellation or process loss. Never wait for I/O under the registry mutex or for Conversation SQLite under a Fleet transaction.

| User control | Required result |
| --- | --- |
| Start, Restart | Open a fresh Run on user activation. No history replay or automatic wakeup. Running means collaboration is open even if every member is idle, unloaded or in error |
| Stop | Close new admission, resolve or fence competing commits, invalidate Fleet grants and approvals, cancel unaccepted deliveries and retain membership, history, tasks, native approvals and execution |
| Stop All | User only. Stop collaboration and request native interruption against captured member executions. Report each outcome, including pending, failed and unknown. Never interrupt a replacement on retry. Respect native child and job behavior. Preserve queues, Goals and Schedules |
| Remove a member | Release the exact binding and slot, end incoming delivery eligibility and preserve independent work. FLEET-04 adds atomic task release |
| Delete | User only, from either state. Close first, resolve outstanding writes, release bindings and remove Fleet-owned records. Recover interrupted cleanup. Retain native Sessions, accepted messages, Todos, delivery cards, files, Workspaces and ProductRoot schedules |

**Delivery contract**

```mermaid
sequenceDiagram
    participant A as User
    participant F as Fleet Board
    participant B as Native Inbox
    A->>F: Publish once and freeze recipients
    F->>B: Admit M1 under protected target authority
    B->>B: Commit receipt and input
    Note over F,B: Crash before reply
    F->>B: Reconcile the original key
    B-->>F: Already accepted
    F->>B: Next message in this direction may proceed
    F->>F: Settle each post when all targets terminate
```

1. Require an active Run for every post. Stopped makes the Board read-only. User is a distinct sender principal and may target any current member. Freeze payload, provenance, order and eligible target bindings, expanding `@all` once. A new member begins at the Board head, can read public history across Runs and inherits no backlog. Private direct user turns remain Human and off the Board.
2. Keep exact Run and recipient Membership valid through Inbox commit. An old Run or rejoined recipient cannot resurrect unaccepted work. Preserve FIFO at acceptance per `(RunId, sender principal, recipient MembershipId)` across overlapping broadcasts and retries. Other lanes progress independently. Do not require global order or ordered execution effects.
3. Use a deterministic key such as `fleet:<fleet_id>:<run_id>:<message_id>:<target_membership_id>` with one trusted native ingress. Reserve its namespace and look it up in the exact original Conversation and inbound channel. Keep the receiver's native message identity separate from the Board ID. Check immutable payload and provenance on retry. Reuse the first native acceptance timestamp independently of Board time. Return the original receipt for queued or adopted input, including immediate adoption. Fence any uncertain old writer before relying on absence.
4. Board owns sending, Inbox owns acceptance, ledger owns adoption. Mark `settled` only when every frozen target has a receipt or is permanently ineligible. A false bit may lag. Lookup failure never proves absence. Scan unsettled posts on recovery, isolate unavailable targets and expose diagnostics. No duplicate delivery table or permanent receipt guarantee after native history deletion.
5. Preserve `UserSource::Fleet`, `InboundKind::Message`, sender and team names and IDs, Run, message identity and content in the Session independently of Board retention. Preserve native steering, safe adoption, frozen requests and compaction. Persist the [trusted delegation association](README.md#input-and-evidence) at admission. Align adoption, live execution and recovery on Human priority and first eligible delegation. Keep Human-only Schedule and Goal grants separate. Board reads and copied text cannot create grants.

**Merge gate.** Extend [the one-post model](verification/FleetDelivery.tla) to multiple posts and senders, overlapping broadcasts, competing dispatchers, failed lookups and repeated Restart. Demonstrate FIFO overtaking with the guard removed. Test both admission paths, [each crash cut](README.md#crash-cuts), mixed-input recovery, forged-source rejection, cancellation and physical writes racing closure.

### FLEET-03

[#732](https://github.com/Caismis/rustX/issues/732) · [Verification gate](verification/README.md#fleet-03)

**Deliver Root-to-Root collaboration.** Expose `fleet_info`, `fleet_peers`, `fleet_post` and paged `fleet_board_read` to eligible Roots. Show self, peers and direct reachability. Subagents and Workflow Agents receive no collaboration grant. Use the existing Board and native ingress without a wait tool, parked execution or reply obligation.

- Check `FleetAuthority = (FleetId, RunId, MembershipId)` and outgoing edges at publication. A sender leaving or an edge disappearing later preserves the frozen fan-out. Keep User and member lanes independent.
- Authorized cross-mode delegation uses the receiver's native policy including explicit asks and denials. Keep changing team state out of the System Prompt. Refresh tools at native capability boundaries and preserve frozen input and catalog on retry.
- Check the original Attempt grant at execution and commit. Join, rejoin and Restart cannot elevate an old Attempt. Fork may retain historical provenance without inheriting grants or executable delegation.

**Merge gate.** Demonstrate A delegating to B and B replying asynchronously. Exercise steering, compaction, authority changes and both Fork paths. Disband and continue both Sessions independently.

### FLEET-04

[#733](https://github.com/Caismis/rustX/issues/733) · [Verification gate](verification/README.md#fleet-04)

**Deliver coordinated work and direct user control.** Users assemble a multidisciplinary team, inspect capabilities, share inputs, track tasks, intervene in several Sessions and optionally arrange periodic supervision. This Issue closes Phase 2 with no dependency on autonomous recruitment.

**Start with observation and permissions.** Audit authoritative Session status, capability resolution, native request input, draft and approval ownership, and Scheduler target semantics. Finalize typed card freshness and unavailable states, name and duty edits, pagination and field bounds. Define task snapshot and revision conflict responses. Reuse native Session operations across both entry points.

**Discovery and context**

- Extend `fleet_info` and `fleet_peers` with self identity, roles, list and describe queries. Include disconnected members, reachability, native state, model, reasoning level, mode, effective Skills and Workflows. Reuse baseline capability descriptions from Workspace declarations. Mark membership-specific duties and supplemental descriptions as claims. Refresh effective facts at native boundaries, distinguish unknown from absent and retain claims through Stop. Do not transfer them to a new Membership.
- Exclude private history, prompt, credentials, detailed tool schemas, default disclosure of Workspace paths and inferred long-term experience. No automatic card summaries. A member may update its own supplemental description without gaining permissions. Other members' duty changes require privileged approval when Agent management ships.
- Keep working memory in the Conversation and editable material in native Workspaces. Share via public Board, tasks and references. Joining members query prior records on demand, with optional explicit brief or handoff. No automatic replay or summary.
- Accept `files` with a path and optional description. Resolve relative paths against the **sending member's** Workspace at publication. Require absolute paths for User posts. Persist absolute references in the post and received history. Warn that public paths are visible to all members. Read only on demand via receiver tools and native permissions. Handle changed, deleted or unreachable files without redelivery. Use native content blocks where applicable, including references to JSON data. No file copy, checksum, implicit grant, extra shared root, independent Part hierarchy or team artifact store.

**Task contract.** Expose `fleet_task` and persist Fleet and task IDs, title, description, creator (`User` or original `MembershipId`), `assignee: Option<MembershipId>`, `progress: Option<String>`, status, revision and timestamps. Progress starts empty. Each report replaces the latest bounded text and advances revision and timestamp without changing status. Preserve it on release, reassignment and completion or cancellation.

Tasks span Runs. Users never become assignees. Even while stopped they can assign or reassign to any current member of this Fleet, edit open work, release assignments and complete or cancel any open task without topology restrictions. Apply the following member rules to a current grant in the active Run.

| Action | Required state and member authority | Result |
| --- | --- | --- |
| List, inspect, create | All members can read all tasks and create unassigned work | New work starts `Pending` |
| Claim | Unassigned `Pending`, self only | `InProgress` with caller assigned |
| Assign | Unassigned `Pending`, current target in the same Fleet with a direct outgoing edge from caller | `InProgress` with target assigned. Edge removal later preserves it |
| Reassign assigned work | User only | Change assignee without implicit execution |
| Edit title or description | Creator while unassigned. User only once assigned | Update open work without bypassing transition guards |
| Report progress or complete | Current assignee only. User may complete any open work | Record progress or terminal `Completed` |
| Release | Current assignee, User or system release on Leave or Retire | Clear unfinished assignment and return to `Pending` |
| Cancel | Creator while unassigned or current assignee | Terminal `Cancelled` |

Use a stable create key. In one Fleet write transaction check current access to the result and reconcile the caller-scoped `operation_id` before revision checks. Return the original outcome for matching retries and reject conflicting reuse. Every new mutation after creation, including user overrides, requires `expected_revision`. Verify authority, exact identities, revision and state in the same SQLite write transaction. Claim and assignment use an atomic conditional update on Fleet, task, matching revision, pending state and null assignee. Commit task changes, timestamp, revision increment and command outcome together. Return the latest authorized snapshot on conflict. Never overwrite or retry a stale edit automatically. A missing or denied target must not leak inaccessible data.

In the transaction ending Membership and removing incident edges, release unfinished assignments and advance each affected revision and timestamp. Preserve terminal attribution and reject reopening. Stop preserves assignments. Rejoining cannot regain creator or assignee rights from an earlier Membership. Assignment never wakes an Agent, grants execution or synchronizes native Todos. Request immediate work via an authorized post with a task reference. No mandatory deliverables, acceptance process, dependency graph or automatic scheduling.

**Product integration and supervision**

- Use [mockup v2](mockup-v2.html) as the interaction reference for navigation and task conflicts. The [architecture contract](README.md#shared-work-records) governs behavior where the illustration is incomplete. Provide an independent Fleet destination and a lightweight Session entry. Selecting a Member card opens the complete native Session in the full main area. Return by breadcrumb or member list. The old right-hand mockup panel is superseded. Preserve simultaneous observation, intervention and operation across multiple Sessions. Layout details remain open.
- Preserve exact Session, Conversation, execution and approval targets, drafts, attachments and activity through navigation. Support direct Human input, steering, questions, approvals and interrupts even when Fleet collaboration is stopped. Aggregate native activity, errors and pending actions without inventing team progress or dismissing valid native decisions when a Fleet approval expires.
- Exercise an ordinary supervisor using an authorized [native Schedule](../scheduler.md) targeting `this_session`. Check intended team identity and authority on every trigger. Verify coalescing, missing-target pause, independent schedules after Stop or deletion, and no grants from scheduling. Native Goal, Skills and Workflows remain optional within their own authority. No internal monitor, team Goal, stall inference, automatic Stop or cumulative cost budget. Keep native backpressure and user interruption controls.

**Merge gate.** Run [task and navigation checks](verification/README.md#fleet-04) with separate SQLite connections, held client responses and real clients. Race claim, assignment, edit, completion, release, departure and revocation. Check stale user writes, retries, terminal history and absence of task-triggered Inbox effects. Demonstrate public history without unsolicited delivery, different sender and receiver directories, unavailable files, unavailable capability facts, independent approvals and a scheduled review.

## Phase 3 · Agent-assembled teams

### FLEET-05

[#734](https://github.com/Caismis/rustX/issues/734) · [Verification gate](verification/README.md#fleet-05)

**Deliver approved team management.** An independent Root can create and join a stopped team in place and request activation. Show the proposed changes and connectivity consequences before user review. Invite uses existing Sessions. New native resources arrive in FLEET-06.

| Operation | Agent authority and limits |
| --- | --- |
| Create a Fleet | Independent Root under native tool policy may create and join in place and request user activation. Start and Restart remain user decisions |
| Discover, read, post, manage tasks, edit own supplemental description | Ordinary collaboration under current authority, outgoing edges and task rules in all three modes |
| Invite, Leave, Retire, Stop, change another member's duties, edit edges or member limit | Human approval even in `full_access`. Use a supported approval path under [Code Mode rules](../permission-modes.md) |
| Stop All or Delete Fleet | User only |

Invite binds an existing Session without changing configuration, history or working directory. Leave removes self. Retire removes the specified member and never interrupts or deletes it. Creator and Coordinator carry no automatic privileges. Freeze the exact proposal, caller, `FleetId`, `RunId`, `MembershipId`, target membership or Session and Conversation, and operation parameters. Revalidate at commit. No historic approval applies to a new identity.

**Merge gate.** Exercise rejection, cancellation and expiry in all three modes. Race approval with target changes and closure. Verify capacity, incident edge removal, atomic task release, independent native approvals and continued Session execution.

### FLEET-06

[#735](https://github.com/Caismis/rustX/issues/735) · [Verification gate](verification/README.md#fleet-06)

**Deliver direct Spawn.** Reuse native creation lookup from WORKSPACE-01 alongside approved member management from FLEET-05. Review [native Session configuration](../configuration.md), capability freezing and the [Spawn model](verification/spawn.py). Resolve valid Root model and profile selectors, reasoning level, compatible native Fork contexts, initial brief admission, operation recovery, approval expiry, reservation release and pending native creation during deletion. Document how a changed effective environment invalidates an earlier proposal.

**Creation matrix.** Allow means no extra approval for mode elevation alone. Independent denials and native trust checks always apply.

| Creator to resolved target | `plan` | `automatic` | `full_access` |
| --- | --- | --- | --- |
| `plan` | Allow | Approve | Approve |
| `automatic` | Allow | Allow | Approve |
| `full_access` | Allow | Allow | Allow |

1. Accept a name, brief and optional workspace, model with reasoning selection, valid Root profile and approval mode. Only authorized structured creation inputs may be supplied. Never write an existing Session's configuration or an existing project's `rustx.toml`, inject arbitrary MCP or accept unrestricted TOML. No Named Subagent Profile on a Root.
2. `inherit` defaults to the creator's current directory and native baseline. `existing` selects an eligible registered Workspace in place. `template` discovers a professional environment and requests an independent Managed instance. No blind copying of per-Session overrides or trust. Optional native Fork supplies history separately, conveys no membership or grant and must respect native reference restrictions.
3. Resolve actual target authority even when omitted. Connect only creator and recruit bidirectionally by default. Extra edges require approval. Present one all-or-nothing decision covering elevation and additional edges. Do not reserve capacity throughout unbounded human review.
4. Reserve capacity atomically against Invite and other Spawns. Count all effective memberships and reservations, including unloaded members. Use stable native creation keys for both Workspace and Session. Recover existing results after response loss. Revalidate resolved authority, active caller, target, current Conversation and exclusion at commit. Commit Membership, initial edges and command outcome together. Admit the initial brief once.
5. On closure, failure or departure, prevent stale binding and release failed reservations. Fence late creation or hand it to the native owner before deleting coordination records. Retain committed native resources, even after a failed bind. No implicit cleanup of recruits or rollback of files.
6. Record immutable creation origin separately at each new Session and Managed Workspace commit, including stable operation identity, original Fleet ID and name, direct creator identity and name, time and applicable template source. Preserve it after failed binding or Fleet deletion. Never relabel a reused Workspace.

**Merge gate.** Exercise all three Workspace sources and the approval matrix. Race Invite and Spawn for the last slot, mutate configuration during review and kill after each native commit and binding before reply. Replay [Spawn counterexamples](verification/README.md#spawn-model). Verify one resource per creation key, one brief, correct origin, no invalid edge and no orphan reservation.

### FLEET-07

[#736](https://github.com/Caismis/rustX/issues/736) · [Verification gate](verification/README.md#fleet-07)

**Deliver recursive recruitment and resource management.** Allow eligible recruits to Spawn under their own live authority. Apply the same approval, capacity, retry and binding checks at every level. A direct creator has no special rights over its recruits.

Show all Roots equally. Use the immutable origins recorded in FLEET-06. Filter independently by original Fleet and direct creator, current membership and Workspace. Provide explicit bulk actions with previews, use checks, native deletion guards, per-item outcomes and retry reconciliation. Never silently leave a team, cascade through shared directories or garbage-collect by origin.

**Merge gate.** Demonstrate A recruiting B, B recruiting C and B leaving. Exercise cross-mode collaboration, tasks, user intervention, nested creation failures and restart. Disband and clean up selected unused resources while preserving a Workspace shared by several Sessions.

## Release boundary

All eight Issues must preserve [future reuse and recovery](README.md#future-reuse-and-recovery). Keep stable resource identities, shared Workspace relationships, historical authorship and live authority separate. A future Fleet Template starts fresh from organization definitions. Fork or Restore creates independent instances from selected progress under linear facts. Neither rewrites prior work nor replays old messages, approvals, claims or external effects. No global snapshot machinery is required now.

Defer team templates, team Fork, Checkpoint and Restore, shared deliverable governance, extra template resources, private channels, distributed teams, stronger filesystem isolation and transferable objectives. Resolve retry retention, recovery diagnostics, dispatch tuning and detailed schemas in the owning Issue. A decision still open at review must be resolved before shipping its affected capability.
