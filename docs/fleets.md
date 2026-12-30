# Group existing Sessions in a Fleet

The [Fleet architecture decisions](fleet/decisions.md) explain Session identity and membership. The [per-agent context proposal](fleet/context-engineering.md) describes planned handoffs and review flows. This guide covers the current behavior.

Board history uses an explicit AgentCard name or a manually assigned Session name, then the Session ID. Generated titles and first-message previews stay private. A `fleet_task_rejected` error confirms a stored rejection. Other failures during a retry cannot settle an earlier lost response. Reuse the original operation ID when checking that task again.

Open **Fleets** in the Web Console and select **New Fleet**. Enter a name and a positive member limit,
then select **Create Fleet**. The Fleet stays stopped. It does not send messages,
start work, or grant access to another Session.

1. Open **Members**, select **Add session** and choose an existing Root Session. Repeat to add a second member.
2. Open **Connections**. Click a member card to see details and select **Connect** beside the recipient.
   Double-click the card to open that member's Session. You can also select **Open session** in the details panel.
   Each curve points from a sender to a recipient. Add the reverse connection separately for two-way delivery.
   Drag the background to pan or drag a member to move it. Use **Zoom to fit** to bring everyone into view.
   Moving a member changes only the local layout.
3. Open **Fleet actions**, select **Member limit** and then **Save limit**.
   Every member counts, including unloaded and disconnected Sessions.
4. Select **Remove member** to release one Session. Review the connections that will disappear.
   Other members keep their connections to each other. Rejoining creates a fresh membership.
5. Open **Fleet actions** and select **Disband Fleet** to release all members and delete the topology.
   Sessions keep their files, history, settings, and running work.

Use **Refresh** to see edits from another client. A Session can belong to only
one Fleet in a ProductRoot. Remove it before switching nodes, creating a branch,
archiving its bound Conversation, or deleting the Session. You can still read
history, fork an independent Session, and unload and reopen the bound Conversation.

## Run a team and post to the Board

Select **Board**, then **Start**. Each start opens a fresh Run. Members keep their
history and receive no backlog. You can start a Run while every Session is idle
or unloaded. Opening a Run does not start an Attempt.

Choose **Board only** to leave a public note. Choose **All members** or
**Selected members** to deliver the post to their Sessions. Select **Post as User**.
All members can read the post, even if you selected a single recipient. For a private
Human turn, open that Session directly. Board input uses the receiving Session's
permissions and cannot grant Human-only Schedule or Goal authority.

**Stop** makes the Board read-only and cancels outstanding deliveries that have
no native receipt. Accepted input, native approvals and independent work continue.
**Stop All** also requests interruption of each captured execution, including
unrelated work. Pending means the native runtime received the request. It can
still finish work. Unknown means the server could not verify the outcome.
A retry cannot interrupt a replacement. Disbanding a running Fleet closes it
and deletes its Board. Accepted posts remain in their receiving Sessions.

## Review a Root’s proposed changes

Ask an independent Root to create a team. It joins in its current Session and
returns the Fleet ID. If the reply is lost, the creator can repeat the exact
`fleet_create` request to retrieve the receipt while still bound. Open
**Fleets**, refresh, select the team and choose
**Start** when you want collaboration to begin. Only a user can start or
restart a team, choose **Stop All**, or disband it.

During a Run, a member can propose one change at a time. Open its Session to
review the proposal. Check the caller, Run, target and parameters before
choosing **Allow once** or **Deny**. The preview lists affected directed
connections. The group count treats a connection in either direction as a
link. Two members in one group may still lack permission to message each other.

- An invitation binds the exact existing Session and Conversation without
  changing history, settings or working directory. The new member starts
  disconnected and counts against the member limit.
- Leaving removes the caller. Retiring removes a peer. Both release unfinished
  assignments and remove only that member’s connections. Other members keep
  their work. Rejoining creates a new membership with no connections.
