# Fleet Coordinator collaboration proposal

**Partially accepted · 2026-12-31 · Pending implementation**

[ADRs 007–013](decisions.md#adr-007--each-fleet-has-exactly-one-dedicated-coordinator) define the accepted role, creation, default routing, peer autonomy, asynchronous watches, public information and budget reserve. The detailed policies and [division of review and delivery](#technical-review-and-delivery) remain proposals. [Current Fleet behavior](../fleets.md) still applies.

## What the Coordinator owns

The Coordinator owes the user an account of the objective, the evidence collected so far and the next decision. Members own their technical work. Runtime tracks who was asked for what and which responses have arrived. Nobody has to copy the Coordinator on an ordinary peer exchange.

| Responsibility | Coordinator action | Observable result |
| --- | --- | --- |
| Manage the objective | Clarify constraints and agree with the user on what would demonstrate success. Identify any required independent checks. | A short Board post states the public goal, constraints, required outcomes and open questions. Private instructions stay private. |
| Organize work | Ask a peer directly for a short answer. Create a Task for work that needs an owner, a deliverable or follow-up. Identify which results are required together. | Each request names its recipient, expected response and applicable input. A Member can accept, decline or explain a blocker. |
| Maintain public information | Publish a concise summary when a decision changes, a conflict affects others or a milestone is reached. Link the original sources. | A Member joining later can find the current guidance and trace corrections without waking anyone. |
| Handle exceptions | Ask the affected specialists to resolve technical disagreements. Bring the user a decision when scope, authority, cost or an unresolved trade-off requires it. | Each exception identifies the affected work, options, consequences and who can resolve it. Independent work can continue. |
| Deliver outcomes | Compare the available results and review findings with each agreed criterion. Give the user a conclusion, supporting references, gaps and any remaining choice. | The user can distinguish a partial result from a supported conclusion. Delivery leaves the Fleet available for follow-up. |

## One interface change

The user asks whether revision R2 can replace R1. The evidence required is a shaft fit check and a bearing clearance check against the same revision. The specialists have already agreed to perform their respective checks. These labels are illustrative. Each participant works in an independent Root Session.

```mermaid
sequenceDiagram
    participant U as Human
    participant C as Coordinator
    participant F as Fleet runtime
    participant A as Shaft specialist
    participant B as Bearing specialist
    U->>C: Can we adopt R2? Require both checks.
    C->>F: Publish criteria and create two Tasks
    C->>F: Address A and B and watch both required results
    F->>A: Check shaft fit against R2
    F->>B: Check bearing clearance against R2
    Note over C: End the turn. The watch persists.
    A->>B: Clarify the datum directly
    B-->>A: Confirm the datum
    A->>F: Fit passes on R2, report A2
    B->>F: Clearance report B1 covers R1
    F-->>C: R2 clearance missing, B1 references R1
    C->>F: Request a recheck from B and update the watch
    F->>B: Recheck clearance on R2
    B->>F: Clearance fails on R2, report B2
    F-->>C: Both R2 reports received
    C->>F: Publish the finding and references
    C-->>U: R2 fails clearance. Keep R1 or request a revision?
```

The Coordinator can deliver a well-supported negative answer. A missing report instead calls for an incomplete assessment. If the user requests R3, retain the earlier findings as history and ask only for checks affected by the change. A closed Task stays closed. Link any follow-up Task to the earlier work.

## Technical review and delivery

**Item 12 · Under review**

Distinguish three questions. Does the evidence support a technical finding? What do the findings establish about the user's objective? Who can decide to adopt the result?

| Participant | Proposed responsibility | Limit |
| --- | --- | --- |
| Authoring Member | Submit the result, inputs, exact revision, checks performed and evidence references. State limitations. | Label self-checks as such. They cannot satisfy an independent review requirement. |
| Reviewing Member | Inspect the actual submission against the applicable criteria. Give a finding for each criterion, with evidence and any required correction. | A review is a duty on a Task. If independence is required, use a different qualified Member. Missing access or an unavailable reviewer leaves the check outstanding. |
| Coordinator | Map criteria to current findings, reconcile scope and versions, identify gaps, seek clarification and present the supported conclusion. | Refer technical disputes to specialists. Do not rerun calculations, vote on correctness, waive a check or infer acceptance from a closed Task. |
| Human or authorized decision maker | Decide whether to adopt, request rework or change a constraint. | The report records any authorized exception separately from the technical finding. |

Use a direct reply for ordinary advice. For a deliverable, agree on the required checks when defining the work. Request a separate review Task when the user requires independence or the team agrees a consequential finding needs verification. Link the review to the submitted revision. If the version changes, retain the original review as history and request a new check where affected. A second Member alone cannot guarantee blind review.

For example, a bearing specialist may report that R2 fails clearance. An independent reviewer can confirm the report is correct while also concluding R2 fails the requirement. The Coordinator can recommend against adopting R2 and cite both findings. If the reviewer instead identifies a wrong input, the clearance result remains unresolved. Ask for a corrected check. If all agreed criteria pass, report that scope and any limitations. Adoption still depends on the applicable authority.

When the combined effect of two valid reports requires a new engineering judgment, create a specialist integration Task. For example, two passing component checks under different operating conditions cannot establish system performance. The Coordinator identifies the mismatch and asks for a common-condition assessment. It can deliver a partial report while that assessment is pending.

## A request and a watch

Keep the public working record in Board and Tasks. A pin highlights an existing post. A watch is private execution state for the requester. It can be implemented without a second public plan, a standing monitor Agent or a model that reads every message.

1. **Address the request.** Use a message ID and target membership for a short question. For a deliverable, also bind the Task, its work scope and the applicable input reference. An assignment records ownership. The explicit request asks the recipient to act. Show co-recipients on public requests. DMs remain between their two participants.
2. **Record the expectation.** The requester can ask to resume on the first pertinent reply or after all named requirements have reports. For a required set, record the individual requests and expected references. Register before dispatch or check already committed replies when registering. A fast reply must count. New members do not join an existing set implicitly.
3. **Receive a result.** Ordinary answers return to the requester. An acknowledgment or progress update leaves a required report outstanding. A final report identifies the request, source membership, applicable input, finding and evidence reference. A failed technical check is a valid report. A failed execution, refusal, cancellation or wrong revision is an exception. Runtime can compare explicit identifiers. Specialists must verify what the evidence actually demonstrates.
4. **Resume selectively.** Persist matched results and unresolved requirements. Combine simultaneous changes into one reason to resume. Repeated delivery of the same event must not launch another turn. An exception can interrupt the wait without erasing successful results. After a correction, replace only the affected expectation and retain its predecessor for inspection.
5. **Decide and communicate.** Recheck current scope and references before reporting. Where a review is required, obtain a specialist's review of the submitted revision. The Coordinator explains what the findings imply for the user. A report alone never approves a scope change, accepts a deliverable on the user's behalf or disbands the Fleet.

## Tools, hooks and authority

These are proposed operations. The [current tool inventory](../fleets.md#delegate-work-between-root-sessions) covers only part of them.

| Surface | Recommendation |
| --- | --- |
| Read | Use `fleet_info`, `fleet_peers`, `fleet_task` and `fleet_board_read` for targeted inspection. Return a concise status, source ID and version before details. |
| Ask and reply | Extend `fleet_post` with a structured reply link and an optional Task reference. Allow a direct question without creating a Task. Keep DM delivery separate. |
| Organize | Allow the Coordinator to create work and invite a Member to take it. Require explicit acceptance before treating the invitation as a commitment. Keep voluntary claims. Refer contested reassignment or cancellation to the user. |
| Publish | Let the Coordinator pin its own summary and replace it with a linked correction. Preserve originals and human pins. Members can publish findings. Only the authorized decision maker can change a requirement. |
| Wait | Add one `fleet_watch` capability to register, inspect and cancel the requester's own waits. Use the same operation for Members awaiting peers. Keep triggers limited to identifiable requests, results and deadlines. |
| Escalate | Use the existing Human interaction path for decisions. State the issue, options, effect on the objective and recommended next step. Native permissions still apply. |

The Coordinator has no shell, editor, solver, access to another Session's transcript, or implicit right to broadcast. Prefer explicit recipients even for the Coordinator. Creating a Fleet automatically opens a fresh dedicated Root. As a proposed recovery policy, if it becomes unavailable, keep coordination requests pending, expose the interruption to the user and allow independent peer work where authorized. Prefer restoring the same Session. A user-directed replacement would need an exclusive handover and a new membership.

### When the Coordinator runs

| Event | Runtime behavior proposed for review |
| --- | --- |
| User request to the Fleet without a named recipient | Route to the Coordinator. An explicit Board-only note stays silent. A named request goes directly to its recipients. |
| Peer question, progress, ordinary Board post or pin | No automatic Coordinator turn. Members can explicitly ask for coordination. |
| Required results arrive | Update the watch. Resume its owner when the selected condition holds. Report what matched and what remains. |
| Explicit blocker, missed deadline, departure or stale input affecting required work | Surface an exception once to the requester. Involve the Coordinator when it owns the wait or receives an escalation. A stall warning alone provides no evidence of failure. |
| Decision changes | Update the public guidance. Address the affected owners separately if action is needed. A decision in free text requires human or Agent judgment to identify affected work. |
| Stop, restart or loss of budget | Keep the outstanding questions visible. Stop retires old Run triggers. Reconcile current tasks, inputs and memberships before registering fresh waits. Never replay a retired delivery. |

If the Coordinator is busy, queue the change for the next eligible step. If idle, wake it only when authorized and funded. Record the source, trigger, recipient, wake decision and reason for suppression for inspection under ADR 006. Keep private contents protected. DM metadata visibility remains open.

## Context and budget

Apply the [role-specific context proposal](context-engineering.md#context-and-budget-questions-by-role). A Coordinator turn should start with the reason for resuming, the relevant objective and decisions, a short list of received and missing results, and the next unresolved choice. Pull cited public sources as needed. A Member receives its own technical brief and obtains detailed evidence under its own permissions. Do not inject all pinned posts into every request.

Track context capacity, wake count and model cost separately by role and in total. Reserve coordination capacity within the Fleet cost ceiling for escalation and final reporting under ADR 013. A Member exhausting its allowance must still be able to leave a recorded result or blocker. If no funded Coordinator turn remains, show the outstanding work and request a user decision without another model call. Reserve size and replenishment need measurement.

## Why these choices

| Reference | Use in this proposal |
| --- | --- |
| [Eta Steward](decisions.md#eta--group-contact-requester-and-reviewer) and [Captain](decisions.md#adr-008--the-coordinator-maintains-public-fleet-information) | Default contact, follow-up, quiet announcements and curation of public decisions. Keep review with specialists. |
| [JCode Coordinator](decisions.md#jcode--shared-decisions-and-asynchronous-waits) | Persist waits, distinguish notification from activation and surface unusual inactivity. A member's idle status cannot satisfy an evidence requirement. |
| [Kun, Ekko Studio and Apache Maka](decisions.md#when-is-it-safe-to-synthesize) | Let peers talk directly, distinguish dispatch from delivery, collect named parallel results and show co-recipients. Leave predetermined stage sequences to Workflows. |

## Pilot checks

| Input | Expected behavior |
| --- | --- |
| A2 passes and B2 fails on R2 | Report the negative conclusion with both references. Leave any change of scope to the user. |
| A2 arrives with B1 from R1 | Keep A2, identify the clearance gap and ask B for R2. Do not claim a conclusion on R2. |
| B2 arrives first, twice, with an unrelated reply from A | Count B2 once. Wait for A2. Resume once when the set is complete. |
| B cancels or the input changes during review | Surface the missing or outdated check. Preserve the earlier finding with its original scope. |
| A Run stops after A2 | Retain the public finding. Reconcile outstanding work on restart without firing the retired watch. |

Inspect the actual Coordinator request, the surviving evidence and the number of turns. The first design decision to review is whether every formal request needs an explicit response or only requests whose result someone has elected to track.
