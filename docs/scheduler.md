# Native Scheduler

The App Server runs one Scheduler for the authenticated user's ProductRoot.
Definitions live in `<product_root>/scheduler.sqlite3`. The user can manage them
from any of their Sessions. Removing the originating Conversation does not
remove the definitions. Old Conversation-owned development schedules require
explicit recreation. The service does not silently migrate or discard them.

## Create a schedule

Root can use the four [management tools](tool-reference.md#scheduler) through
Code Mode. Call `tool_search` with `{"namespace":"scheduler"}` for signatures.
Named and Workflow Agents have no Scheduler management grant.

For example, a user can request a Monday review in a dedicated Session. This
script needs both execution permission and genuine scheduling authority.

```js
return await tools.schedule_create({
  title: "Monday review",
  rrule: "DTSTART;TZID=Asia/Shanghai:20270104T090000\nRRULE:FREQ=WEEKLY;BYDAY=MO",
  target: "new_once",
  prompt: "Summarize the previous week's changes and list unresolved issues."
})
```

Choose a nonempty title and one payload. Each admitted prompt reserves one independent
turn in the target Session’s FIFO queue. It cannot steer a running task or
resume a stopped Session. Schedule status updates do not start turns. A `workflow_id` selects a prepared Workflow and its pinned
dependencies. Optional `workflow_arguments` default to `{}` and can be any JSON
value its business schema accepts. Each execution gets its own permissions.
Approval of a management script cannot answer a future human interaction.

Scheduled Workflows use compiler contract 6 with seconds-based limits.
When a prior contract comes due, the scheduler pauses that definition and
continues processing other schedules. Recreate the affected schedule. An
already admitted start using the old format prevents recovery of its
Conversation. Start a new Session in that case.

## Session targets

| Create or edit value | Destination | If the destination disappears |
| --- | --- | --- |
| `this_session` | The invoking Session on every trigger | Pause and report the missing Session |
| `new_once` | Reserve one ID now, create the Session on first delivery and reuse it | Pause if that Session is deleted |
| `new` | One Session for each distinct occurrence | Recovery uses the same ID for that occurrence |

The Scheduler captures Client, Workspace, working directory, and Agent Profile
references when binding the target. Editing from another Session preserves
these references unless the edit explicitly sets `target`. Repeating `new_once`
reserves another ID. Independent targets survive deletion of the origin but
still need their captured environment. Already claimed work keeps its owner.

## Recurrence and missed runs

Provide two lines, `DTSTART` and one `RRULE`. Use UTC with a trailing `Z` or an
explicit IANA `TZID`. Floating times, invalid dates, date-only starts, duplicate
keys, extra rules, exclusions and embedded timezone definitions are invalid.
For a one-shot, use a future start and `RRULE:FREQ=DAILY;COUNT=1`.

The [pinned parser](https://github.com/deepseek-ai/deepseek-harness/blob/bb6cdc38265d7e445b9ae6e18ff025cc918a9b87/packages/util/time/src/rrule.ts)
defines the supported subset.

- `FREQ` accepts `MINUTELY`, `HOURLY`, `DAILY`, `WEEKLY`, `MONTHLY`, and `YEARLY`.
  Use `INTERVAL` for spacing and `WKST` for week start. Choose at most one of
  `COUNT` and inclusive UTC `UNTIL`.
- Minute and hour frequencies reject all `BY` filters. Longer frequencies
  accept `BYMONTH`, `BYDAY`, `BYHOUR`, `BYMINUTE`, and a single `BYSECOND` (0–59).
  `BYSETPOS` requires another filter.
- `BYMONTHDAY` and ordinal `BYDAY` need monthly or yearly frequency. `BYYEARDAY`
  and `BYWEEKNO` require yearly frequency. Ordinal weekdays cannot accompany
  `BYWEEKNO`.

The first due instant must follow the successful create or rule-change commit.
`COUNT` counts valid occurrences from the start, including past and coalesced
ones. A start in a daylight-saving gap fails. Later gaps consume no count.
Repeated local times fire once at the earlier instant. Timezone updates cannot
cause redelivery of a committed instant. Calculation failure returns a diagnostic.

After downtime only the latest missed occurrence is eligible. If a fixed
Session target still has unfinished work from this schedule, retain only the
latest pending occurrence. Different schedules share that Session's ordinary
ordered queue. Per-occurrence Sessions can run independently within capacity.

## Inspect and edit

`schedule_list({})` returns `{items, shown, total, limit, offset}`. The default
page starts at 0 with limit 100. `active: false` selects paused and ended rows.
Active rows sort first, then by next trigger and ID. Offsets apply to the order
at each read. Concurrent changes can move rows between pages.

`schedule_view({id})`, create, and successful updates return a `ScheduleValue`.

| Fields | Meaning |
| --- | --- |
| `id`, `revision`, `title`, `kind`, `rrule` | Identity, current version, display name, fixed kind `rrule`, and rule |
| `prompt` or `workflow_id`, `workflow_arguments`, `pinned_workflow_version` | One payload and its applicable fields |
| `target` | `{kind:"session",sessionId}`, `{kind:"new_once",sessionId}`, or `{kind:"new"}` |
| `status`, `scheduledAt`, `scheduledAtLocal`, `timezone`, `updatedAt` | Active, paused or ended. Both next times are null when unavailable |
| `lastDelivery?` | `occurrenceId`, `scheduledAt`, `deliveredAt`, and `targetSessionId` after confirmed admission |
| `lastError?` | Latest error `code` and `message` |

Send `schedule_edit` with the exact ID and revision. For example, after reading
the schedule and confirming the user's request, pause that revision.

```js
return await tools.schedule_edit({id: "schedule-id", revision: 3, action: "update", active: false})
```

An update requires a patch. Resume with `active: true`. An exhausted rule needs
a new recurrence. A delete takes `action: "delete"` without a patch and returns
`{id,deleted:true}`. A missing schedule differs from a revision conflict. Review
the current state on conflict before deciding whether the edit still applies.

Setting `prompt` clears the pin and excludes Workflow fields. Explicit
`workflow_id` prepares the selected version afresh. Arguments alone revalidate
the existing pin. Editing timing, title or active status keeps that pin. The
Workflow owner binds it to each resolved destination. An incompatible target
fails explicitly without silently changing the definition.
## Durable Workflow execution and recovery

A native start identity is derived from the immutable TriggerId. Atomic admission
creates `Accepted`; final native resource/model/approval/lifecycle validation
issues the unique `Claimed` capability before any graph effect. Preparation runs
off the coordinator lock. When a dependency is unavailable, the executor saves
`retry_after` on the `Accepted` start. On reopen it converts the remaining UTC
interval to a monotonic deadline. The admission worker wakes at the earliest
retry and can run other eligible starts in the meantime. A semantic mismatch
rejects the start before execution.

The conversation's foreground slot, capability lease and counted lifecycle owner
cover preparation, execution and physical settlement. Scheduled runs share the
existing Workflow block executor and Tool/Agent/Model/Review owners. Their run
origin names the native start, with no synthetic Attempt, ToolCall or turn zero.
A total monotonic deadline propagates cancellation but still joins native work.
Each external node commits an effect receipt before dispatch and records its exact
native owner. Tool invocation returns explicit physical-settlement certainty;
ordinary OutcomeUnknown completions and cancellation-settlement guard failures
remain unproven. Wrapped Tool, Model, Agent and Parallel outcomes use the shared
native execution-status normalization, independently of physical proof. A completed run commits its bounded Return value and digest with
settlement. While its native owner remains registered, reconcile advances physical
proof and wakes that owner; only that owner publishes its pending terminal result.
A graph-finished publication does not transfer this authority. A Schedule
admission receipt does not claim this execution succeeded.

The scheduler driver activates cold Sessions with a pending `Claimed` start.
Recovery needs no client connection and never restarts the graph. The native owner
reconciles exact Agent ownership/terminal/physical publications and Auxiliary Call
terminal audit. Historical interactions close through their original durable
scope and are never recreated as live waiters. A recovered run with positive
quiescence evidence settles OutcomeUnknown, preserving uncertainty about external
results. A missing proof remains recovery_blocked and keeps both scheduling
capacity and Session deletion blocked. Repeated cancel/read/reconcile neither
forces retirement nor provides another executor. Bash and external tools lacking
a retained positive native proof remain blocked; process absence and elapsed time
cannot substitute for one.

App Server `workflow/scheduled/getRecovery` reads one bounded effect page (1–100)
and the committed result. `workflow/scheduled/cancel` durably records cancellation
intent before signaling a live owner, or settles an unclaimed Accepted request.
`workflow/scheduled/reconcile` consumes only native evidence. These methods take
exact Session/node/start identities, with no force or caller-provided proof.
Read-only Web recovery and TUI `/workflow-recovery <start-id> [node-id]
[after-effect-ordinal]` preserve exact-node/connection authority and never activate
or mutate work.

## Dispatch and recovery

The Scheduler conditionally commits a dispatch claim before delivery. A pause,
delete or update committed first prevents the old dispatch. A winning claim
retains its payload, pin, occurrence ID and target Session ID across later edits
or deletion. Each script child has its own command identity. Technical retries
reuse the original identity and committed timing decision.

The destination commits a separate admission receipt with a queued prompt or
a scheduled Workflow start. A lost acknowledgement requires checking that same
receipt before completing admission. Only confirmed admission records
`lastDelivery`. It says nothing about eventual execution success. Recovery never
replays a graph or external effect to repair missing bookkeeping.

Session deletion immediately retires the target in the scheduler. To repair a
missed notification, the driver checks fixed targets at startup and starts a new
scan 30 seconds after the previous scan finishes. Each page checks up to 64
Session IDs across definitions and outstanding dispatches. Dispatch and target
checks have independent cursors and wake times.

Cold and resident target writes share the native writer registry. An unknown
physical owner keeps its capacity until retirement. Drain closes new admission
and joins the driver and outstanding storage work before reporting quiescence.

## ScheduledExecutor ownership (Issue #606)

`ScheduledExecutor` prepares starts, tracks retry deadlines and settles runs.
The runtime coordinator owns `ForegroundSlot::Scheduled` and the next wake time.
The admission worker waits on that deadline alongside mailbox and lifecycle events.

`claim_scheduled_start` is one atomic critical section: it rejects a start
whose frozen resources/model/approval no longer match the live
configuration (recording retry backoff and a durable wait receipt so the
occurrence is rescheduled, never silently claimed with stale facts), and it
freezes the permission-reviewer invocation in the same section as the
durable Claim, so no configuration commit can slide between preparation and
claim. On success it returns the `ClaimedScheduledWorkflow`, the
`AttemptCapabilityLease` and the frozen invocation together — there is no
point between Preparation and Claim where a half-current bundle exists.

`finish_scheduled` releases the foreground right only when the slot holds
`ForegroundSlot::Scheduled` with the matching start identity, and retires
the durable run through the same executor. Early capability-lease release
or settlement without the matching owner record is impossible by
construction, not by convention.
