# Fleet architecture decision records

These records capture the design choices behind [Fleet behavior](../fleets.md). Each discussion round records what changed, why, and what remains open. A later decision that replaces an earlier one links back to it. Deferred questions carry no implementation commitment.

## ADR 001 · A Fleet groups Root Sessions for one objective

**Accepted · 2026-12-30 · Organization / Identity**

A team may need several rounds of design, review and rework to achieve one objective. Once it finishes, the team can disband. Repeated assignments of the same kind do not require the same organization to persist.

The **Root Session is the Agent** in a Fleet. A membership connects that Session and its bound Conversation to the team. The AgentCard describes the member's name and duties within the Fleet. A new Session represents a different Agent even if it uses the same name, configuration and Workspace.

This keeps identity and execution context together. A persistent Agent registry or a permanent position that survives Session replacement would require rules for inheriting responsibilities and permissions across Sessions. The temporary team has no such requirement.

The objective determines the team's useful lifetime. A Fleet can span multiple Runs. Disbanding releases its members and removes the Board and topology. Sessions retain their histories and files. Resource cleanup remains a separate action.

## ADR 002 · A Session can belong to at most one Fleet at a time

**Accepted · 2026-12-30 · Organization / Membership**

Keep a single current membership per Session within a ProductRoot. This gives the Session one unambiguous team context for its Fleet tools, communication and assignments. The [Fleet schema](../../src/local_runtime/fleet/schema.sql) enforces this through the `effective_session` unique index on memberships where `departed = 0`.

Stopping a Run preserves membership. To move a Session to another Fleet, first release its membership by leaving, removing the member or disbanding the team. Joining again creates a fresh membership. It cannot receive deliveries addressed to the old membership.

```mermaid
stateDiagram-v2
    [*] --> Unbound
    Unbound --> InA: Join Fleet A
    InA --> InA: Stop or restart a Run
    InA --> Unbound: Leave, remove or disband
    Unbound --> InB: Join Fleet B
    InB --> Unbound: Leave, remove or disband
```

## ADR 003 · Ordinary Agents explicitly select whom to wake

**Accepted · 2026-12-30 · Communication / Recipient selection · Pending implementation**

Keep the Human user's **All members** wake action. Remove the `@all` wake shortcut for ordinary Agents. An Agent can still publish a Board note without waking anyone or explicitly name one or more eligible recipients in a single request.

A team-wide shortcut can turn a routine update into a model turn for every peer. Explicit selection makes the sender consider who needs to participate while preserving one-step requests for several specialists. The Agent prompt should guide that choice.

> Name only the members whose participation you need. If the update is for reference and nobody needs to act, post it to the Board without waking anyone.

An explicit list may include every eligible peer. This decision places no new numerical cap on recipients. Whether a member responsible for coordination should have a team-wide shortcut remains open.

The [current Agent tool](../../src/tools/native/fleet.rs) still offers the structured `all` target for outgoing peers. Here `@all` refers to that shortcut. [Board visibility](../fleets.md) remains unchanged.

## ADR 004 · Fleet membership establishes two-way communication

**Accepted · 2026-12-30 · Organization / Topology · Pending implementation**

During an active Run, every current member can contact every other current member. Derive reachability directly from membership. Remove configured communication edges, including per-pair setup for invitations and recruitment. Joining a Fleet requires no graph edits and triggers no automatic history replay.

A temporary team cannot predict every useful conversation at setup time. Clear AgentCard duties help a sender choose the right peers as questions arise. Duties guide selection and confer no permissions. ADR 003 still governs whom to wake. Communication reachability grants no task assignment authority. Delegation remains a separate design question.

## ADR 005 · Direct messages are private to two participants

**Accepted · 2026-12-30 · Communication / Visibility · Pending implementation**

Provide one-to-one direct messages (DMs) outside the Board. Only the sender and recipient can read the exchange. A DM creates no Board post, including a hidden or filtered post. Replies in the exchange remain private. A coordination role grants no access to another pair's messages.

| A contacts B | What C can read | Effect on C's model context |
| --- | --- | --- |
| A addresses a public Board post to B | The post, on demand | No automatic inclusion or wake |
| A sends B a DM | No message, preview, attachment reference or summary | No automatic inclusion or wake |

Public visibility and automatic inclusion are independent. A public post can reach one Session while remaining available to the team. The private channel protects exchanges that other members must not be able to retrieve. DM wake behavior, retention and recovery remain open.

## ADR 006 · Observe actual communication as a separate design dimension

**Accepted · 2026-12-30 · Observability · Pending implementation**

Add Observability as the tenth dimension of the Fleet design space. Visualize actual exchanges derived from communication events. A line shows observed activity and grants no permission. Two members can contact one another even when no line connects them.

```mermaid
flowchart LR
    A[Overall] -->|Public question| B[Compressor]
    B -->|Public reply| A
    B -->|Public question| C[Structures]
    D[Materials]
```

In this example, Materials remains reachable despite having no visible exchanges. A viewer must never receive private message contents through a graph, activity feed or drill-down. Whether anyone outside a DM may see even the existence, participants, timing or count of those messages remains open. The example uses public events only.

## ADR 007 · Each Fleet has exactly one dedicated Coordinator

**Accepted · 2026-12-30 · Organization / Role · Pending implementation**

Exactly one Root Session serves as Coordinator throughout the Fleet's lifetime, including between Runs. The Coordinator works exclusively on coordination. Specialists perform the technical work and independent reviews. For example, the Coordinator can identify conflicting interface values and ask the specialists to reconcile them. A specialist performs the recalculation.

