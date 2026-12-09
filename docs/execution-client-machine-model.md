# Machine-level Execution Client

Status: Proposed. This decision follows [Execution Protocol and Binding Arbitration](execution-protocol.md). The implementation base is `85907bb0e1c22a20715ab0046657ee11aea8c8f9` on `feat/machine-client-workspaces`.

## Goal

The Web workspace picker opens at the target Client's HOME and can browse to any directory the Client can access. Selecting a directory registers a workspace that can be used immediately, including before a Session exists. Workspace settings live in its `rustx.toml`, and skill, MCP, and other workspace resources live under its `.agents` directory.

## Ownership

- The **Client** owns the physical filesystem and process execution for an environment. Startup reports its identity, default cwd, explicit HOME, platform roots, capabilities, and the User resource root. Management file requests carry absolute paths in the Client's namespace. The data and control lanes remain paired.
- The **Server** owns machine connections, workspace registration, configuration and resource interpretation, Session admission, and settlement. It identifies registrations by environment and directory identity, and routes all physical workspace I/O through the Client. Registration records are Server state. Authored settings stay in the workspace.
- The **Host** mediates the Web UI and presents Server state. It uses Client directory results when presenting paths, errors, and workspace actions. Existing Host-local facilities outside workspace registration and execution retain their own contracts.
- A **Session** binds to a workspace and owns one active execution context at a time. cwd, environment, stdio MCP, Python, processes, output, tickets, and cancellation belong to that context. Two Sessions can share a machine connection and retain independent execution state. The control lane must remain reachable while data delivery is backpressured.

Connection authentication, tool permissions, approvals, framing bounds, and existing operation settlement continue to apply. Directory registration uses an OS identity check and context creation rechecks the registered root where needed. Browse requests perform ordinary directory I/O.

## Wire revision

The base speaks Execution Protocol v12 at `/execution/v10`. Use v13 for the machine-level wire change. The baseline constant and the history of the execution protocol and transport in all locally available refs show no assignment of v13. The WebSocket route is independently versioned. Update the wire DTOs and all callers together, including bootstrap, admission, control pairing, delegation, inventories, and fixtures. Reject incompatible revisions. Remove session-bound launch and picker paths as the shared path replaces them, and discard obsolete Host registry rows without migrating them.

## Observation method

Use the real Execution Client binary under one build profile. Measure a 20-level navigation with a reused process and per-request startup, including a baseline using v12 admission. Run sorted directory candidates on real and generated directories. Collect scan, match, and return counts, wall times, peak RSS, and encoded frame bytes. Compare path resolution and inode work with the same RPC and fixture. Report P50 and P99 from repeated samples and identify which transport each timing includes.

Check distinct A/B file targets and HOME independently of the User resource root. Shared execution and control settlement require two live Session contexts on one paired Client. The remote correctness check requires the actual Web entry point, an isolated Client filesystem, and a Server-side path decoy. Record any unavailable observations explicitly.

## Observations

Pending phase A prototype measurements.
