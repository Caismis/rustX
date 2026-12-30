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

## Deferred · Nested Fleets

**On hold · 2026-12-30 · Organization / Hierarchy**

How a child Fleet would participate in a parent Fleet remains open. The current design makes no exception to ADR 002 for nesting.
