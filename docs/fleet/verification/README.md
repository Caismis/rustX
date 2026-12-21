# Fleet verification and release gates

[Architecture draft](../README.md) · The models check candidate protocols. They do not establish correctness of a future Rust implementation. Production behavior needs native integration tests and a fresh model-to-code review.

## Reproduce the protocol checks

Use Python 3, Bash, Java and an absolute `TLC_JAR` path to `tla2tools.jar` (reviewed with TLC 1.7.4 and 2026.12.11.005309). Run from the repository root.

```sh
export TLC_JAR=/path/to/tla2tools.jar
bash docs/fleet/verification/check.sh
python3 docs/fleet/verification/spawn.py
```

The runner prints a fresh temporary directory containing configs, logs and counterexample traces. The negative cases are expected to fail inside TLC. Positive cases require a successful exit and a clean TLC report. Negative cases require a nonzero exit and the expected violation. The unfair case specifies only `Progress` and accepts either `Temporal properties were violated.` or `Temporal property Progress was violated.` The Python search checks its own negative controls. Run without Python optimization so assertions are enabled.

## Delivery model

[FleetDelivery.tla](FleetDelivery.tla) checks one logical post to two frozen recipients. `Post` represents one durable Board transaction. `Prepare` is volatile. `Accept` represents either native enqueue or immediate adoption and start. `Adopt` moves queued input to canonical history. `ChangeRun`, `ChangeMember` and `Delete` represent committed changes. `Settle` records that all targets have terminated. `CrashReopen` drops prepared work at any cut and can repeat. An unacknowledged commit remains visible in the next durable state. `posts`, `receipts` and `bad` are history monitors, never dispatch inputs.

| Check | Observed result under the model bounds |
| --- | --- |
| Safety | 9,341 generated states, 2,000 distinct. No duplicate post or receipt, late acceptance or premature settlement |
| Progress | Same graph. Pending eventually settles or the Fleet is deleted under weak fairness of preparation and settlement and strong fairness of acceptance |
| Without fairness | A pending record can remain forever even after eligibility disappears |
| `post` | A repeated command creates two posts |
| `key` | Forgetting adopted receipts permits another acceptance |
| `fence` | Prepare → Stop → Accept violates the closure boundary |
| `run` | Stop → Restart revives an old delivery |
| `member` | Leave → Rejoin admits work for an old identity |
| `partial` | One departure permits settlement while the other recipient remains eligible and unserved |

The two targets have nine combinations of absent, queued and adopted receipts. User removal is excluded by the native mutability rule for Fleet input. The model assumes a serialized logical writer for each target, stable payloads and identities, atomic transactions within each owner, and working storage. It abstracts unsuccessful temporary attempts as delay. It does not model a global transaction, database corruption, physical cleanup, repeated Run generations beyond one replacement, concurrent independent writers, loss of native history, cold-load implementation or model execution. The Progress property requires eventual service. It does not guarantee that an Agent answers or a business goal completes.

**Open proof obligation.** There is one post in the model. Per-direction FIFO is an agreed contract that remains unverified. Extend to at least two distinct posts, overlapping target sets, independent senders, retry overtaking, acknowledgement loss, cancellation and repeated restart. Require native sequence order for each eligible lane and demonstrate that an unrelated destination can progress. Include a negative case that dispatches the second post before the first is resolved.

## Spawn model

[spawn.py](spawn.py) uses breadth-first search over one Spawn competing with Invite for the last slot. Each edge represents one owner transition. A crash drops volatile preflight. A crash without that preflight leaves the same state. The search includes creator exit, Stop, Restart, Delete, native resource creation, competing Session binding, branch changes and native deletion. It checks 180 states and 456 transitions.

| Removed constraint | Witness |
| --- | --- |
| Capacity reservation | Reserve → Invite overbooks the last slot |
| Final authority | Reserve → create Workspace → ensure Session → Stop → bind |
| Target revalidation | Reserve → create Workspace → ensure Session → switch branch → bind |
| Native operation lookup | Reserve → create Workspace → ensure Session → crash → create a second Session |

Binding, edges and completion are one logical commit. Delete represents logical closure. The model checks safety under these assumptions. It does not prove recovery progress, approval validity, resource-copy safety, lock ordering or eventual physical cleanup.

## Workspace instantiation checks