- Stopping ends collaboration and leaves native work and approvals intact.
  Members can also propose a directed connection change, a new member limit
  or a change to a peer’s duties. Duties confer no extra permissions.

If the team changes during review, read the current state and review a new
proposal. An earlier decision cannot authorize a replacement member or Run.

## Recruit a specialist

Ask a running Root to create a reviewer. In Direct or Hybrid mode it can call
`fleet_spawn` with the current `fleet_info` revision and a new operation ID.

```json
{
  "operation_id": "review-17",
  "expected_revision": "3",
  "name": "Reviewer",
  "brief": "Check the manifest and report missing files.",
  "approval_mode": "plan"
}
```

Omit `workspace` or use `{"kind":"inherit"}` to share the creator’s directory.
Use `{"kind":"existing","workspace_id":"…"}` to share another eligible
Workspace. Use `{"kind":"template","workspace_id":"…"}` for an independent
managed copy of the reviewed template. Only the new copy receives a Workspace
origin. Each new Session records its own origin, including the Fleet, direct
creator, operation, time and template source when applicable.

A recruit starts a fresh Conversation. To use existing context, create a native
Session Fork separately and invite it. Spawn does not accept a Fork, raw TOML,
creator grants or a Named Subagent Profile. Optional `model` selects a model
reference. `profile` selects a Root model profile. `reasoning` selects a profile
in that model’s reasoning order. If both are supplied they must agree.

The destination supplies omitted settings. Plan to Automatic or Full Access,
and Automatic to Full Access, require approval. By default only the creator
and recruit can message each other. `incoming` lists additional membership IDs
that can send to the recruit. `outgoing` lists additional recipients. One
approval covers all extra connections and any increase in permissions.

Review holds no slot. After review, invitations and recruits compete for the
same capacity. A successful binding publishes one direct Board post containing
the brief. An identical retry in the same Run returns the original identities.
After a revision conflict, check the roster and refresh `expected_revision`
without changing the operation ID. Repeat any required approval. Changing the
recruit or destination requires a new operation ID. If the destination
changes before binding, inspect retained native resources before trying again.
Disbanding leaves those Sessions and Workspaces in place.

A recruit can recruit another Root. Each request uses the caller's current
membership, Run, permissions and destination configuration. The same capacity
and approval checks apply at every step. If A recruits B and B recruits C,
removing B removes its connections. C keeps its Session, assigned work and any
approved direct connection to A. A gains no authority over C through B.

## Clean up retained resources

1. Open **Fleets** and select **Retained resources**, even if no teams remain.
2. Filter by **Created in Fleet**, **Created by**, **Current membership** or **Workspace**.
   The first two filters use names and IDs recorded at creation. A rename, departure
   or disband does not change those records. A shared Workspace keeps its own origin.
3. Select unused Sessions or managed Workspaces. Review each name and ID before deletion.
   Remove a bound Session from its Fleet separately. A resident Session or a Session
   with work in progress stays protected. A Workspace stays protected while any Session uses it.
4. Select **Review cleanup** and confirm the listed items. Each deletion has its own result.
   Deleting a Session leaves the directory in place. Deleting a managed Workspace removes
   its files. Select it separately after the last user releases it.
5. If a reply is lost, refresh the inventory. Review the remaining items before retrying.
   A new request checks current use again. No background task deletes resources based
   on age, origin or the departure of a creator.

### Resource methods

Read `fleet/resources` with an optional `after` cursor. Pass `page.next` to read the
next page. Each row identifies a Session or managed Workspace. `origin` records the
direct creator and original Fleet. `current_fleet_id` and `workspace_id` describe
current associations. `blocked` explains why a resource cannot be selected.

Send `fleet/cleanupSession` with `session_id` and the reviewed `revision` as
`expected_target_revision`. The response uses the `session/delete` result type.
The Product Host handles each managed Workspace deletion. A missing Workspace
management capability leaves that action unavailable.

## Delegate work between Root Sessions