The Coordinator needs to retain the objective, decisions and unresolved dependencies across iterations. Each implementation transcript or tool result admitted to its history competes with that information in later requests. Protect the context from the start and maintain the boundary through compaction, interruption and recovery until the Fleet disbands.

| Surface | Coordination scope | Keep outside |
| --- | --- | --- |
| Context | Objective, constraints, responsibilities, decisions, blockers, concise outcomes and supporting references | Unrelated prior history, routine chatter, full execution logs and specialist working context |
| Tools | Inspect coordination state, read authorized files and artifacts (ADR 020), contact members, maintain public Fleet information and report outcomes | Specialist execution tools such as a shell, editor or solver |
| Hooks | Surface events that require coordination, such as an unresolved dependency | Automatic replay of member activity, tool output or the entire Board |

Apply these limits to the context, tools and hooks available to the Session itself. A duty description alone cannot enforce them. Members still communicate directly under ADR 004. ADR 005 protects other members' private exchanges. The role confers no additional authority by implication.

```mermaid
flowchart LR
    A[Specialist A] <-->|Technical discussion| B[Specialist B]
    A -->|Unresolved dependency| C[Coordinator]
    C -->|Request a joint conclusion| B
    B -->|Outcome and reference| C
```

ADR 009 settles initial selection and default routing. Replacement, behavior during unavailability, management permissions and the `@all` exception remain open. Any replacement must preserve uniqueness and context isolation. The exact tool and hook lists and the handling of oversized or unrelated messages remain design work.

### Follow-up · Coordinator and Member design reviews

**Discussion scope · 2026-12-30 · Context Engineering and Budget**

