# Fleet proposal · What each agent needs to know

**Status** Design proposal for review. [Fleet behavior today](../fleets.md) remains authoritative. The examples use invented tasks and revisions. No new command, default or limit below is active.

## Decision

Keep one independent Root Session per member. Give that Session a short, task-specific brief when someone explicitly asks it to act. Let it fetch more evidence by reference. Give the human a task page where they can see the request, the revision used, the result and the next decision.

Start with a direct handoff between two Members. One asks for a change and the other returns the result. [ADR 014](decisions.md#adr-014--members-can-deliver-directly-and-review-is-optional) makes review and Coordinator involvement optional. The example below includes an explicit request for a second check. [ADR 007](decisions.md#adr-007--each-fleet-has-exactly-one-dedicated-coordinator) limits the Coordinator's context, tools and hooks to coordination for the lifetime of the Fleet.

Three questions have different answers throughout the design.

| Question | Authority |
| --- | --- |
| What can this member look up? | Active Fleet membership for public team data, native permissions for files and tools |
| What entered this model request? | The receiving Conversation's committed request snapshot |
| What can this member act on? | Verified native input, current task ownership, approved capabilities and live checks at the operation |

## Where the current design creates work for the model

* [Assign and Claim](../../src/local_runtime/fleet/task.rs) put a task in `InProgress`. An idle member stays idle. [Ask on Board](../../web-console/src/app/FleetTasks.tsx) is a separate request. The member's [live activity](../../web-console/src/app/FleetCard.tsx) can describe unrelated work. Neither the assignment nor a busy indicator proves work on this task.
* A [Board post](../../src/local_runtime/fleet/board.rs) has a public body of up to 65,536 UTF-8 bytes and up to 16 file references. Its addressed recipients receive the body and references through [native delivery](../../src/local_runtime/session_runtime_manager/fleet_delivery.rs). A recipient list controls delivery. Every member can still read the post. A lookup can return up to 32 posts across Runs.
* [Membership and tool availability](../../src/tools/native/fleet.rs) are bound to a Root Attempt. The [permission task](../../src/runtime/permission/task.rs) gives precedence to Human input and preserves an existing task before accepting another delegation. An AgentCard description, quoted post or task lookup cannot replace this evidence.
* The [Context Engine](../context-engine.md) already owns the private Conversation's projected history, compaction and final request fit. More text in a delivered message can remain in many future requests. Adding a short summary beside that same message would still pay for both.

The first saving comes **before publication**. Put the actionable ask in a short delivery. Keep long evidence on the task or in an authorized file. Preserve ordinary free-form posts exactly as sent. A user can still deliberately send a long message. Show its size and audience before sending.

## One example, four different inputs

[ADR 015](decisions.md#adr-015--fleet-has-two-roles-and-expresses-collaboration-through-context-and-tasks) defines two organizational roles. In this example, preparing the table and checking its units are ordinary Tasks with different instructions, inputs and expected results. A short request can carry the same information in a message when tracking is unnecessary.

The team is preparing a design report. Task `T42` asks for a table with every input in millimetres. Decision `D7` changes the unit from centimetres to millimetres. The author publishes `table.csv` version `v3`. A separate review task `T43` targets `v3`. All members can navigate the same public record. The following shows only the **new Fleet material** alongside each member's own native context.

| Member and event | Include automatically | Fetch on demand | Leave out of automatic input |
| --- | --- | --- | --- |
| Coordinator receives a blocker | Goal, affected tasks, blocked dependency, owner, one unresolved choice and evidence references | Relevant decisions, task status and a concise finding from the specialist | Member transcripts, progress pings, raw check logs and full artifacts |
| Member preparing the table (`T42`) | Exact ask, current assignment, acceptance criteria, `D7`, input versions, permitted work scope and return target | Input file, interface spec, named peer's capability | Reviewer's scratch work, other tasks, full skill catalog of peers |
| Member checking units (`T43`) | Independent check, original public criteria, `D7`, exact candidate version, comparison base and required evidence | Actual file or diff, checks and cited source requirements | Author's rationale and self-evaluation before the independent check |
| Member with no request | Nothing. No new Attempt. | Public task and Board when explicitly requested | All automatic briefing and progress traffic |

Keep implementation and technical review in specialist Sessions. Use a separate clean Root for a blind review. A shared Board, a shared directory or a previously exposed Conversation cannot guarantee blindness. Filtering future additions cannot erase old messages.

### Example of the author's first request

The first block below is the exact short inbound message. The second is proposed native `TaskData`. Formatting illustrates the distinction. Identity comes from typed records, never from parsing the prose.

```text
[Fleet message M51 · Lin → Kai · T42]
Update the input table. Return a versioned file and the unit check to Lin.

[Fleet background · Run R8 · T42 r6 · assigned to you]
Duty       Prepare the table and return it to Lin.
Decision   D7 r2 replaces D7 r1. Output units are mm.
Inputs     I9 v4. Read the referenced file with your own permissions.
Accept     Every row has a value and unit. Report any missing source values.
Return     Reply on T42 to Lin. Reference the submitted version and check.
More       Two earlier decisions omitted. Inspect T42 for the decision history.
```

On the next tool step with no change, add **zero** Fleet text. If input `I9 v5` replaces `I9 v4`, include one correction at the next eligible step and retain the evidence for `I9 v4`. A finding about `table.csv v3` generated from `I9 v4` cannot validate the replacement input or a later table. If no current version can be established, report **version unknown** and request a stable reference.

### What changes for the reviewer

```text
First request    T43 · Check every row against D7 r2 and I9 v4.
                 Inspect table.csv v3. Return failed row IDs or the check result.
Progress only    No additional Fleet input.
Input replaced   I9 v5 supersedes I9 v4. Review of table.csv v3 is now historical.
                 Request a new submission. Preserve the v3 finding.
New submission   T43 · Review table.csv v4 against I9 v5. D7 r2 still applies.
```

The correction is background for an active reviewer. An idle reviewer needs a new addressed request. An explicitly requested Coordinator summary includes only the affected task, missing check, disposition, version, residual risk, next owner and references.

## Context and budget questions by role

Under [ADR 007](decisions.md#adr-007--each-fleet-has-exactly-one-dedicated-coordinator), evaluate the same collaboration event from both roles. For example, two specialists disagree on an interface value just as the last available automatic wake is spent.

| Design question | Coordinator | Member |
| --- | --- | --- |
| Context selection | Which conflicts require attention, and which conclusions and references suffice? | Which request, inputs and evidence does this specialist need to resolve the discrepancy? |
| Tools and hooks | Under [ADR 020](decisions.md#adr-020--the-coordinator-can-inspect-files-and-artifacts-read-only), which excerpts should a read-only file or artifact inspection return? How can reports be grouped without hiding a blocker or importing execution logs? | Which tools expose the relevant evidence, and which changes warrant an interruption? |
| Continuity | Which goals, decisions and open issues must survive across Runs? | Which working state remains relevant after a correction or handoff? |
| Context capacity | What space is needed to reconcile multiple reports and retain outstanding decisions? | What space is needed for the current task, tool results and corrections? |
| Automatic wakes | What triggers a coordination turn when several reports arrive together? | Which explicit requests warrant another execution turn? |
| Model cost and exhaustion | How much of the reserve is needed for escalation and final synthesis? What happens if that capacity runs out? | When should work pause, and how can a Member report the remaining blocker? |

The trial figures below are comparison points. Evaluate them separately for each role and measure total Fleet cost. ADR 013 reserves capacity within the Fleet budget. The amount and accounting remain open.

### Maintaining public Fleet information

Under [ADR 008](decisions.md#adr-008--the-coordinator-maintains-public-fleet-information), the Coordinator maintains information that any Member can find even when the Coordinator is idle. Under ADR 012, the Board carries public summaries and Tasks reference work and outcomes. A pin highlights an existing post. Keep the detailed evidence with its source.

```mermaid
flowchart LR
    A[Public findings and Task results] --> C[Coordinator]
    C -->|Summarize and cite sources| B[Board post]
    M[Member] -->|Look up current guidance| B
    B -->|Follow references| A
    C -->|Request action separately| M
```

Test a correction across Runs. A new Member should be able to find the current decision, see which earlier guidance it replaces and inspect the public source without replaying the discussion. Check separately whether an affected Member needs an addressed correction. Publishing a summary alone should consume no wake credit. Include the cost of preparing and updating summaries in the Coordinator budget review.

### Protect the Coordinator across Runs

A coordination question might ask which interface revision the team should use. Give the Coordinator the two conflicting values, the affected work, the specialists' conclusions and references. Ask a specialist for the missing check. Keep raw calculations in the specialist's Session. A direct address selects a recipient, but does not establish that the entire payload belongs in the Coordinator's context.

Test the boundary by capturing the Coordinator's first request and its requests after a long specialist exchange, compaction and a Run restart. Check that the unresolved choice and current decision survive, unrelated specialist text stays out, and the available tools and hooks remain limited to coordination. A successful summary cannot undo an earlier disclosure.

## How a member's context is assembled

### 1. Separate stable instructions, live facts and private memory

| Layer | Owner and lifetime | Admission rule |
| --- | --- | --- |
| System identity, tools, workspace instructions, skill guidance | Existing native configuration and admitted Attempt | For the Coordinator, admit only coordination instructions, tools and hooks. Preserve the admitted prefix. Never concatenate team text into it. |
| Private working history and summary | Receiving Conversation across Runs | Normal native projection only. No cross-Session history import. Joining does not trigger a summary or replay. |
| Request to act | Addressed, verified inbound from the existing delivery path | Preserve the original text and sender exactly once for specialists. Retain the source record for the Coordinator and admit only coordination-relevant input. Even a user posting on the Board is a Fleet source. |
| Current focus | Membership, active Run, linked inbound and task revision | One primary task with the relevant duty, criteria, dependency and return route. Other requests keep their own identities. |
| Changes since this member's last admitted facts | Versioned task data and explicit public decisions | Include only changes affecting this task. A replacement names the superseded version. |
| Reference material | Public task and Board records, file owners | Return compact references first. Fetch content under the recipient's own permissions, bounded and paginated. |

Do not create a shared vector index, another summarizer or a global team prompt for the first release. A normal specialist invitation reuses the invited Session's history. A recruit starts fresh and receives its brief once. For a different privacy boundary, create a fresh Root with an appropriate Workspace. A fork carries history.

### 2. Bind a request to a task explicitly

Extend **Ask on Board** with an optional structured task link. Capture `task_id`, `expected_revision` and existing recipient bindings in the publication transaction. Describe the requested activity in the message or Task instructions. Reject a stale revision with the current row and preserve the draft. Use the existing command ID and frozen delivery key. Never infer a link from `#42`, an agent name or a file path.

The composer shows two separate actions. **Assign** changes responsibility. **Ask on Board** previews a public ask and the selected recipients. Posting requires a live Run. An Agent can address any other current member under ADR 004. `@name` resolves to a selected membership before publication, with disambiguation for duplicate names. Text pasted into a post cannot wake extra members. Board-only means no delivery.

Carry the typed link through native inbound storage beside the correlation key. Verify it against the stored delivery and receiving Conversation. Resolve focus from the native selected input message, including after restart. If the current task is Human, scheduled, unrelated or cannot be verified, add no task brief for another assignment. Preserve other claimed inbound messages in native order. Show pending requests in the task view. Switching focus requires a fresh eligible request or explicit selection through the native conversation, never an inferred reassignment.

### 3. Select evidence deterministically

1. Capture the admitted Root binding and the selected message ID. Take one bounded read of the active Run, exact membership, linked task, duty revision and directly linked facts. Release the Fleet read before native commits. Do not put a live database handle into the contributor input.
2. Check the original binding, work scope and any explicitly linked input revisions. A mismatch yields a compact change notice and a path to inspect the task. Withhold stale instructions. The original message remains historical evidence. Recheck task revision, membership and result target on writes. A prompt cannot fence a filesystem write.
3. Start with the current task and binding. Follow with corrections and invalidations, acceptance criteria, direct prerequisite outcomes, role-specific evidence and optional recent changes. Resolve ties by stable task ID, source revision and source ID. Ignore similarity and wall-clock ordering. No transitive walk of all tasks.
4. Drop facts already represented by the same typed source and revision in this member's active projection. Merge repeated edits by author and file. Never merge distinct decisions, approvals, questions or addressed inbound. Mark quoted material as background with author, addressee and whether a response is pending. A quote cannot delegate work.
5. Render whole sections. Include a count, reason and lookup reference for omissions when space permits. Commit coverage only for admitted sections. A missing read or an omitted fact stays eligible. An empty delta emits nothing.

A receipt key includes producer, Fleet, Run, membership, task, source kind and stable source ID. Store the admitted revision and native anchor as its value. A single highest Board sequence is unsafe because independent delivery queues can advance around a blocked sender. Track versions per source, bound the active set to the focused task and discard superseded candidates. Receipts remain private to the receiving Conversation.

### 4. Distinguish edits from changes to the work

The existing task `revision` advances on every progress write. Keep it as the optimistic write guard. Add a separate `scope_revision` that advances on changes to instructions, criteria, assignment, release, retirement or closure. Reassigning A → B → A still changes the scope. A progress edit alone leaves the scope intact and injects nothing. At publication store the reviewed scope with the link. Later reads compare that scope and the current assignee, even when the row revision has moved on.

A structured handoff references the task scope, the explicit decision revisions, the exact input versions, the candidate reference and its version, check results, known limitations and intended next owner. Use a committed file revision or a retained immutable artifact where available. Record the actual version read. A finding applies to the inputs, decisions and candidate version it cites. If they change, show the difference to the Member so they can decide what to check again. Keep historical findings readable. Do not reopen closed tasks. Create a linked follow-up for later corrections.

Only deliberate publication creates shared evidence. A worker can submit a finding with evidence and confidence, but only a recorded decision by the designated owner can supersede an agreed requirement. A disagreement stays visible with both sources and one open question. Do not copy private Human instructions into the public decision. Ask the human to publish the applicable constraint explicitly.

### 5. Budget the additional material

These are **trial limits** for the additional Fleet contribution, measured after UTF-8 serialization including wrappers and references. They do not cap existing inbound text, existing history or tool results. Count those separately in the full request evaluation.

| Section | First focus or re-entry | Unchanged focus with changes |
| --- | ---: | ---: |
| Binding, duty and return route | 768 B | 256 B |
| Criteria, corrections and invalidations | 1,536 B | 768 B |
| Direct dependencies and evidence pointers | 1,024 B | 512 B |
| Role-specific changes | 512 B | 256 B |
| Omission notice and lookup | 256 B | 256 B |
| **Total ceiling** | **4,096 B** | **2,048 B** |

Allocate in priority order within the total. Higher-priority facts may borrow unused space from lower rows. Reserve the omission notice first when something will be omitted. Never split a decision or a file identity. If essential criteria cannot fit, emit only a bounded `inspect required` notice with task and revision, and require exact inspection before a structured submission. If the common assembler drops that notice too, the operation still checks the evidence. Optional Fleet material must not displace the Human request or trigger an extra summarization call. Use the existing request estimator and remaining fit check. A byte ceiling cannot guarantee token fit.

For the first release, use `fleet_task.inspect` for the exact task and existing file tools for evidence. Add targeted lookup by message ID to `fleet_board_read` before emitting single-message retrieval links. Keep its current paged history available. Bound optional excerpts and show the next range. A file reference exposes a path to the team. It gives no permission to read the bytes. A mutable path alone cannot serve as an immutable review target.

### 6. Preserve continuity and recovery

| Event | Required behavior |
| --- | --- |
| Fresh linked ask | Include the verified request once and the missing current facts. Apply the Coordinator's context boundary to both linked and unlinked messages. Unlinked specialist messages preserve existing behavior. |
| Another tool step | Evaluate once, even when fresh input and tool settlement coincide. Include only new facts. No polling turn. |
| Member is busy with another task | Keep native steering semantics. Never claim that observing the ask means the new task started. |
| Context compressed | If a necessary anchor has left the active projection, rebuild the minimal current facts on the next eligible fresh step. Treat a summary as historical context. Never replay a delegation as new input. |
| Cancel before start or transaction rollback | No contribution receipt, progress marker or request snapshot. Retry remains eligible. |
| Transport retry or overflow | Transport retry reuses frozen input. Overflow may change the history projection while retaining the admitted generation. No resampling, second wake or duplicate receipt. |
| Task reassigned, role changed or Run stopped | New steps revalidate the binding. Stop adding obsolete facts. Accepted input and independent native work can continue. A replacement cannot inherit an old result or wake. |
| Rejoin, restart, disband | A fresh membership or Run has no automatic backlog. Reopening the same Conversation preserves native history. Disband leaves accepted history intact. |

## Prevent coordination traffic from taking over

* **Progress** stays on the task. It can update a human view without sending mail or launching a model. An explicit question, review request or handoff is an addressed ask.
* **Automatic follow-up**, after the manual loop works, is opt-in per task. Preview the recipient, condition and message. An automatic ask consumes one credit per delivered-to membership, reserved atomically at publication with a unique event key. One trial to compare uses three credits shared across a root task and its descendants per Run and human checkpoint. Whether Coordinator wakes draw from this pool is open. Retries reuse the reservation. Reassignment, agent replies and child creation do not reset it. A new human checkpoint is explicit. Ordinary user posts and manual assignments are independent.
* **Exhaustion** keeps the update on the public task, records why nobody was woken, and creates one human decision. Show the exact pending actions before continuing. Stopping a Run invalidates pending automatic actions. Recheck the Run and recipient memberships before each new publication.
* **File changes** are hints scoped to an authorized shared Workspace and paths the recipient already used. Include the author, relative path, affected range when known and edit count. Coalesce before the next active step. Avoid sending raw diffs, absolute paths from another Workspace or claims of guaranteed conflict detection.
* **Stalls** warrant one visible warning per episode. Exclude known approval waits, pending input and active long-running tools. Missing observation is unknown. A warning never proves failure or triggers an automatic retry.
* **Completion** belongs to the task. A Member can share a result before or after completion. Only the existing Run controls stop collaboration.

## Product experience

Use Multica's task-centred navigation and subscription behavior within [rustX design conventions](../../DESIGN.md). Follow the [Fleet architecture decisions](decisions.md) for peer communication. Show observed exchanges with visibility checks. Use Tasks for everyday work. Use Board for shared discussion and a separate DM channel for private exchanges. Turn the existing [Needs you list](../../web-console/src/app/FleetPage.tsx) into a route to individual decisions.

```text
Fleet / Design review                 Needs you  2       Run active
Tasks   Board   Members

Task                 Owner     Work                 Evidence
42  Input table      Kai       Submitted            table.csv v3
43  Unit check       Mei       Waiting for input    I9 v5 replaces v4

43  Unit check                                           Open Session
Question      Recheck the table against the revised input?
Impact        The previous review covers v4 only.
Evidence      Input v4 → v5     Table v3     Decision D7
Actions       Review in Session      Inspect version change
```

* **Task detail** keeps the brief, public decisions, dependency state, latest submission and activity together. Display assignment, native acceptance, committed input and reported result as separate facts. Link a request only with matching evidence. An unavailable link shows “Unknown”.
* **Member detail** shows duties, assigned tasks, observed activity and the last linked request. The human with access to the Session can expand **Context used** to see included source versions, why they were chosen, omitted counts and a link to the frozen Trace. Show a separately labelled current preview for the next ask. Keep private request text, hidden reasoning, tools and history out of the shared AgentCard and Board.
* **Needs you** groups by task but retains each question's identity. Prioritize blocked decisions and changed inputs. Opening an item marks it read. Only the owning Session resolves its approval or question. A new revision keeps its own pending item. Subscribing to status changes never subscribes the model to additional input.
* **Interaction** uses the existing table, drawer, badges and disclosure. Keep one primary action, return focus on close, preserve drafts on conflict and never resend an uncertain write. On phones show list or detail with a back action. Theme, resize, selection and inspection have zero execution effects.

## Delivery sequence and acceptance

| Stage | Independently useful change | Evidence before moving on |
| --- | --- | --- |
| 1 · Explicit handoff | Add typed links and a public audience preview to Ask on Board. Carry the link with inbound. Connect task, recipient and committed request in the inspector. Keep manual assignment. | One ask reaches exactly the selected bindings. Free text cannot forge a link. A busy member with another focus never shows a false start. |
| 2 · Per-member context | Add the bounded native contributor and omission lookup. Initially use task, duty, existing references and changed revisions. Introduce structured criteria and decisions alongside the owner that stores them. | Captured inputs match the role matrix, budgets, omission and recovery cases below. An unchanged step contributes zero bytes. |
| 3 · Referenced inputs | Carry the relevant version with a message or tracked Task. | A request to check a table and a request to correct it use identical operations. A finding on a previous version stays associated with that version. |
| 4 · Bounded automation | Add explicit follow-up conditions, shared wake credits, file hints and stall warnings. | Concurrent triggers, duplicate delivery, Stop and restart cannot double-spend credits or wake replacement members. Verify isolation before enabling any default. |

### Implementation boundaries

* Fleet owns links, decisions, task revisions and eligibility. Extend [member tools](../../src/local_runtime/fleet/member.rs), typed App Server requests and the [Fleet store](../../src/local_runtime/fleet/schema.sql) together. Preserve receipt checks and the existing single-dispatcher ordering. No Fleet transaction waits on Conversation storage.
* Bind a read-only Fleet capability at [Attempt admission](../../src/runtime/conversation_runtime/admission.rs). Add a typed native contributor in the existing `TaskData` lane. Expose only the verified focus and finite immutable observations through a bounded, cancellable read. Keep Fleet-specific selection out of adapters and generic [assembly](../../src/context/assembly.rs).
* Use [native contribution receipts](../native-context-contributions.md), [request preparation](../../src/agent/execution/request.rs) and the existing start transaction. The local committed start proves inclusion in a specific input. Provider receipt, model understanding and completion require separate evidence. Historical Trace never re-reads today's Fleet state to reconstruct yesterday's input.
* Extend native typed metadata, schemas, Web and TUI inspection together. A deleted or unavailable source may still have a frozen historical anchor. Respect current Session access on every inspection.

### How to tell if the extra context helped

Replay the same task set on the baseline and proposed versions with fixed models, budgets, tools and starting files. Include a simple handoff, conflicting units, reassignment during a tool, late review, two simultaneous asks, a blocked sender, a 100-post noisy Board and compaction followed by restart. Alternate run order. Use a scripted provider for deterministic assertions and separate blinded human grading of real outputs.

| Check | Proposed release criterion |
| --- | --- |
| Context isolation | Unique markers from another Session, unrelated task changes and unaddressed asks never appear through automatic contribution. Test explicit public lookups separately. No new grant from any Fleet material. |
| Correctness | Every review names the inspected version. Zero false completion, stale acceptance, lost essential corrections or duplicate wakes in the scripted cases. |
| Cost | Record complete prepared input estimates, inbound bytes, contributed bytes, lookup calls and summary calls separately. Compare total input per accepted task, including failed attempts. Target at least 25% lower median input on the noisy workload against manual Board retrieval, with no drop in acceptance rate. Measure this target in the pilot. |
| Human effort | Record interventions, time to first useful action and time to resolve. In a three-question scenario, reach the owning decision in one selection and return to the next outstanding item without searching chat. |
| Negative control | A single short ask with no dependencies needs no extra model call or mandatory lookup. Report any additional input honestly. If cost rises without better results, narrow the selection rule. |

Use [Fleet delivery witnesses](verification/README.md) for closure and lane ordering. Extend [frozen input verification](../../.agents/skills/verify-request-input/SKILL.md) with a two-member capture, pre-start cancellation, failed commit, retry, compaction and reopen. Compare the actual provider capture with the local snapshot and Web/TUI Trace. Run paired TLA+ and Lean checks when the corresponding lifecycle changes. Test desktop and narrow layouts, keyboard navigation, both themes and reduced motion. These are implementation gates for future work.

## Reference implementations

| Project | Specific mechanism used in this proposal |
| --- | --- |
| OpenIdea | [Addressed wake rules](https://github.com/l0ng-ai/openidea/blob/35b9235bdc7bdb7baf99d82b0c606f694a4e7a41/crates/ide-agent/src/swarm.rs#L266-L322) and [completion checks](https://github.com/l0ng-ai/openidea/blob/35b9235bdc7bdb7baf99d82b0c606f694a4e7a41/crates/ide-agent/src/swarm.rs#L524-L548). Keep rustX's existing frozen recipients and independent Sessions. |
| JCode | [File notices](https://github.com/1jehuang/jcode/blob/a4c8305e34c04b4f1d91b89e17fe2bc562cb43ec/crates/jcode-app-core/src/server/file_activity.rs#L99-L226) and [watchdog](https://github.com/1jehuang/jcode/blob/a4c8305e34c04b4f1d91b89e17fe2bc562cb43ec/crates/jcode-app-core/src/server/swarm_watchdog.rs#L1-L20). Use compact, scoped observations. |
| Eta | [Briefing](https://github.com/0xfe-project/eta/blob/b012360ca600d123f9576c459ec148ccadbf8e9b/apps/eta/src/conversations/briefing.ts#L71-L195), [dependency rules](https://github.com/0xfe-project/eta/blob/b012360ca600d123f9576c459ec148ccadbf8e9b/apps/eta/src/tasks/graph.ts#L6-L67) and [wake budget](https://github.com/0xfe-project/eta/blob/b012360ca600d123f9576c459ec148ccadbf8e9b/apps/eta/src/tasks/group-wake.ts#L1-L24). Narrow background to the current task and share the proposed limit across descendants. |
| Multica | [Agent profiles](https://github.com/multica-ai/multica/blob/e1845ed528e6be6b9b3efdb54d1d3096c851ef2e/apps/docs/content/docs/agents.zh.mdx), [Inbox](https://github.com/multica-ai/multica/blob/e1845ed528e6be6b9b3efdb54d1d3096c851ef2e/apps/docs/content/docs/inbox.zh.mdx) and [notification settlement](https://github.com/multica-ai/multica/blob/e1845ed528e6be6b9b3efdb54d1d3096c851ef2e/server/internal/inbox/settle.go#L14-L19). Keep human attention separate from agent wake-ups. |