Connect A to B and B to A, then start the Fleet. Open A and ask it to delegate
a review to B. A can finish its turn immediately. B receives the message in its
own Conversation and can reply with a separate post. A busy recipient can take
input through native steering. An idle recipient can start a new Attempt.

| Root tool | Use |
| --- | --- |
| `fleet_info` | Read the Fleet name, ID and revision, Run ID, your membership ID and your AgentCard. |
| `fleet_task` | List, inspect, create, claim, assign, edit, report progress, release, complete or cancel shared tasks. |
| `fleet_peers` | List other members, including disconnected ones. `can_send` means you can address the peer. `can_receive` means the peer can address you. |
| `fleet_post` | Send `body` and `target`. For `members`, supply distinct `membership_ids` with direct outgoing connections. `all` addresses every outgoing peer once. An empty list leaves a public note. |
| `fleet_board_read` | Read up to 32 posts across Runs. Pass `before` from the last page to read older posts. A null cursor ends the history. |

The Root's tool mode controls how it calls these tools. `direct` exposes them
as individual tools, `code_only` puts them in the `fleet` script group, and
`hybrid` offers both routes.

The Board shows `User` or the sending membership ID. Changing an edge or removing
the sender after publication preserves the original recipients. A replacement
membership never receives an earlier delivery. Reading or copying a post grants
no authority. The receiver applies its own permissions, including approval and
denial rules, even when the sender runs in Plan mode.

Only Root Attempts admitted during a Run get these tools. A retry keeps its
original model input and tool catalog. Stop or removal invalidates outstanding
calls. Restarting or rejoining requires a new Attempt. A Fork keeps history
without inheriting executable delegation or the source membership.

## Coordinate work

Open **Tasks** in a Fleet. Create a task, then assign it to a member. You can
reassign, edit, release, complete or cancel open tasks even when the team is
stopped. Assignment leaves the Session idle if it was idle. Post the task ID
to the Board to request action. Session Todos stay separate.

Members can claim pending work or assign it over a direct outgoing edge.
The creator can edit or cancel pending work. The assignee can replace the
progress report, release, complete or cancel the task. Removing the assignee
releases unfinished work. Stop preserves assignments. Closed tasks retain
attribution and cannot reopen.

Open **AgentCard** to edit a member's name, duties or supplemental description.
Members can edit only their own supplemental description. Effective capabilities
come from the loaded Session. Unavailable facts do not imply an empty skill list.
Choose **Open session** to work in the native conversation. Return through
**Fleets** in the Session menu.

Use **Add file reference** to include an absolute path and an optional description.
Every member can see the path. A member's `fleet_post` can also use a path relative
to its Workspace. The Board records the absolute path at publication. A reader
needs its own permission to open the current file. Changing or deleting the file
does not cause another delivery.

## App Server commands

Send `fleet_id` and a tagged `request` to `fleet/task` or `fleet/card`. The
corresponding member tools take the request directly. For tasks, use `list`
with `after` from `next_after`, or `inspect` with `task_id`. Give each mutation
a unique `operation_id`. Reuse the exact request after a lost response. Except
for `create`, include `task_id` and `expected_revision`. A `conflict` returns
the current task. Review it before making a new change.

For cards, use `list` with `after` from `next`, or `describe` with `membership_id`.
Use `update` with the membership ID, a unique `operation_id`, the card's `revision`
as `expected_revision`, and the fields to change. Repeat the same request to retrieve
its saved result. Use `describe` for current capabilities. An empty string
clears a field. On Board posts, `files` accepts up to 16 objects with `path`
and optional `description`.

Start `fleet/list` with empty parameters. Pass each non-null `next` as `after` until the response has no cursor. A large team can span pages. Append consecutive fragments with the same Fleet ID in order, combining both `members` and `edges`. If the roster changes during the read, discard the partial result and refresh from the first page. The `fleets` result includes
each team's ID, revision, name, limit, members, and directed edges. Send `fleet/command`
with a unique `command_id` and a tagged action. For example, to create a team,
send these parameters.

