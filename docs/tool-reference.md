# Tool reference

Each Agent gets the operations allowed by its [profile](agent-profiles.md),
dependencies and [permissions](permission-modes.md).
MCP, Managed Python, Hosted, and Workflow registrations add their own tools.
Runtime protocols such as `workflow_output` belong to their callers and stay
outside this catalog. See the [acceptance tests and measurements](tool-acceptance.md)
for the behavior of each route.

## Inputs and results

Each call takes one JSON object. The tables list its fields. `?` marks an
optional field, `[]` an array, and `{}` an empty input. IDs are opaque strings.
A revision is the sequence number returned by the owner. Instants use RFC 3339
UTC unless a field explicitly gives local time.

Tools that can require elevation also accept `elevation_reason?: string` beside
the listed fields. For example, a direct `edit` can request human review.

```json
{"path":"README.md","edits":[{"oldText":"Start here","newText":"Install rustX"}],"elevation_reason":"Update the heading you selected"}
```

The runtime strips only root metadata and validates the remaining object against
the original schema. A business field named `arguments` keeps its meaning.
Only the outer `codemode` reason can request approval for a script. See
[permission modes](permission-modes.md).

The result column describes what a script can inspect. A direct call gives the
model a concise rendering once. Clients can show additional details such as an
edit diff. A script emits only what it selects through `text`, `image`, console
methods, or `return`. Invalid inputs, unavailable tools, permission failures,
and execution errors without a business result reject the call. A nonzero Bash
exit or MCP `isError` remains inspectable.

## Files and search

Root uses Bash for listing, filtering and locating files. The standalone
search tools below are available to eligible children.
| Tool | Fields | Result |
| --- | --- | --- |
| `read` | `path, offset?, limit?` | Text string or `{type:"image",data,mimeType,note}` |
| `write` | `path, content` | Confirmation text after creating parents and creating or replacing the file |
| `edit` | `path, edits: [{oldText,newText}]` | Confirmation text after one write for the entire batch |
| `grep` | `pattern, path?, glob?, ignoreCase?, literal?, context?, limit?` | Matching lines and requested context as text. Default limit 100 matches |
| `find` | `pattern, path?, limit?` | Matching paths as text. Default limit 1,000 entries |
| `ls` | `path?, limit?` | Immediate entries as text. Default limit 500 entries |

Relative paths start at the execution working directory. Absolute paths name
files on the bound Execution Client. Omitted search paths use that working
directory. Workspace selection does not confine filesystem access.

`read` selects logical lines starting at `offset` (default 1). `limit` counts
lines. PDF, DOCX, XLSX, and PPTX use lines of decoded Markdown. The preview
contains up to 2,000 complete lines or 50 KiB. Truncation gives the next offset.
An offset past EOF reports the line count. If one line exceeds the budget, a
line offset cannot split it. An available Bash tool can extract a prefix or
reformat the source. [Image reads](image-reading.md) accept PNG, JPEG, GIF,
WebP, and BMP.

`edit` requires at least one replacement. All matches refer to the original
file. Matching tries exact text first, then tolerates whitespace and Unicode
variants. Empty `oldText`, missing or ambiguous matches, overlaps, nested edits,
and a wholly unchanged result fail before any write. The writer preserves the
BOM and untouched line endings. `write` and `edit` serialize changes to the same
file even through different path spellings.

`grep` defaults to a case-sensitive regular expression and zero context lines.
`glob` filters the files searched. `find` matches basenames at any depth unless
its pattern contains `/`, which anchors it to paths relative to the search root.
Uppercase letters enable case sensitivity. Both searches honor ignore rules
and include nonignored hidden entries. `ls` includes hidden entries, sorts
without regard to case, and appends `/` to directories.

### Output paths and limits

A positive search limit selects results. Raising the limit or narrowing the
query changes that selection. A full output file contains the selected data,
including text clipped for display, and cannot recover matches outside the
selection. A traversal error reports incomplete coverage even if no match was
found. Exactly as many matches as the limit does not prove more exist.

A truncated preview identifies the complete file on the Execution Client when
publication succeeds. The path works with admitted `read`, `present`, and Bash.
For example, a script with `read` can use
`await tools.read({path: result.full_output_path, offset: 1, limit: 200})`.
If no reader is available, the user can still open the Client path. A missing
Client, failed transfer, or incomplete log can leave only a preview and
`full_output_error`. Check the original effect before retrying. Publication
failure does not undo the operation.

## Bash and Jobs