WORKSPACE-01 must exercise the [allowlist](../README.md#workspace-instantiation) through the native filesystem owner.

- Instantiate blank and derived Workspaces in the same Execution Environment. Reject a cross-environment copy before writing. Compare effective sources and capabilities, including User shadowing. Check excluded `.agents/tools/`, uninstalled plugins, missing dependencies and continued use after source removal.
- Reject literal Provider and MCP credentials, unsafe references, escaping links and source replacement during staging. Check redacted errors and private cleanup. Verify destination Host authorization, hook execution and tool digests, Client credential grants and plugin policy independently.
- Race matching create requests. Kill after reservation, staging, directory publication and registration, then retry the same `operation_id`. Require one destination and one registration. Reject payload changes and retries after deletion. Race cleanup with Session use and shared directories.

## Native evidence and remaining tests

The initial review used commit `0a7cec2ea`. Selected Rust suites passed 49 durable, 37 runtime and request, 12 admission, 8 real process-death and 8 lifecycle cases. These are historical baseline results, not a Fleet end-to-end test. The existing [durable verification skill](../../../.agents/skills/verify-rustx-durable/SKILL.md) and [request verification skill](../../../.agents/skills/verify-request-input/SKILL.md) describe the original models. The observed TLC state counts were 133 for FinalSettlement, 6,516 for RequestInput and 121 for Summary. Each model has its own assumptions and scope.

| Native boundary | Evidence to retain | Fleet integration gate |
| --- | --- | --- |
| [Inbound contract](../../invariants.md) and [SQLite acceptance](../../../crates/rustx-durable/src/sqlite/inbox.rs) | [Existing Inbox tests](../../../crates/rustx-durable/src/sqlite/inbox/tests.rs) and [process death tests](../../../tests/boundary/durable/process_death/conformance.rs) | Kill on either side of publication, native commit, adoption, settlement and deletion. Check queued and immediate start, lost replies, cold reload and concurrent retries |
| [Session lineage](../../../src/local_runtime/session_controller/lineage.rs) and [deletion](../../../src/local_runtime/session/deletion.rs) | [Session Controller tests](../../../src/local_runtime/session_controller/tests.rs) and [residency rules](../../runtime-residency.md) | Race Join with Join, Branch, delete and unload. Block native commit during Stop, retirement and deletion. Verify no late effects or accidental branch retargeting |
| [Admission](../../../src/runtime/conversation_runtime/admission.rs) and [permission evidence](../../../src/runtime/permission/task.rs) | Test `task_evidence_requires_ordinary_human_or_delegated_input` explicitly excludes Fleet today | Admit verified delegations, reject forged evidence, preserve explicit denials, reject stale grants even inside previously frozen tools |
| [Request input](../../../crates/rustx-durable/src/sqlite/request/document.rs) | Frozen retry, prefix reuse, compaction and native wake tests | Compare captured requests through steering, compaction, Join and Leave. Ensure no duplicate adoption, history replay or per-message prefix rebuild |
| Native creation and templates | Effective configuration, permission and workspace identity at creation | Force faults after each creation step, race Invite for capacity, exercise path escape and secret handling, verify no duplicate or silently elevated resource |
| [Native Scheduler](../../scheduler.md) and independent controls | Fixed target, missed occurrence, permission and interruption contracts | Exercise Stop All partial failure, independent schedules after Stop, supervisor reassignment and lack of automatic membership on Fork |

### Binding, delivery and authority checks

FLEET-01 must demonstrate the following races against native owners. Repeat binding checks for Invite and Spawn in FLEET-03.

- Race Join with a competing Fleet, branch publication, Switch before unload, archive, deletion after preview, explicit `thread/resume` of another node, initialization retry, storage-only access and replacement. Reject archived targets and mismatched writable residency. Verify stopped bindings after reopen, exact cold load, read-only history and independent Fork.
- Pause the physical Inbox writer after authorization. Cancel the caller and race Stop, Leave, Retire or Delete. Reopen after closing intent and after native commit. Verify that closure waits or fences, that a failed lookup never counts as absence and that unrelated Sessions progress. Check the [lock order](../README.md#binding-and-commit-order) during shutdown.
- Retry queued and immediately adopted input after the clock advances. Require the same native ID, sequence and timestamp with no second wake or Attempt. Reject changed payloads and untrusted keys. Exercise overlapping broadcasts across scan pages with a blocked target and independent User and member lanes.
- Reject all new Board posts while stopped, including untargeted posts and mentions. Allow history reads and private Human input. Race publication with Stop. Every committed post belongs to exactly one Run. Restart must never replay it.
- Compare live and recovered task selection after mixed Human and multiple delegated inputs. Verify first eligible delegation and Human precedence. Exercise steering, compaction, process loss and Fleet deletion. Reject forged Fleet tags, copied history and summary text. User Board messages cannot confer Human Schedule or Goal grants.
- Freeze a request before Join, Leave or Restart. Retry with unchanged input and catalog. Refresh later requests at native boundaries and reject old grants at tool execution and commit. Fork may retain provenance but must inherit neither executable delegation nor Fleet tools bound to the source.

## Task and navigation acceptance checks

These are implementation gates for the [shared task contract](../README.md#shared-work-records). The delivery and Spawn models above do not cover them.

- Use independent SQLite connections to race two claims, claim against assignment and claim against a user edit on the same revision. Exactly one write wins. Verify one increment, the winner's snapshot on authorized conflicts and no silent retry.
- Exercise each operation as user, creator, assignee and unrelated member. Check stale user revisions, generic edits attempting reassignment, wrong-way or indirect edges, other Fleets, stopped Runs and rejoined Memberships.
- Race assignment against edge removal and target departure. Only an edge present at commit permits assignment. Later edge removal retains it. Race completion against release, Leave and Retire. Verify that departure releases only unfinished assignments and stale writes cannot affect a subsequent claimant.
- Exercise user assignment and reassignment across disconnected members while stopped. Reject User as assignee. Verify user release, completion and cancellation. Replace progress without changing status and retain the latest report across reassignment, departure and terminal transitions.
- Retry after a lost commit reply with the original, now stale revision. Require the original outcome before revision checks, reject conflicting operation reuse and deny disclosure after access loss. Verify no duplicate creation or second revision increment. Check terminal history, Stop and Restart, and the absence of implicit wakeups, Inbox writes or Session Todo changes on task edits.
- Open a Member card, use the full native Session in the main area and return to the Fleet. Exercise simultaneous members and confirm each draft, approval, steering action and interrupt remains bound to its intended target.

Each PR must verify its exposed operations. Complete the full set for the owning Issue before closing it. Before implementation sign-off, map every modeled commit and guard to real code, inject faults at those boundaries, and replay failing traces against the implementation. Keep unknown outcomes visible. A green bounded search cannot replace those tests.
