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

Keep a single current membership per Session within a ProductRoot. This gives the Session one unambiguous team context for its Fleet tools, directed connections and assignments. The [Fleet schema](../../src/local_runtime/fleet/schema.sql) enforces this through the `effective_session` unique index on memberships where `departed = 0`.

Stopping a Run preserves membership. To move a Session to another Fleet, first release its membership by leaving, removing the member or disbanding the team. Joining again creates a fresh membership with no connections. It cannot receive deliveries addressed to the old membership.

```mermaid
stateDiagram-v2
    [*] --> Unbound
    Unbound --> InA: Join Fleet A
    InA --> InA: Stop or restart a Run
    InA --> Unbound: Leave, remove or disband
    Unbound --> InB: Join Fleet B
    InB --> Unbound: Leave, remove or disband
```

## Open · Topology and direct contact

**Under review · 2026-12-30 · Organization / Topology**

Suppose A and B belong to the same team. Can A ask B a question without first configuring a connection? Can B answer? Can C read the exchange? Compare who can read the message, who receives a direct delivery and whose Session wakes.

In rustX, all members can read the [public Board](../fleets.md). A member needs an [outgoing edge](../../src/local_runtime/fleet/board.rs) for direct delivery. A reply by separate post needs the reverse edge. [Assigning pending work](../../src/local_runtime/fleet/task.rs) to another member also checks the outgoing edge, but assignment alone leaves an idle Session idle.

The following observations concern peer communication between existing Agents. They come from a static review of the linked revisions. Worker creation and reporting relationships are outside this comparison.

| Project | How A can reach B | What limits delivery |
| --- | --- | --- |
| Eta | During a reply, A can [mention other participants](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/conversations/engine.ts#L1260-L1360) in the shared conversation. | A mention can remain visible after the thread exhausts its wake budget. [Cross-group coordination](https://github.com/0xfe-project/eta/blob/c1f65bd5b5d28155a70597ea7213da13c66ecfe4/apps/eta/src/conversations/tools.ts#L167-L195) uses a separate request. |
| Ekko Studio | The host publishes a [group reply](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/sockets/group-chat.ts#L5034-L5061) and routes eligible mentions to [connected room Agents](https://github.com/EKKOLearnAI/ekko-studio/blob/cd89f31b8d74bdfeead496f9ef4c4b4676c2d15c/packages/server/src/modules/studio/services/group-chat/agent-clients.ts#L2760-L2767). | Agent handoffs require a structured target and must pass the room's chain policy. |
| JCode | A can [address a Session directly](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/client_comm_message.rs#L158-L239), including across Swarms. | [Channels and broadcasts](https://github.com/1jehuang/jcode/blob/c1cca8dd8fe821901c4c29b4e310f74ca962a1b1/crates/jcode-app-core/src/server/client_comm_message.rs#L316-L373) stay local. Channels use subscribers when present. Broadcast reach depends on the sender. |
| Kun | For an Agent-initiated [handoff](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/agents/agent-handoff-service.ts#L59-L72), the host intersects the original and current enabled rosters and includes designated Agents and the configured reviewer. | A follow-up handoff inherits the allowed recipients and [cannot expand the sources](https://github.com/KunAgent/Kun/blob/0e7a5b7251b006d08be3af1cebf57c4afb35442c/kun/src/agents/agent-handoff-service.ts#L107-L141) it passes on. |
| Apache Maka | A Room post addresses Sessions by mention. The sender and eligible accepted local targets can [join the roster through participation](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/state/src/room.rs#L581-L606). | The host [checks each local target](https://github.com/apache/maka/blob/88205c6c9f17524b402021fa685b81943bf36535/plugins/agent/native/src/owner/rooms.rs#L1107-L1159) for restrictions including chat-only access, self-mentions, hop limits and the ability to reply. |

### Discussion · Default reachability and context isolation

**Open · 2026-12-30 · Communication only**

The current preference is to let every pair of Fleet members contact each other by default. This would remove the need to configure links manually. Context isolation remains a design principle. Task delegation is a separate discussion. No topology change has been accepted.

Consider A asking B a question while C works independently. Under this option, A can address B and B can reply without configuring either direction. C can look up a public exchange, but the exchange alone should neither wake C nor add text to C's model input. This preserves the distinction between public visibility and automatic inclusion. It does not provide confidentiality.

One consequence of the current [Board targeting rules](../fleets.md) needs review. A member's `all` targets every outgoing peer. With full reachability, that operation could deliver to every other member. Should publishing for everyone to read require a separate choice from asking everyone to act?

## Deferred · Nested Fleets

**On hold · 2026-12-30 · Organization / Hierarchy**

How a child Fleet would participate in a parent Fleet remains open. The current design makes no exception to ADR 002 for nesting.