| Tool | Fields | Result |
| --- | --- | --- |
| `bash` | `command, description?, timeout_seconds?, run_in_background?, job_intent?, job_kind?` | Foreground result or background receipt below |
| `job_list` | `{}` | `{jobs: JobSnapshot[]}` for this Agent and supervised descendants |
| `job_output` | `job_id, wait?, timeout_seconds?` | `{job,output,truncated,timed_out,full_output_path?,full_output_error?}` |
| `job_kill` | `job_id, reason?` | `{job,outcome}` where `outcome` is `stopped` or `already_finished` |

Bash runs once. `description` is a nonblank display label of 1 to 160 Unicode
characters. `timeout_seconds` sets the foreground wait in seconds, default 120.
Use a positive number with millisecond precision, such as `0.001`, `0.5` or `30`.
Only a direct call with background access can hand off the same running
process on expiry. Foreground-only roles and scripts stop the command and
its descendants instead. With background access, a direct call or script
can request immediate handoff with `run_in_background: true`, ignoring the
wait. A foreground-only caller cannot supply any of the three Job fields.
Fixed workflow Bash requires `timeout_seconds` and always runs in the foreground.
Background Bash has no default deadline. Set `job_intent` to `continue`
(the default), `failure_only` or `record_only`. The choice applies to either
kind of handoff. A successful `failure_only` Job remains available for explicit reads
without adding any message to the conversation. A terminal read or stop collects
a pending notice once. The independent `job_kind` defaults to `ordinary`.
Use `service` for a long-lived server or `expected_wait` for an intentionally
quiet command. These declarations suppress passive reminders and leave
completion policy unchanged.

Both results contain `status`, `output`, `truncated`, `wall_time_seconds`, and
optional `full_output_path`, `full_output_error`, and `signal`. The script
preview retains the head and tail on overflow at 1 MiB.

- Foreground `status` is `completed` for exit 0 or `failed` for a nonzero exit.
  `exit_code` is null for signal termination without a numeric code.
- A background receipt adds `job_id` and `background_reason` (`requested` or
  `foreground_timeout`). It reports the observed Job status and omits `exit_code`
  until the process exits. A Job can finish before its receipt arrives.

A `JobSnapshot` contains `id`, `owner_agent_id`, `kind`, `label`, `status`,
`started_at`, and optional `finished_at`, `exit_code`, `signal`, `full_output_path`,
and `detail`. `started_at` can be null during startup. Nonterminal states are
`starting`, `running`, `stopping`, and `settling`. Terminal states are `completed`,
`failed`, `denied`, `cancelled`, `timed_out`, and `outcome_unknown`. The last
means local execution settled but external effects remain uncertain.

Pass the decimal string from the Bash receipt or `job_list.jobs[].id` to
`job_output` and `job_kill` unchanged. For example, `job_output({job_id:"1000"})`
reads the first Job of a fresh Session. The handle is independent of the OS PID.

`job_output` takes a repeatable, finite snapshot. `wait` defaults to false.
With `wait: true`, the observation waits up to `timeout_seconds` (default 30 seconds).
A live snapshot with `timed_out: true` leaves the Job and its notification alone.
A terminal snapshot consumes the pending notice, even if the waiter recovered
after its deadline. The snapshot remains available for later reads. `job_kill`
records the optional stop reason and waits for physical settlement. An
unconfirmed stop returns a control error. See [Job handoff](jobs-and-agents.md).

## Todo and Goal

| Tool | Fields | Result |
| --- | --- | --- |
| `todo_write` | `todos: [{content,status}]` | `{todos,counts:{pending,inProgress,completed}}` |
| `get_goal` | `{}` | `{goal:null}` or the current Goal and activation |
| `create_goal` | `objective` | New Goal and activation |
| `update_goal` | `goal_id, revision, action, objective?, blocked_reason?` | Updated Goal and activation |

`todo_write` replaces this Conversation's entire list. `[]` clears it. Trimmed
content must be nonempty and unique. Status is `pending`, `in_progress`, or
`completed`. Several items may be in progress. Each Agent retains its own list
across Turns, compaction, and resume.

A Goal result has `{goal:{id,revision,objective,phase,roundsStarted,maxGoalRounds,blockedReason?},activation}`.
Only Root can manage a Goal. `edit` requires `objective`. `blocked` requires
`blocked_reason`. `pause`, `resume`, and `complete` take neither. A stale
revision has no effect. [Goal authority and budgets](goal-extension.md) apply
even with script approval.

## Scheduler