```json
{
  "command": {
    "command_id": "2165b649-1d4e-4402-b45b-0d43b0380771",
    "action": { "kind": "create", "name": "Review", "max_active_members": 2 }
  }
}
```

| Action | Fields |
| --- | --- |
| `create` | `name`, `max_active_members` |
| `join` | `fleet_id`, `session_id`, `conversation_id` of the current unarchived node |
| `remove` | `fleet_id`, `membership_id`, `expected_revision` |
| `set_edge` | `fleet_id`, `expected_revision`, distinct membership IDs `source` and `target`, boolean `enabled` |
| `set_limit` | `fleet_id`, `expected_revision`, positive `max_active_members` at least as large as the roster |
| `start` | `fleet_id`, `expected_revision`. Returns a fresh `run_id` on each activation from stopped |
| `stop` | `fleet_id`, `expected_revision`, `interrupt`. Set `interrupt` to `true` for Stop All and inspect `interruptions` per membership and Attempt |
| `post` | `fleet_id`, `run_id`, `body`, `target`. Returns a `message_id` |
| `disband` | `fleet_id`, `expected_revision` |

Use `{"kind":"all"}` to address the current roster. Use
`{"kind":"members","membership_ids":[]}` for a public note or include distinct
current membership IDs to route delivery. Read `fleet/board` with `fleet_id`.
The `fleet_board` result returns `page.posts` newest first. Pass `page.before`
as `before` to read the next page. A null cursor ends the history.

For activation, stop, limit changes, edge edits, removal, and disband, pass the `revision` you reviewed as `expected_revision`.
If another client edits the team first, refresh and review the changes again.

If a reply is lost, select **Check command result**. The client sends the original
`command` to `fleet/receipt`. This read returns the recorded outcome or no result
if the command has yet to settle. It cannot start a command or interrupt another Attempt.

Board posts keep the sender's original membership, Session, Conversation, and label.
The displayed recipient labels also stay fixed when members rename their cards.

The `fleet_command` result contains an `outcome` with the Fleet ID and, for
a join, the new membership ID. Read the roster again after a change.
If a reply is lost, resend the same command with the same ID. A JSON-RPC request
ID only correlates the reply. The ProductRoot user shares command IDs across
clients. Reusing an ID for a different action fails. Use a fresh ID for a new
decision after a rejection. The server reserves the `fleet-member:` and
`fleet-agent:` prefixes for native tool calls.

## Commit and recovery

All Fleets under one ProductRoot share `fleet.sqlite3`. A partial unique index
covers active memberships by Session. The Session catalog serializes native
publication with a join. The manager checks residency and retirement under
the registry mutex, then releases that mutex before the SQLite write. A writable
claim checks the stored binding again under catalog protection. The same check
applies on the first claim after restart.

SQLite commits each command receipt with its edit. Publication freezes the Run,
sender identity, body, order and exact recipient bindings. A single dispatcher
scans indexed pages of unsettled posts. Each Run, sender and membership has a
separate queue. A failed lookup blocks that queue. Other recipients can advance.
The receiver checks `fleet:<fleet_id>:<run_id>:<message_id>:<membership_id>`
in its own Conversation's inbound channel. Retries reuse the original native
identity, sequence and timestamp. The Inbox owns acceptance and the canonical
ledger owns adoption. Only verified local adoption can supply a delegated task.
The latest Human input takes precedence. Otherwise the current task continues
or the first eligible delegation supplies it.

A durable close intent bars new writers for the affected memberships. Each
physical writer retains a membership guard and an operation lease through commit.
Closure drains writers and reconciles unsettled keys before releasing bindings.
A lookup error leaves `closing` set for recovery. No Fleet transaction waits on
native storage. Disband deletes Board rows, edges and memberships atomically.
The server retains used command IDs to reject stale edits and the disband receipt
to reconcile a lost reply. No Session file cleanup runs.

Run the [delivery model checks](fleet/verification/README.md) and `cargo test --lib fleet`
to exercise ordering, process death, cancellation and recovery.