Use the [role references](#research--what-does-a-coordination-role-change) for ADR 007. Study Eta's Steward for synthesis, follow-up and handling unaddressed requests. Study JCode's Coordinator for a single seat, handover and explicit permission checks. Eta's Captain provides the reference for public information management in ADR 008. Fleet retains its dedicated Coordinator requirement. Succession and privileges remain open.

[Context Engineering](context-engineering.md#context-and-budget-questions-by-role) must address the Coordinator and Members separately. Review what each receives automatically, what it can retrieve, which tools and hooks can contribute information and what survives compaction or restart.

Give the Coordinator its own budget discussion. If Members exhaust their allowance while resolving a conflict, can the Coordinator still receive the result, escalate an unresolved issue and summarize the outcome? Compare context capacity, automatic wakes and model cost separately. ADR 013 adopts a reserve within the total Fleet budget. Its size and accounting remain open.

## ADR 008 · The Coordinator maintains public Fleet information

**Accepted · 2026-12-30 · Organization / Role · Pending implementation**

The Coordinator keeps the team's shared understanding current and easy to find across Runs. This includes summarizing settled decisions, identifying unresolved disagreements, flagging superseded guidance and pointing Members to the public sources behind each conclusion. Members can still publish their own findings and consult one another directly.

For example, two specialists publish conflicting interface values. The Coordinator identifies the conflict and links both reports. Once the responsible party confirms the applicable value, the Coordinator updates the public summary with the decision, affected tasks and source. Recording a decision confers no authority to make it. ADR 005 protects DMs and ADR 007 limits the Coordinator's own context.

Eta's Captain can [publish a notice without waking the group](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/captain/service.ts#L803-L824) and [consolidate project memory](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/captain/tools.ts#L1525-L1595). Consolidation [preserves pinned rules and rebuilds the index](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/packages/eta-harness/src/memory-consolidate.ts#L422-L458). Captain's [soft-delete tool requires approval](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/captain/tools.ts#L1477-L1503). Fleet adopts the public responsibility only. It grants no access to private Agent memory or other Fleets.

ADR 012 adopts the Board and Task model described in the [context proposal](context-engineering.md#maintaining-public-fleet-information). Who may pin, edit, archive or remove material, when to request approval and which changes warrant a wake remain open.

## ADR 009 · Create the Coordinator with the Fleet and route unaddressed work to it

**Accepted · 2026-12-31 · Organization / Role and Communication · Pending implementation**

Creating a Fleet automatically creates a fresh, dedicated Coordinator Root Session. This protects its context from unrelated history in the creator's Session. Route a user's unaddressed Fleet work request to the Coordinator by default. Honor explicit recipients and preserve an explicitly silent Board note. A lack of mentions alone cannot distinguish a work request from a note.

## ADR 010 · Members collaborate directly through messages and Tasks

**Accepted · 2026-12-31 · Work management · Pending implementation**

Members can initiate and conduct peer collaboration independently. Use messages for lightweight questions and discussion. Use a Task for formal work whose ownership or deliverable needs tracking. A Member need not route a peer question through the Coordinator or create a Task just to get an answer. ADR 019 defines Task assignment authority. How to communicate a refusal remains open.

## ADR 011 · Watch for selected events and involve the Coordinator on demand

**Accepted · 2026-12-31 · Synchronization and Context Engineering · Pending implementation**

Provide `fleet_watch` as a general asynchronous way for a requester to register what it is waiting for and end its turn. Runtime tracks the condition. The Coordinator can inspect state, receive a direct request or resume on a relevant event without subscribing to all Fleet traffic. A watch firing tells its owner to examine the outcome. It cannot establish technical success. Exact predicates, delivery, recovery and wake accounting remain open.

## ADR 012 · Keep public information on the Board and in Tasks

**Accepted · 2026-12-31 · Public information · Pending implementation**

Board posts carry public discussion and summaries. A pin highlights an existing post. Tasks carry tracked work and references to outcomes. Members can find current information without replaying all discussion or asking the Coordinator. Pinning alone implies neither approval nor a wake. Editing, pin ownership and retention remain open.

## ADR 013 · Reserve coordination capacity within the Fleet budget

**Accepted · 2026-12-31 · Budget · Pending implementation**

Protect a portion of the total Fleet budget for coordination so that Member work cannot consume the capacity needed for escalation and reporting. The reserve counts toward the overall ceiling. Its size, spending rules and replenishment remain open.

## ADR 014 · Members can deliver directly and review is optional

**Accepted · 2026-12-31 · Organization / Role and Work management**

A Member can return a result directly to the user or peer who requested it, or publish it to the agreed audience. A Coordinator may synthesize multiple results when useful. Its default intake role under ADR 009 gives it no exclusive delivery or sign-off right.

Fleet requires neither a review stage nor a Coordinator turn to send a result or complete a Task. Anyone can ask for a check through ordinary collaboration. If the request explicitly calls for review, report whether it happened. Task completion, communication and acceptance remain separate. This preserves peer autonomy and keeps routine traffic out of the Coordinator's context.

[Current tools](../../src/tools/native/fleet.rs) already separate public posts from Task changes. The [direct delivery examples](coordinator.md#technical-review-and-delivery) illustrate this distinction. No additional approval state or delivery tool is required by this decision.

## ADR 015 · Fleet has two roles and expresses collaboration through context and Tasks

**Accepted · 2026-12-31 · Organization / Role, Context Engineering and Work management · Pending implementation**

The only organizational roles are `Coordinator` and `Member`. ADR 007 defines the dedicated Coordinator. Every other Agent in the Fleet is a Member. Authoring, reviewing, testing and integrating are activities. A Member can perform different activities on different requests without changing role or acquiring permissions.

Use Context Engineering to give the recipient the objective, relevant inputs, constraints and expected response. A message can carry a lightweight request. Use an ordinary Task when the work needs an owner or progress tracking under ADR 010. This applies to every collaboration activity, including optional review under ADR 014.

For example, ask a Member to check the units in a specific table and return the affected rows. Changing the request to correct those rows changes the instructions and expected result. Both use the same Task operations. Fleet needs no activity enum, special status, tool or mandatory sequence for either request.

## ADR 016 · Consequences across the nine Fleet design dimensions

**Accepted · 2026-12-31 · Derived from ADRs 001–015**

These constraints follow from the decisions cited in each row. They describe the target behavior. The last column identifies choices that still need a decision. No new role, Task type, workflow stage or tool follows from this record.

| Dimension | Consequence and example | Still open |
| --- | --- | --- |
| Organization (004, 007, 009, 015) | Creating a Fleet from an existing Root leaves that Root distinct from the new Coordinator. If the creator participates, it is a Member. Its departure alone cannot sever communication between remaining peers in an active Run. | Whether the creator joins automatically, management authority and succession. |
| Communication (003, 005, 009, 012) | Preserve the sender's intent even when the recipient list is empty. An unaddressed user work request goes to the Coordinator. A silent Board note stays silent. Addressing a Board post to one person still leaves it public. A DM cannot be pinned in place because a pin targets a Board post. | How clients express intent and when a DM wakes its recipient. |
| Context Engineering (004, 005, 007, 011, 012) | Visibility alone cannot select model input. A pin does not replay history to a new Member. A watch or summary cannot import another pair's DM into the Coordinator's context. | How much public context to include on a later request and how to handle oversized inputs. |
| Work management (004, 010, 015) | Addressing two Members for advice establishes no Task ownership. A named recipient can answer without accepting tracked work. Describing a check in a Task changes neither role nor permissions. | How to communicate a refusal after assignment under ADR 019. |
| Result management (010, 012, 014) | A Member can return a result without a Task. A completed Task alone proves neither that the requester received a particular artifact nor that anyone accepted it. A public reference alone cannot establish which version was read. | When a versioned reference, retained copy or receipt is needed. |
| Synchronization and stages (011, 014, 015) | A watch concerns its requester's condition. The requester can end its model turn while the watch is pending. Waiting for A and B creates no Fleet-wide barrier for C. If the condition is receipt of both reports, a negative finding still counts as a report. | Supported conditions, correlation, timeouts and treatment of cancellations. |
| Change management (008, 012, 014) | Replacing pinned guidance from R1 with R2 cannot establish that a Member saw R2, used it or repeated a check. An existing finding about R1 remains evidence about R1. | How to find affected work, notify owners and decide what to repeat. |
| Governance (004, 007, 008, 013, 015) | Maintaining a public decision gives the Coordinator no implicit power to change the requirement. Member spending must leave the protected coordination allowance available even when several Members run concurrently. The reserve stays inside the total. | Approval rights, reserve size, spending policy and wake accounting. |
| Lifecycle (001, 002, 007, 009, 011) | Starting another Run in the same Fleet reuses its Coordinator unless a separate replacement occurs. A requester's model turn may end while a watch is active, so ending that turn alone cannot disband the Fleet. If the same Session leaves and rejoins, its new membership cannot receive an old membership's pending delivery, even if the name and Conversation match. | How to recover watches and handle an unavailable Coordinator. |

**Observability (006, 011, 014).** Apply the same distinctions to the tenth dimension. A communication line can show an observed exchange. It cannot certify that a recipient used the information, accepted responsibility or approved an outcome. The visibility of DM metadata remains open.

### Example · An interface correction during a wait

A asks B for a check on R1. While A waits, the Coordinator pins guidance for R2. B returns a finding about R1. If A was waiting for that reply, A can resume. The reply still says nothing about R2. A can ask B to check the new input directly. No review stage or Coordinator relay is required.

```mermaid
sequenceDiagram
    participant A as Member A
    participant B as Member B
    participant C as Coordinator
    participant P as Board
    A->>B: Check R1
    Note over A: Watch for the reply
    C->>P: Pin guidance for R2
    Note over B,P: No evidence that B used R2
    B-->>A: Finding for R1
    A->>P: Read current guidance
    A->>B: Check R2 if needed
```

## ADR 017 · Communication alone cannot authorize changes to someone else's work

**Accepted · 2026-12-31 · Organization / Authority · Derived from ADRs 002, 004, 005, 007, 008, 014 and 015 · Pending implementation**

When configured edges are removed, evaluate the authority to assign a Task independently of the ability to message the target. The current [Task implementation](../../src/local_runtime/fleet/task.rs) uses an outgoing edge for an Agent assigning pending work. Simply dropping that check would let any Member assign pending work to any other Member. ADR 004 supplies no such grant.

The same distinction applies to other actions. Asking a peer to check a result gives the requester no control over the peer's Session. Maintaining a summary gives the Coordinator no automatic right to rewrite its sources, inspect other participants' DMs or accept a result on the user's behalf. A membership that has ended cannot supply authority to a new one. The [existing membership check](../../src/local_runtime/fleet/member.rs) and [native permission checks](../fleets.md#delegate-work-between-root-sessions) remain relevant to any proposed grant.

This decision rules out inferring authority from communication, descriptive duties or a request. The following proposal considers which actions to grant explicitly.

## ADR 018 · Assign covers self-assignment and assignment to a peer

**Accepted · 2026-12-31 · Work management · Pending implementation**

Use one `Assign` operation with an explicit target membership. Claiming pending work means assigning it to the caller's own membership. Remove the separate `Claim` operation. Both cases record a single assignee and move the Task from `Pending` to `InProgress`.

Keep the caller, target and current owner distinct when checking authority under ADR 017. On a pending Task, compare the target with the authenticated caller's membership. On an owned Task, replacing the owner requires reassignment authority even when the caller names itself. Preserve the revision check so two callers acting on the same pending revision cannot both acquire the Task.

ADR 019 extends `Assign` to release work and defines assignment and cancellation rights. The [current implementation](../../src/local_runtime/fleet/task.rs) still exposes separate `Claim` and `Assign` requests.

## ADR 019 · Five Task operations use field and ownership checks

**Accepted · 2026-12-31 · Work management / Authority · Pending implementation**

Extend ADR 018. Keep `Create`, `Update`, `Assign`, `Complete` and `Cancel` as the five mutations. `Update` replaces `Edit` and `Progress`. An explicit `membership_id = null` in `Assign` replaces `Release`. Omitting the target cannot release a Task. `List` and `Inspect` remain queries.

Creator and assignee refer to the caller's current membership on this Task. The Coordinator can redirect stalled work and clarify active requirements. ADR 007 still limits its own work to coordination.

| Operation | Human | Coordinator | Member |
| --- | --- | --- | --- |
| Create | Yes | Yes | Yes |
| Update title or description | Any open Task | Own pending creations or any `InProgress` Task | Own pending creations |
| Update progress | Read only | Current assignee | Current assignee |
| Assign pending work to self | No Agent membership | Yes | Yes |
| Assign pending work to another Agent | Yes | Yes, including released work | Own pending creations |
| Replace an existing assignee directly | Yes | Yes | No |
| Assign null to release work | Any assigned Task | Any assigned Task | Current assignee |
| Complete | Any open Task | Current assignee | Current assignee |
| Cancel | Any open Task | Own pending creations or current assignments | Own pending creations or current assignments |

`Update` is a patch. Omitted fields stay unchanged. Preserve explicit `null` and empty strings through decoding and validate them per field. For example, an empty title is invalid. Define which fields can be cleared when specifying the schema. Expose a patch schema with optional fields and instruct callers to send only changes. Avoid serializing a complete Task with null placeholders.

Check the expected revision first. Compare supplied values with that same revision. An unchanged value echoed by a caller requires no write. For example, B can report progress while echoing the current title. If B also changes the title without permission, reject the entire patch. Closed Tasks stay closed. A stale revision returns a conflict. Changing responsibility alone neither starts nor interrupts a Session.

### Example · Authority follows the Task state

Member A creates a Task and assigns B. A loses the right to edit its requirements, cancel it or replace B. If B runs out of budget while still a member, the Coordinator can clarify the description without changing ownership, assign C directly in one revision, or release the Task for anyone to take. Release reserves no next owner. If B resumes after replacement, its old revision is stale and it can no longer report progress as assignee. [Departure](../../src/local_runtime/fleet/task.rs) already releases assigned work automatically.

```mermaid
stateDiagram-v2
    [*] --> Pending: Create
    Pending --> InProgress: Assign self or peer
    InProgress --> InProgress: Human or Coordinator replaces assignee
    InProgress --> Pending: Assign null
    InProgress --> Completed: Complete
    Pending --> Completed: Human completes
    Pending --> Cancelled: Cancel
    InProgress --> Cancelled: Cancel
```

## ADR 020 · The Coordinator can inspect files and artifacts read-only

**Accepted · 2026-12-31 · Organization / Authority and Context Engineering · Pending implementation**

The Coordinator can read files and artifacts within its authorized scope to answer coordination questions. For example, inspect a report's revision and the row containing a disputed value. Keep the source reference and relevant excerpt in context. A path in a message grants no additional access. The Coordinator gains no write or execution rights, access to another Session's private history or exception to ADR 005. The exact read tools, size limits and handling of large artifacts remain open.

## Proposal · Authority over shared work

**Under review · 2026-12-31 · Organization / Authority**

ADR 019 settles Task permissions. The remaining question is how much control either Agent role needs over the organization and shared Board. The Human is the user operating the Fleet.

### Current behavior

* [Tasks](../../src/local_runtime/fleet/task.rs) allow any Member to assign a pending Task to an outgoing peer, even if a different Member created it. The creator can edit or cancel pending work. The assignee can report progress, release, complete or cancel it. The user can override open work. Task changes alone do not notify anyone.
* [AgentCards](../../src/local_runtime/fleet/card.rs) let a Member edit its own supplemental description. [Management proposals](../fleets.md#review-a-roots-proposed-changes) require human approval. [Recruitment](../fleets.md#recruit-a-specialist) has separate capacity and approval rules. Neither recruiting nor inviting someone makes the caller the owner of that Session.

### Recommended defaults for discussion

| Action | Human | Coordinator | Member |
| --- | --- | --- | --- |
| Invite an existing Session or remove a Member | Decide | Propose for approval | Propose for approval |
| Change the member limit or another Agent's duties | Decide | Propose for approval | Propose for approval |
| Edit own supplemental description | Can edit any card | Yes | Yes |
| Pin or unpin a Board post | Any post | Public posts except human pins | Suggest a pin |
| Recruit a new Root | Govern limits and approvals | [Proposed Spawn rules](#proposal--who-can-recruit-a-new-root) | Same as Coordinator |
| Start, restart, stop or disband | Decide | May propose Stop | May propose Stop |
| Wake the whole team with one shortcut | Yes | Use named recipients | Use named recipients |
| Increase the Fleet budget | Decide | Request | Request |

Pinning preserves the original message and author. The proposal gives the Coordinator one way to curate public information without editing another Member's words. Routine roster actions must preserve the single Coordinator. Succession remains a separate lifecycle question.

Inviting an existing Session binds its current Conversation and preserves its history. Recruiting a fresh Root starts a separate Conversation. Whether the Coordinator may approve an invitation or remove a Member without the user remains open.

## Proposal · Who can recruit a new Root?

**Under review · 2026-12-31 · Organization / Authority and Governance**

`Spawn` creates a peer with a fresh Conversation, a Fleet membership and an initial brief. `Invite` binds an existing Session. Neither establishes a parent, gives the caller control of the peer or creates another Coordinator. A request to help with a Task alone authorizes neither action.

### Current rustX behavior

* A current Root with [tool access](../../src/tools/native/fleet.rs) in Direct or Hybrid mode can recruit another Root. A recruit can do the same. Each call uses the immediate caller's membership and Run. [Destination settings](../../src/local_runtime/session/spawn.rs) supply omitted values. Sharing a directory does not copy the caller's grants.
* The [Spawn review](../../src/local_runtime/session_runtime_manager/fleet_spawn.rs) requires human approval when the resolved mode increases (`Plan` to `Automatic` or `FullAccess`, or `Automatic` to `FullAccess`) or when extra incoming or outgoing connections are requested. Choosing another eligible Workspace or a template alone does not trigger this check. [Ordinary tool policy](../../src/agent/execution/tools.rs) still applies. Denial takes precedence and an explicit request for human approval applies even in Full Access.
* [Review holds no slot](../fleets.md#recruit-a-specialist). The runtime rechecks the destination and [reserves capacity](../../src/local_runtime/fleet/spawn.rs) against the current roster. A successful binding publishes the brief as a public Board post addressed to the recruit. An identical committed retry returns the receipt. A recruit can outlive its creator's membership and the Fleet itself.

### Reference implementations

| Project | What actually starts or admits a peer | Implication for Fleet |
| --- | --- | --- |
| Eta | The [Captain proposes an agent](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/captain/tools.ts#L830-L837). The [user decides each proposal](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/captain/proposals.ts#L105-L146). [Creation](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/captain/propose-agent.ts#L178-L202) leaves the agent outside groups. | Distinguish creating an agent from admitting it to a team. Fleet Spawn combines both effects. |
| JCode | [Swarm roots can spawn workers](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/comm_session.rs#L1129-L1179) subject to capacity. The [worker reports back to its creator](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/comm_session.rs#L429-L495) and cannot recruit recursively. | The capacity check transfers to Fleet. A parent relationship cannot determine which independent peers may recruit. |
| Kun | A user can [add or create agents in room settings](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/src/renderer/src/components/rooms/RoomSettings.tsx#L382-L403). [Peer topic invitations](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/rooms/room-peer-publication.ts#L52-L96) select existing eligible members. | Asking another specialist to participate may need only a message. |
| Ekko Studio | [Room managers add agents](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/controllers/group-chat.ts#L739-L819) directly. A [guest request](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/controllers/group-chat-agent-link.ts#L614-L668) needs a [manager decision](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/controllers/group-chat-agent-link.ts#L713-L749). | Admission can depend on who controls the incoming agent. |
| Apache Maka | A scoped tool can [change room members](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/native/src/owner/session_tools.rs#L2101-L2124). In the [creation test](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/native/src/owner/creation.rs#L586-L615), even a direct session has a parent. | Adding an existing session and creating a child provide separate precedents. |
| pi-intercom | [Resolve the target directory](https://github.com/nicobailon/pi-intercom/blob/d03e35fbc6320886fc49c1c2e1d4b9e35b6943a5/project-agent.ts#L25-L63), reuse a match or [explicitly open a visible pane and wait for registration](https://github.com/nicobailon/pi-intercom/blob/d03e35fbc6320886fc49c1c2e1d4b9e35b6943a5/index.ts#L1945-L1969). [Send confirmation](https://github.com/nicobailon/pi-intercom/blob/d03e35fbc6320886fc49c1c2e1d4b9e35b6943a5/index.ts#L2006-L2019) depends on settings and UI availability. | A directory with several possible recipients requires a specific target. This path has no Fleet membership decision. |
| pi-swarm | The [plan tool](https://github.com/huggingface/pi-swarm/blob/1159f9b546a7af901d20787f75e3ccb56f9a7dbe/src/index.ts#L708-L762) presents the team, briefs and workspace choices together. It requires interactive approval before starting the plan. | One approval can cover named resources. Its worker and verifier plan is a different organization from independent Roots. |

These are pinned source comparisons. Isolated checks exercised the rustX approval predicate across all 36 mode and extra-connection combinations and five pi-intercom target resolution cases, including ambiguous peers. They did not run full products or approval dialogs.

### Proposed rule for discussion

Let both Agent roles request a new Member directly. Only the Human can expand the scope of recruitment. Under ADR 004, every new Member can contact the team. Remove extra connections from the approval decision. Instead, consider the destination and what the new Member can do there. The Coordinator's read-only inspection rights cannot by themselves authorize a specialist to write files.

```mermaid
flowchart TD
    R[Coordinator or Member requests a new Root] --> V{Valid Run, caller and permitted tool?}
    V -->|No| D[Reject]
    V -->|Yes| P{Within human authorization, no mode increase and no explicit Ask?}
    P -->|Yes| C[Recheck destination, revision, capacity and budget]
    P -->|No| H{Human approves this request?}
    H -->|Yes| C
    H -->|No| D
    C -->|Valid| S[Bind one Member and address the initial brief]
    C -->|Conflict or exhausted| D
```

For example, a user may authorize automatic recruitment in the same Workspace with specified Member capabilities. A different Workspace, a template copy, a stronger mode or capabilities outside that grant need human review. Without a grant, ask. Show the requester, brief, destination, effective capabilities and model together. Approval never overrides a denial, raises a member limit or funds an exhausted budget. Check each subsequent recruitment independently. A roster limit bounds simultaneous membership but cannot bound cumulative creation if members keep leaving.

Open questions include whether to allow both roles to recruit automatically within that scope, how to express the initial authorization and whether to limit total recruits per Run. No new Spawn policy has been accepted.

## Research · Topology and direct contact

**Background for ADRs 003–006 · 2026-12-30**

Suppose A and B belong to the same team. Can A ask B a question without first configuring a connection? Can B answer? Can C read the exchange? Compare who can read the message, who receives a direct delivery and whose Session wakes.

In the current implementation, all members can read the [public Board](../fleets.md). A member needs an [outgoing edge](../../src/local_runtime/fleet/board.rs) for direct delivery. A reply by separate post needs the reverse edge. [Assigning pending work](../../src/local_runtime/fleet/task.rs) to another member also checks the outgoing edge, but assignment alone leaves an idle Session idle.

The following observations concern peer communication between existing Agents. They come from a static review of the linked revisions. Worker creation and reporting relationships are outside this comparison.

| Project | How A can reach B | What limits delivery |
| --- | --- | --- |
| Eta | During a reply, A can [mention other participants](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/conversations/engine.ts#L1260-L1360) in the shared conversation. | A mention can remain visible after the thread exhausts its wake budget. [Cross-group coordination](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/conversations/tools.ts#L167-L195) uses a separate request. |
| Ekko Studio | The host publishes a [group reply](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/sockets/group-chat.ts#L5034-L5061) and routes eligible mentions to [connected room Agents](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/services/group-chat/agent-clients.ts#L2760-L2767). | Agent handoffs require a structured target and must pass the room's chain policy. |
| JCode | A can [address a Session directly](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/client_comm_message.rs#L158-L239), including across Swarms. | [Channels and broadcasts](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/client_comm_message.rs#L316-L373) stay local. Channels use subscribers when present. Broadcast reach depends on the sender. |
| Kun | For an Agent-initiated [handoff](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/agents/agent-handoff-service.ts#L59-L72), the host intersects the original and current enabled rosters and includes designated Agents and the configured reviewer. | A follow-up handoff inherits the allowed recipients and [cannot expand the sources](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/agents/agent-handoff-service.ts#L107-L141) it passes on. |
| Apache Maka | A Room post addresses Sessions by mention. The sender and eligible accepted local targets can [join the roster through participation](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/state/src/room.rs#L581-L606). | The host [checks each local target](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/native/src/owner/rooms.rs#L1107-L1159) for restrictions including chat-only access, self-mentions, hop limits and the ability to reply. |

### Reachability and context isolation

ADR 004 establishes reachability. ADR 005 defines who can read a message. ADR 003 governs selection of recipients for activation.

The [current Board targeting rules](../fleets.md) send a member's `all` post to every outgoing peer. With full reachability, that would cover every other member. ADR 003 settles recipient selection independently of how Fleet determines reachability.

### Discussion · Waking a whole team

**Research supporting ADR 003 · 2026-12-30 · Communication only**

The current preference is to let peers contact one another freely and use instructions to guide recipient selection. A team-wide announcement, a request for responses and an actual model turn have different costs.

| Project | Can one Agent request responses from many peers? | What the host controls |
| --- | --- | --- |
| Ekko Studio | [Only the human room owner](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/sockets/group-chat.ts#L4450-L4458) can use `@all`. An Agent can [name multiple peers](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/sockets/group-chat.ts#L4826-L4868) in one reply. | The [handoff depth](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/services/group-chat/handoff-depth.ts#L1-L45) defaults to four. Depth does not bound the number of recipients at one step. |
| Eta | A single [list of named members](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/conversations/routing.ts#L26-L50) can [queue a reply per recipient](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/conversations/engine.ts#L1437-L1472). | The [thread counter](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/conversations/timeline.ts#L817-L834) counts each mention with at least one reply once, regardless of recipient count. |
| JCode | The coordinator can broadcast to the whole Swarm. A peer can address channel subscribers and request a wake. | [Delivery defaults](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/client_comm_message.rs#L81-L96) select Wake for a DM and Notify for a channel or broadcast. [Notify alone](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/client_comm_message.rs#L437-L506) starts no model turn. |
| Kun | A peer can [invite several members](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/rooms/room-peer-publication.ts#L120-L132). [Invitations bypass participation checks](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/rooms/room-peer-runner.ts#L125-L179). | [Separate limits](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/rooms/room-peer-types.ts#L5-L10) cover active members per room (6), responses per topic (32), and responses per member in that topic (8). Ordinary updates can still trigger a model-based participation check. |
| Apache Maka | A Room post can [name multiple Session IDs](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/api/src/contract/session_tools.rs#L573-L599). | The host checks targets individually. The [six-hop limit](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/api/src/contract/cross_root.rs#L64-L68) limits consecutive Agent relays. |

In a ten-member fixture, Ekko's owner check denied an Agent `@all`, while its mention validator and resolver accepted all nine named peers. Eta resolved nine peers and its SQLite query counted one mention for nine linked reply rows. These isolated checks did not run nine model turns.

Wake accounting remains open. Should one list of nine names and nine separate direct requests consume the same allowance when they activate the same nine peers?

### Example · A specialist joins mid-conversation

Today an [invited Session](../fleets.md) joins without connections. A [recruited Session](../../src/local_runtime/fleet/spawn.rs) starts with connections to its creator and any additional approved peers. Both can read public Board history.

Under ADR 004 both paths establish two-way reachability with the whole team. The [Board](../../src/local_runtime/fleet/board.rs) still records the exact recipients at publication and checks each binding before delivery.

```mermaid
sequenceDiagram
    participant A as A
    participant F as Fleet
    participant B as B
    participant C as New specialist
    A->>F: Post a question for B
    C->>F: Join before delivery
    F->>B: Deliver the original question
    B->>F: Ask C for a specific measurement
    F->>C: Deliver only the new question
    C->>F: Request earlier public posts if needed
```

C can receive the new question without manual configuration. Joining alone causes no replay, wake or automatic addition to C's model context. A deliberately addressed recruitment brief remains a separate delivery.

## Research · What does a coordination role change?

**Background for ADR 007 · 2026-12-30 · Organization / Role**

A specialist's duties, the default recipient of a question and the authority to approve a plan can belong to different members. The current [AgentCard](../../src/local_runtime/fleet/card.rs) has one role (`Member`) and separate duty text. This comparison covers existing peers. It excludes ownership of spawned workers.

| Project | What the role changes | What happens without a coordinator or on handover |
| --- | --- | --- |
| Eta | Each group has [zero or one Steward](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/conversations/groups.ts#L49-L57), initially the first member unless specified otherwise. The [group instructions](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/conversations/group-policy.ts#L33-L42) give that member synthesis and follow-up duties. The [host Captain](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/captain/service.ts#L103-L105) is separate. | [Explicit mentions take priority](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/packages/client-contracts/src/routing.ts#L25-L40). Without a Steward, an unaddressed user message wakes a sole member or nobody in a larger group. [Switching](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/conversations/steward.ts#L1-L11) leaves Sessions in place. Departure leaves the seat vacant. |
| JCode | One [Coordinator slot per Swarm](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/comm_session.rs#L1181-L1212) governs shared plans. The server [checks plan approval](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/comm_plan.rs#L349-L365) and gives the Coordinator wider broadcast reach. [Plan actions](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/tool/communicate.rs#L505-L525) are absent from the current advertised tool list. | On [Coordinator removal](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/swarm.rs#L1170-L1216), the server selects the lowest remaining non-headless Session ID if one exists. |
| Kun | A Room requires an [enabled default member](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/contracts/rooms.ts#L111-L140). The [coordination turn](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/rooms/room-request-runner.ts#L60-L73) selects that ID. The [role field](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/contracts/rooms.ts#L27-L36) separately limits [who can implement a plan](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/rooms/room-request-runner.ts#L124-L133). | [Explicit peer discussion](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/rooms/room-peer-dispatch-guard.ts#L8-L20) skips the coordination turn. Explicit execution requires it. [Open discussion](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/rooms/room-peer-runner.ts#L181-L189) can invite responses beyond the default member. |
| Ekko Studio | [Group Chat](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/services/group-chat/agent-prompt.ts#L52-L78) puts the Agent's description and participant list into instructions. [Room management](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/sockets/group-chat.ts#L4268-L4284) excludes Agent sockets. | No required Agent coordinator found in this path. [Optional routing](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/services/group-chat/message-routing.ts#L70-L116) can suggest or select a recipient for an unaddressed user message. |
| Apache Maka | A Session created from a Role freezes an [instruction, backend, skills and workspace snapshot](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/api/src/role.rs#L457-L481). Its [permissions](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/api/src/role.rs#L159-L184) can narrow the existing ceiling. | The [Room displays the role](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/native/src/owner/rooms.rs#L1528-L1536). No required coordinating Agent found in that path. [Layout changes](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/native/src/owner/rooms.rs#L288-L298) depend on Room ownership. |

Isolated checks exercised five Eta routing cases (Steward, explicit recipient, empty seat, departed Steward and sole member) and five Kun coordination cases (discussion, execution and automatic intent with no project inputs, a repository or a task). The other observations come from source review. No full service was run.

ADR 009 resolves the routing question raised by this comparison. The Coordinator receives unaddressed user work requests by default. An intentionally silent Board note stays silent.

## Research · How a Coordinator follows a request to an outcome

**Research supporting ADRs 010 and 011 · 2026-12-30**

Suppose two specialists must reconcile an interface change. Who needs to hear the question, who waits for each result, and what evidence allows the Coordinator to report an outcome? The same Session can play several parts in these references. A Fleet Coordinator remains dedicated to coordination.

### Eta · Group contact, requester and reviewer

* **Intake.** The Steward handles unaddressed user requests and synthesizes group work. Named peers can answer directly. [Conversation tools](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/tasks/tools.ts#L238-L269) depend on the Session's scope. A group member can [create a task for a peer](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/tasks/tools.ts#L878-L921) without holding the Steward role.
* **Return.** The executor [posts a summary and artifact references](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/tasks/runner.ts#L2206-L2231). Explicit recipients and an [eligible maker with `reactToResults` enabled](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/tasks/runner.ts#L2631-L2668) can wake, subject to the [group wake budget](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/tasks/group-wake.ts#L1-L24). Holding the Steward role alone does not subscribe a member to results.
* **Follow-up.** A [conversation watch](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/watches/conversation.ts#L1-L16) returns immediately and wakes its owner. A [task question](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/tasks/asks.ts#L1-L46) normally reaches the user. Optional maker-first handling allows an answer or escalation and falls back to the user after ten minutes. [Briefing instructions](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/conversations/briefing.ts#L32-L63) ask a result recipient to inspect deliverables and request fixes. In Fleet, a specialist would perform that technical review.
* **A stronger correlation example.** Eta's [cross-group reply](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/captain/service.ts#L1512-L1606) checks the open request ID and destination group, records resolution or refusal, and can wake the original requester or the source Steward if the requester has left. This is a separate protocol from ordinary group replies.

### JCode · Shared decisions and asynchronous waits

* **Decisions.** The server routes a [peer's plan proposal](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/comm_plan.rs#L262-L328) to the Coordinator and checks that seat on approval. The advertised tool list omits plan approval. The [root's instruction to integrate worker reports and keep implementing](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-base/src/prompt/swarm_prompt.md#L8-L10) belongs to the worker model and falls outside this peer comparison.
* **Waiting.** The [requesting Session](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/tool/communicate.rs#L1732-L1763) selects members, statuses and an `any` or `all` condition. A satisfied wait [returns immediately](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/comm_await.rs#L484-L510). Otherwise the server [records the outcome before delivery](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/comm_await.rs#L236-L266). [Client notification and model activation](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/background_tasks.rs#L283-L370) are separate. A local wake can start an idle turn or queue a soft interrupt for a busy requester.
* **Intervention.** The [watchdog](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/swarm_watchdog.rs#L85-L164) ignores Coordinators and running tools. It routes a fresh stall to the designated report recipient, falling back to the Coordinator. The server permits [same-Swarm history inspection](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/comm_sync.rs#L335-L373) by a Coordinator. Fleet's private exchanges and specialist histories remain outside that role under ADRs 005 and 007.

### When is it safe to synthesize?

Isolated checks exercised the pinned TypeScript and Rust functions with local fixtures. No full service or model ran.

| Wait | Observed result | Remaining question |
| --- | --- | --- |
| Eta waits for A in a group | A's completed message about a different question matched the [author and time or sequence filter](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/watches/event.ts#L637-L666). | Did A answer this request? |
| Eta waits for a task to be done | [Cancellation ended the wait](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/watches/event.ts#L571-L595) with an explicit cancellation label. | Is the missing result still required? |
| JCode waits for all peers | `ready`, `failed` and `crashed` all matched the [default statuses](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-protocol/src/comm_format.rs#L43-L51). The [predicate](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/comm_await.rs#L135-L147) returned true without checking a result. | Which peers supplied usable evidence? |

Three adjacent mechanisms clarify the alternatives. [Kun](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/rooms/room-request-runner.ts#L136-L157) can complete a coordination request while its tasks are still queued. [Ekko Person Flow](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/services/person/stage-flows.ts#L236-L256) waits for persisted branch results in the same group before advancing. [Maka](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/native/src/owner/rooms.rs#L1706-L1720) tells recipients who else was addressed so peers can divide the work directly.

ADR 011 adopts selective involvement. Which exceptions trigger automatic reporting, how a watch identifies the required results and what happens after the last wake credit remain open.

## Proposal · Coordinator collaboration model

**Partially accepted · 2026-12-31 · Organization / Role, Context Engineering and Budget**

The [Coordinator proposal](coordinator.md) covers goal clarification, work organization, public information, exceptions and optional synthesis. A requester can watch for specific replies or a set of results. Specialists handle any requested technical checks.

ADRs 009–013 record proposal items 3–4, 5–6, 7–8, 9 and 11 respectively. ADR 014 replaces the proposed handoff through a reviewer and Coordinator in item 12. ADR 015 settles the role set and how to express collaboration activities. ADR 019 settles Task authority. Roster changes and public edits remain under review.

## Deferred · Nested Fleets

**On hold · 2026-12-30 · Organization / Hierarchy**

How a child Fleet would participate in a parent Fleet remains open. The current design makes no exception to ADR 002 for nesting.