| Tool | Fields | Result |
| --- | --- | --- |
| `schedule_create` | `title, rrule, target` plus either `prompt` or `workflow_id, workflow_arguments?` | `ScheduleValue` |
| `schedule_edit` | `id, revision, action, title?, rrule?, target?, active?, prompt?, workflow_id?, workflow_arguments?` | Updated `ScheduleValue` or `{id,deleted:true}` |
| `schedule_list` | `active?, limit?, offset?` | `{items: ScheduleValue[],shown,total,limit,offset}` |
| `schedule_view` | `id` | `ScheduleValue` |

Supply exactly one payload. Only Workflow payloads accept arguments.
Targets are `this_session`, `new_once`, and `new`. An `update` requires at least
one patch field. `delete` rejects patches. The list starts at offset 0 with a
limit of 100. The [Scheduler reference](scheduler.md) describes `ScheduleValue`,
RRULEs, pinned versions, and delivery across Sessions.

## Agents

| Tool | Fields | Result |
| --- | --- | --- |
| `subagent` | `agent, prompt, task_name?, context?, description?` | `{agent_id,status}` at admission |
| `list_agents` | `{}` | `{running,agents: AgentSnapshot[]}` |
| `send_message` | `agent_id, message` | `{agent_id,activation_id?,activation_started}` |
| `interrupt_agent` | `agent_id` | `{agent_id,activation_id?,outcome,background_job_ids?}` |
| `wait_agent` | `agent_id?, timeout_seconds?` | A wakeup with `reason` and the corresponding details below |

`agent` names an admitted Profile. `task_name` requests a unique child name
under the caller. Use lowercase ASCII letters, digits and underscores. An
explicit duplicate fails. Omit the name to get one such as `explore_1`.
Use the returned `agent_id` or the full path, such as `/root/explore_1`,
for follow-ups. An `activation_id` such as `a2` identifies one run in a
report. Controls accept only the Agent address as their target.
An `AgentSnapshot` contains `agent_id`, `agent`, `description?`, `status`,
`error?` (`code`, `message`), `activation_id?`, `last_result?`, and
`background_job_ids?`. Only `running` counts toward `running`. Other states are
`admitting`, `stopping`, `inactive`, and `unavailable`. A committed `last_result`
contains `activation_id`, `status`, and optional `summary` and `result_path`.

`send_message` steers a running Activation or starts one on a resumable instance.
The receipt confirms delivery. `interrupt_agent` settles the captured Activation
and reports `stopped`, `already_inactive`, or `no_activation`. The activation ID
can be null. Transferred Jobs remain under their Conversation owner.

With an ID, `wait_agent` captures the current or latest Activation. A later
Activation cannot change that target. Without an ID it waits for new inbox
input or completion. Both waits default to 30 seconds. Positive timeouts affect
only the waiter. A completed wait collects the pending `report` once. If the
encoded result would exceed the model limit, the summary says that the full
report remains in the inbox for the next request. Archived results expose
runtime-authored access instructions in `runtime_archive`. The child preview
stays in the inbox.

| `reason` | Details |
| --- | --- |
| `agent_completed` | `agent_id`, `activation_id`, terminal `status` (`completed`, `cancelled`, `timed_out`, `limit_exceeded`, or `failed`), optional `summary`, `report` and `runtime_archive` |
| `message` | Short summary and available `agent_id` and `message_id` |
| `user_input` or `timed_out` | Targeted waits include `agent_id`, `activation_id`, and observed `state`. User input can end either wait early |
| `no_activation` | The specified `agent_id` has no waitable Activation |

## Fleet

Users create and activate a Fleet in **Fleets**. Only active member Roots
can call the seven collaboration methods in Code Mode.

During a Run, use [the collaboration tools](fleets.md#delegate-work-between-root-sessions)
to read `fleet_info.revision`, find membership IDs and update your own supplemental
description. `fleet_manage` takes `operation_id`, `expected_revision` (a string)
and one `action` object. Use a unique operation ID for each proposal.

| `action.kind` | Additional fields |
| --- | --- |
| `invite` | `session_id`, `conversation_id` |
| `leave`, `stop` | None |
| `retire` | `membership_id` of a peer |
| `set_edge` | `source`, `target` membership IDs and boolean `enabled` |
| `set_limit` | `max_active_members` at least as large as the current roster |
| `set_duties` | `membership_id` of a peer and `duties` |

Each proposal needs [human approval](fleets.md#review-a-roots-proposed-changes).
The result identifies the Fleet and any membership created or removed.

## Interaction, delivery, and MCP Resources

| Tool | Fields | Result |
| --- | --- | --- |
| `ask_user_question` | `questions: [{id,question,header?,options?,multi_select?}]` | `{answers:[{id,selected:string[],custom?}]}` |
| `present` | `files: [{path,description?}]` | `{files:[{path,description?}]}` with normalized Client paths |
| `list_mcp_resources` | `server, cursor?` | MCP `resources` and optional `nextCursor` |
| `list_mcp_resource_templates` | `server, cursor?` | MCP `resourceTemplates` and optional `nextCursor` |
| `read_mcp_resource` | `server, uri` | MCP `contents` for a listed URI or expanded template |

A questionnaire has one or more unique question IDs. Omit `options` for free
text. Each option has a unique nonempty `label` and optional `description`.
Custom input is available with choices too. `multi_select` defaults to false.
An empty selection without custom input means the user skipped the question.
Cancellation invalidates pending answers. Answering a question grants no
permission or domain authority.

`present` requires a nonempty list. It validates and snapshots all files before
committing a [delivery](file-delivery.md). A large download can lack a preview.
Later script failure does not revoke a committed delivery.

Each Resource call names one server with an explicit resource grant. Pass a returned
cursor unchanged to the same server. An unsupported peer reports an error.
Scripts receive native JSON. Binary results use readable paths in model output.

## Code Mode

| Tool | Fields | Result |
| --- | --- | --- |
| `tool_search` | `query?`, `namespace?`, `limit?`, `offset?` | Signatures, pending or unavailable sources and a continuation offset. Supply a query or namespace |
| `codemode` | `code, elevation_reason?` | Output, errors and committed native receipts |

`code` is an async JavaScript function body. See the [script API and examples](tool-source-selection.md#code-mode-script-api)
for discovery, tool calls, state, output, and cancellation.

Call `tool_search` with a namespace to inspect its methods. A global query
leaves pending servers disconnected. Use a known signature immediately.

`ToolDefinition.output_schema` describes the value a script receives. Hosted
tools can declare it as `outputSchema`. The provider receives only the input
contract. If the result type is unknown, discovery reports `unknown`.
A result declaration never changes conversion or adds a validation step.

MCP tools return the full result envelope. Check `isError` before using
`structuredContent`. Check whether the property exists to distinguish an
absent value from explicit `null`. The server's output schema applies only to
that property. The `content` array preserves block order, including text,
images, audio, resource links, and embedded resources. JSON-looking text
remains text. The usual redaction rules apply to `_meta`.

## Pinned references and rustX differences

The [tool contracts](https://github.com/Caismis/rustX/issues/659#issuecomment-7666286751)
and [Agent scope rules](https://github.com/Caismis/rustX/issues/659#issuecomment-7667346667)
use these revisions.

| Source | rustX decisions |
| --- | --- |
| [Pi coding-agent tools](https://github.com/earendil-works/pi/tree/fa1dfe54714cb1f59a5d53d2fc84cbf3d9735e00/packages/coding-agent/src/core/tools) | In-process search, Client paths, document decoding, and a single batch form for edits. No legacy argument coercion. |
| [Pi Code Mode](https://github.com/earendil-works/pi/blob/fa1dfe54714cb1f59a5d53d2fc84cbf3d9735e00/packages/coding-agent/docs/codemode.md) and [MCP exposure](https://github.com/earendil-works/pi/blob/fa1dfe54714cb1f59a5d53d2fc84cbf3d9735e00/packages/coding-agent/docs/mcp.md#control-tool-exposure) | JSON input carries a sibling approval reason. Discovery uses the top-level tool_search entry. Exposure uses exact raw names. No `models` helper. |
| [Pi background Bash extension](https://github.com/librola/pi-extensions-shuyuan/blob/b2e8c4c05bd965d4866a17be150f8d8e1c0fad8e/pi-background-bash/src/index.ts) | The wait can end while the process continues. No extra launch modes, default background deadline, or termination based on log size. |
| [DeepSeek Harness tools](https://github.com/deepseek-ai/deepseek-harness/tree/bb6cdc38265d7e445b9ae6e18ff025cc918a9b87/packages) | Repeatable Job logs, confirmed stops, revision checks, exact Activation waits, and committed delivery snapshots. Agents use independent Profiles in a shared Workspace. |
| [rustX tool baseline](https://github.com/Caismis/rustX/tree/8e07ae251f4c391cd4b4bbfa6f21dbe781f523ed) | The model uses flat arguments, Client paths, and logical lines. Internal transport chunks and historical records remain private to their owners. |
