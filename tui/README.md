# `rustx-tui`

`/goal` shows authoritative Goal state. `/goal create <objective>` uses the native
default of 10 autonomous rounds. To set the budget at creation, use
`/goal create --budget 200 Verify the release`. The runtime continues when
eligible. Budgets are positive integers up to 4294967295 and cannot drop below
the rounds already consumed. `/goal pause`, `/goal resume`,
`/goal edit <objective>`, and `/goal budget <rounds>` use typed App Server
controls with the observed GoalRef. Stale controls fail without retry. Disabled
Goal gives a feature-disabled response. The TUI owns no timer, admission loop,
state transition, or accounting. Normal transcript activity shows Goal started,
Goal completed, Goal blocked, or Goal checked for successful native model calls.
Running and failed activity never claims a successful transition. Expand activity
for exact Tool identity, model name, call ID, arguments, result and lifecycle;
these execution facts never replace `/goal`'s authoritative current snapshot. See [Goal extension](../docs/goal-extension.md).

The rustX reference terminal client: a Pi-TUI presentation layer over the
App Server protocol.

Configuration commands can also be forwarded without starting the interactive UI:

```sh
pnpm start --binary /absolute/path/to/rustx config check --json
pnpm start --binary /absolute/path/to/rustx workflow check typed_agent --json
pnpm start --binary /absolute/path/to/rustx workflow explain parallel_checks
pnpm start --binary /absolute/path/to/rustx config show --sources
pnpm start --binary /absolute/path/to/rustx doctor --probe
pnpm start --binary /absolute/path/to/rustx --help
```

In this form `--binary PATH` comes first, then the Rust command and its opaque
arguments (including `init` declarations). Streams and exit status are forwarded.
All [configuration semantics](../docs/configuration-diagnostics.md) stay in Rust.

Foreground Workflow Tool cards expose expandable native execution details under
App Server protocol v76. Source availability also distinguishes inert decisions and enabled/unprepared sources. Parallel branches and Loop iterations retain concrete identities;
execution settlement, business checks and human Review are separate. Responses
use the root HITL queue and children expose authoritative subagent status. See the
[native projection contract](../docs/workflow-run-projection.md).

Trace inspection uses the terminal’s existing focused inspection viewport and
byte readers. `/observation` lists bounded native domains and the currently
loaded Trace record IDs. `/observation trace <native-record-id>` explicitly loads
one finite inspection head. `/content` then lists its original fields, including
an available Tool Definition; absence and unavailable definition evidence remain
distinct. Message heads advertise their own `/observation <domain>` pages and
continuations. These reads retain the returned native cut across unrelated
publications; a replaced selection or attachment rejects late results. No command
automatically loads an entire Tool result, request context, or historical body.

## The one architectural rule

**Pi TUI is only the terminal input/output projection of rustX.**

It is not a runtime, not a session owner, not an agent framework, not a model
framework, not a tool runtime, not a capability authority, and not a second
source of conversation truth.

```text
user keyboard                          rustX Runtime
     |                                       |
     v                                       v
Pi Editor / controls              App Server snapshot/events
     |                                       |
     v                                       v
rustX intent/command layer        rustX presentation projection
     |                                       |
     v                                       v
App Server request            rustX presentation components
     |                                       |
     v                                       v
rustX Runtime                         Pi rendering primitives
                                             |
                                             v
                                          terminal
```

Pi provides terminal mechanics. rustX provides semantics. The dependency
direction is never reversed:

```text
rustX Runtime semantics
        -> App Server Protocol
        -> rustX TypeScript projection
        -> rustX TUI presentation
        -> @earendil-works/pi-tui primitives
```

### The test for the layering

> If `@earendil-works/pi-tui` were replaced tomorrow with another terminal
> rendering library, would rustX App Server semantics, protocol handling,
> presentation reduction, model state, tool state, background state, and
> command semantics remain valid?

Yes. Pi-TUI dependencies are confined to TUI presentation and input
components. App Server protocol handling, projection semantics, Session
semantics, and execution semantics do not depend on Pi. Everything below
`src/ui/` is plain TypeScript over protocol values.

No suite needs a terminal. Framing, RPC, presentation projection, session
lifecycle, the model invariant, tool correlation, the process owner, and the
real `rustx` integration never reach `@earendil-works/pi-tui` at all, directly
or transitively; the presentation suites reach it only to render strings.

## Requirements

- **Node**: the nvm LTS line (`.nvmrc` says `lts/*`). The package declares
  `"engines": { "node": ">=22.19.0" }`, which is what `@earendil-works/pi-tui`
  requires.
- **Package manager**: pnpm, via Corepack. The pinned version is recorded in
  `packageManager`.

```sh
nvm install --lts
nvm use --lts
corepack enable
pnpm --dir tui install --frozen-lockfile
```

`npm install`, `npm ci`, `yarn`, and `bun` are not the project workflow; the
dependency graph and lockfile are owned by pnpm.

## Running

Use the canonical [development launcher](../DEVELOPMENT.md). It delegates to this
TUI composition root; local mode owns one `rustx app-server --listen stdio` child.
Build/install as described there, configure the host model through Rust, then run:

```sh
pnpm --dir dev tui -- --config /absolute/path/rustx.toml --workspace /absolute/path/project
```

Connect to an externally managed App Server with:

```sh
pnpm --dir tui start --connect ws://127.0.0.1:8080 --token-file /private/user/socket-token --workspace /srv/project --session SESSION_ID
```

Every initialized trusted connection can use committed-delivery APIs (see `/files`).
The same token file may contain an opaque capability or a host-issued HS256 JWT.

Both modes use App Server protocol v83. `--config` and `--runtime-root` bind the owned
local child process; they do not become Session settings. `--workspace` supplies
the Session cwd and `--model` supplies explicit Session intent. Remote Workspace
paths are absolute server paths. The TUI never parses authored configuration or
reads provider credentials. `--name` names the initial Session.

By default, a launch creates a new Session. `--session ID` selects one explicitly;
`--resume` browses the durable catalog without loading or attaching a Session.
Selecting a row creates this client's independent writable attachment. A native admission refusal
leaves the picker available; another client's control cannot block browsing.
An empty initial catalog automatically creates and attaches one Session using the
launch settings. There is no global active Session or restart-based selection.
Catalog browsing is read-only. If an unfocused resume view becomes empty after
deletion or reconnect, it offers **New Session** (Enter). Creation occurs only
after that user action, through the same operation as `/new`; the editor opens
while attachment prepares, and runtime controls require its successful receipt.
Later empty catalogs never create automatically.

Normal local exit sends SIGTERM to the owned child and waits for its #291 drain
result. Remote exit closes only this client's WebSocket. Remote disconnect
reinitializes and reattaches the focused Session, including the selected node,
from server state. Before any selection it reconnects only the host/catalog;
unanswered mutations are never replayed. If recovery fails,
Ctrl+R retries connection recovery and Ctrl+C exits. Unsubmitted editor text stays
local. See [the complete client architecture](../docs/tui-app-server.md).

Once the replacement transport is initialized, a confirmed Session/node uses
the same editable connecting surface as ordinary startup. A cold MCP attachment
does not hold the editor disabled. Only a new explicit Send records
`session/submissionIntent` on that replacement Host, before waiting for its one
attachment continuation; captured input reaches `turn/start` only after both the
intent acknowledgement and the fresh attachment have settled. Escape withdraws
the local queued input, and connection loss, stale selection or quitting cannot
forward it later. Unanswered requests from the prior connection remain unknown
and are never resent.

The focused Session keeps one local draft throughout cold reconnection. Edits,
including deleting all text or clearing a captured Send, update that same draft
while attachment waits. Attachment completion cannot restore the text from
before disconnection. A queued Send consumes only its captured input; text typed
afterward remains in the editor through attachment and input acknowledgement.
Switching to another Session still restores that Session's independent draft.
Selection saves the old complete draft and withdraws its submission target
before awaiting the new Session's metadata. Typing or paste during that read
belongs only to the selected target's independent draft; Send waits for its exact
node. Metadata or Attach failure leaves that input unbound and recoverable through
a new explicit selection, rather than executing it against the previous Session.
Only never-bound input uses a pending Session key in the existing draft cache.
Previously bound text and receipts stay under their exact Conversation key; a
different confirmed Conversation cannot inherit them. Once the exact target is
confirmed, its retained draft and newly authored pending blocks keep their order.
An attachment cached after checkpoint does not transfer that pending input:
subscription can still fail. Pending input remains independently recoverable
until App binding to the exact Conversation combines it with the retained draft.
Final resynchronization and submission-intent acknowledgement precede that
binding. Until then, captured Q and subsequent R keep their own draft owner;
withdrawal restores Q before R, then combines the older cached P ahead of both.
The complete text/receipt order P → Q → R is independent of when Attach finishes.
Restoration and navigation preserve raw text, receipts and ordering baselines;
they do not run submission validation. Editing restored text across an upload
boundary can still require restoring its original order at the next explicit
Send, but cannot turn a successful attachment into an opening failure. New input
must not erase that ambiguity or become an automatic submission.
Keeping the same logical draft also keeps the editor's paste provenance: a
pasted leading slash stays literal through reconnection. Deliberately clearing
or replacing the draft retains the ordinary command-provenance reset rules.

An explicit Send captures the complete ordered `ComposerDraft.submission`,
including text preceding a confirmed upload, its Session receipt and any tail
text. An empty tail does not make an attachment-bearing draft empty. The queued
owner forwards those captured blocks directly after attachment and intent
confirmation; it does not reconstruct them from editor text. Later typing stays
independent. Withdrawal, rejected preparation or attachment failure restores the
known-unsent blocks before later input in that same Session/conversation draft.
These restored message blocks keep literal input semantics, including a leading
slash; a refusal or withdrawal cannot turn captured text into a command.
Once an input request is dispatched, its failure or unknown outcome is never
automatically replayed.
The queued owner also captures the explicit Queue choice. During a running
Attempt, Tab still dispatches `inbound/queue` after reconnection synchronization;
Enter uses the current native projection to choose Send or Steer.

Native owns initial MCP readiness, including the submission-triggered absolute
budget from `[mcp_startup_policy].wait_timeout_seconds` (default 15 seconds). An attachment
waiting before submission consumes no such budget. A Direct source must supply
complete declarations, including every selected name for Exact. Failure or expiry
rejects initialization before the model request. Native commits successful
catalog and authored configuration changes at the Session's safe boundary.

Custom Agent roles live in `.agents/agents/<id>.md`. Use
`/settings workspace tools agent` to list built-ins and installed roles. Append
an ID to inspect a role. Append `readonly`,
`clear`, `inherit` or `capabilities read extensions` to draft a selection,
then append `save` or `discard` to the same target. An empty selection grants
no business tools. Inheritance removes the field. Background requires terminal.
Built-in roles are read-only. A workflow Agent takes a role through
`/settings workspace tools workflow <id> <node-number> profile <role>`.
Use `inherit` to restore general-purpose. `/settings` shows
native authored sources independently of Session existence. `/model` changes only
Session intent. `/session settings` inspects native application. Source commits
transfer application to the native coordinator, which commits a prepared Session
configuration itself at the Session's safe boundary; nothing in the TUI confirms
or adopts it.

## Startup sequence

```text
bind stdio child or external WebSocket
  -> initialize (App Server protocol v83)
  -> thread/start or choose a durable Session
  -> resolve the exact Session/node; begin thread/resume and editable connecting
       -> first explicit Send records session/submissionIntent
       -> native selected MCP readiness settles under that submission's budget
  -> thread/resume receipt establishes the fresh runtime identity
  -> session/checkpoint (bounded authoritative cut and cursor)
  -> session/subscribe (receipt accepted before following events)
  -> interactive
```

`/new`, `/resume`, `/fork`, and `/tree` use App Server operations.
Changing Sessions only changes client focus; other attachments and running
Sessions remain live in the same server process. Returning to a Session reuses
its projection when the attachment is still following the selected node. A
broken observation is repaired from an authoritative checkpoint. The server supports one live
node per Session: selecting another node uses **Switch to this branch**
confirmation. Native retirement is internal to that switch. A/B Session focus
changes never unload either runtime. Fork/branch editor
content remains transient until submitted. Tree and history pages have separate
bounded continuations.

Before the first real transcript turn, the screen includes a compact welcome
block with the published effective model, protocol/provider display label,
context occupancy, selected profile, active Session name when the native
Session read is available, and the basic keyboard hints. Once a real turn or
durably accepted transcript content exists, that block is reclaimed and the
compact footer carries the durable Session metadata and live status instead.

### Subagent inspection

Ctrl+Up/Ctrl+Down selects a native Subagent row; Enter opens that child's
read-only conversation over the current Main Session. The title shows the native
name and status; the existing row carries its exact identity. `i` retains the
separate status/detail surface and `D` retains the existing workspace operation.

The conversation popup has no Composer or controls. Esc returns to Main without
a request, preserving the parent's draft, cursor and presentation. It shares the
normal transcript renderer, including canonical Tool occurrence correlation and
completed-response metadata. It holds one bounded page (32 entries): PageUp
replaces it with the explicit older page, and Home resumes observation from the
locally Applied Child cursor. The native observation source distinguishes live
following from retained DurableOnly history.

Within this popup, `t` selects the next loaded non-Request Trace record and opens
its finite inspection head. `m` selects a message head, `b` selects one of its advertised canonical
collections, and `p` advances the current message or canonical collection by one
bounded page. A Tool head exposes its advertised result collections directly
through `b`. `c` selects the next advertised original field,
including an available frozen Tool Definition, and `n` reads its next byte
window, at most 65,536 bytes. Definition absence and unavailable source evidence
remain distinct. These reads use the current parent connection and retain the
selected Child conversation, Registry Activation, source mode, and returned
inspection cut. Closing the popup or replacing its owner retires late reads.
Missing or unreadable history displays its source error.

Selection/read generations and parent attachment epochs reject stale responses.
Resync and reconnect keep only the selected durable AgentId and reread it
through the current parent's authority. Parent switching closes the view.
No child Session, control attachment, process, model setting or interaction owner
is created. Routed child HITL remains on the existing root human-facing surface.
The selection helpers in `ui/subagent-navigation.ts` continue to own only row
selection; `app-server/subagent-transcript.ts` owns the disposable single-page
read projection, never canonical history.

Agent rows are keyed by `agent_id`, independently of `activation_id`. The native
`active → stopping → inactive → active` projection updates one row and preserves
selection across resume. Details expose the current and latest activation,
child conversation and frozen profile digests. The final report remains canonical
conversation content; the activity panel does not maintain a result history.
Jobs use their own `job_id` and irreversible active-to-terminal projection.
Reconnect replaces both collections from the server snapshot, then follows
`agent_updated` and `job_updated` events. No client-side lifecycle arbitration,
terminal inference, or activation generation is performed.

## Owners

| Module | Owns | Does not own |
| --- | --- | --- |
| `app-server/child-process.ts` | spawn, stdio, bounded stderr tail, stdin close, wait, fallback termination | anything semantic; it never reads stdout |
| `protocol/jsonl.ts` | LF framing, CRLF, the 1 MiB bound in encoded bytes | protocol meaning |
| `app-server/client.ts` | request ids, the pending RPC map, correlation, event delivery, ordered writes, terminal settlement | conversation state |
| `app-server/session.ts` | attach receipt, checkpoint install, subscribe, resync repair, detach, the Session epoch and control gate | agent/session semantics |
| `app-server/session-readers.ts` | bounded epoch-fenced reads: inspection viewports, deferred fields, deliveries, child pages | the attachment or the fold |
| `presentation/projection.ts` | the terminal transcript adaptation over the shared native fold (`protocol/app-server/projection.ts`, evaluated once per event or batch) | native-owned facts, canonical history, authority of any kind |
| `presentation/tools.ts` | the `ToolCallId` correlation used for display | tool lifecycle, which it only reads |
| `presentation/todos.ts` | reading the runtime's task-list projection and folding newly committed `todo` results into it | task identity, status, and dependencies, which the runtime owns |
| `sanitize.ts` | the one rule for what externally-derived text may be handed to a terminal | what any of that text *means* |
| `commands/` | slash-command parsing and dispatch (`dispatcher.ts`), typed outcomes (`outcome.ts`), pure Markdown renderers (`presentation.ts`) | parallel runtime semantics |
| `ui/components/` | the semantic presentation grammar | every fact it displays |
| `ui/preferences.ts` | reasoning visibility and expanded cards | anything the runtime owns |
| `ui/app.ts` | global focus and exit, Session binding, draft/submit, the presentation lease | every fact it displays |
| `ui/human-input.ts`, `ui/selectors.ts`, `ui/conversation-view.ts` | HITL focus/paging/responses; selection popups; the total-render conversation view — each under the app's one lease | lifecycle or epoch state |
| `ui/` | Pi components and rendering | every fact it displays |

## Presentation surfaces

Top-level `mermaid` fences in user messages, assistant answers and expanded
compaction summaries render as Unicode diagrams. Partial diagrams can appear
while the answer streams. If a finished diagram would lose content or exceed
the available columns, the TUI shows its source and a warning. Widening the
terminal redraws it. Unsupported diagrams remain ordinary code blocks.

The dispatcher classifies client information by presentation intent before it
reaches Pi. The app owns the rendering mechanics; none of these client-side
surfaces are App Server facts or canonical conversation history.

| Surface | Semantics and lifetime |
| --- | --- |
| **Inspection** | One reusable focused viewport for substantial read-only Markdown. It is bounded and scrollable with Up/Down, PageUp/PageDown, Home/End, and Escape. |
| **Picker** | Existing focused selectors and approval interactions remain overlays with their existing selection and focus semantics. |
| **Transient** | One current item, owned by the app. New feedback replaces old feedback; any input acknowledges it, and attachment/session replacement clears it. Producers keep the payload compact enough for the three-line bound; a defensive overflow is marked explicitly, and no wall-clock timer is used. |
| **Local scrollback** | Deliberately not implemented. These client events have no honest interleaving point with runtime conversation history, so they use the finite transient surface instead of a second local event store. |
| **Task panel** | The task list the runtime published, drawn between the conversation and the editor because it answers a question the reader has while typing the next message. It is derived from the runtime's own snapshot projection and the committed `todo` results observed since, holds no state of its own, is bounded so a long plan cannot push the conversation off screen, and disappears entirely when the list is empty or when the attached runtime composes no Todo Plugin. Task text is sanitized before it is drawn, so one task is always one physical row and no model-written escape sequence reaches the terminal. |
| **Preference** | Reasoning visibility and expansion choices stay in client display preferences and never become runtime messages. |
| **Control** | Canonical commands still go through the App Server. Their short acknowledgement is transient; runtime status and settlement remain authoritative runtime projection. |
| **Quit** | Shutdown is a control intent. Lifecycle failures are committed in a final Pi frame before the TUI stops, and are never turned into fake transcript messages. |

The command-to-surface classification is:

| Command | Final surface |
| --- | --- |
| `/help`, `/session`, `/tools`, `/skills`, `/todos`, `/status`, `/debug` | inspection |
| `/model show` | inspection |
| `/model` and `/model list` | picker; the selection result is transient |
| `/resume` | picker; a direct session id is a control operation with transient result |
| `/fork`, `/tree` | picker; the selected session operation has transient/replacement feedback |
| `/new` | control with transient/replacement feedback |
| `/name` | inspection of the active Session's name, as transient feedback |
| `/name <text>`, `/model <provider/model>` | control with transient result |
| `/cancel`, `/compact` | control with transient acceptance/validation result |
| `/show-reasoning`, `/expand` | preference |
| `/quit` | quit |
| invalid, unknown, or empty-result command feedback | transient |

Inspection and transient state live outside `PresentationState`: an
authoritative snapshot or event-stream resync reconstructs runtime-derived
projection state and does not carry arbitrary client feedback. Every such
replacement closes all focused overlays — inspection and every picker —
because their displayed facts or eventual selection action may have been
derived from the superseded attachment. It also clears the transient item
before the destination projection is shown.

The app owns a presentation epoch tied to the current attachment. Async
command, search, pagination, and selector continuations capture that lease
and may update local presentation only while the epoch and attachment still
match. Binding a replacement attachment, changing Session focus, or
installing an authoritative snapshot invalidates the old lease. The canonical
transcript remains reconstructed only from runtime-published durable message
and audit facts; client output never becomes a `MessageBlock`, a model request
payload, or a App Server protocol event. User input is rendered as
transcript content only after durable acceptance. The snapshot contains only
the newest bounded transcript page; PageUp requests older pages with
`session/transcript` and merges them by durable transcript cursor. Entry
identity only detects the same durable fact; it never supplies ordering. The
transcript cursor is separate from the live event cursor, so loading older
history cannot disturb event resynchronization.

The wire validator and presentation reducer share one visibility contract:
only a hidden Context-kind User message may omit `transcript_cursor`. Visible
User, Assistant, Tool, and inbound facts require the durable cursor, while a
hidden Context carrying one is contradictory protocol state. The connection
closes on malformed wire input and the reducer fails closed when called
directly; neither path fabricates a cursor or changes accepted presentation
state.

Command routing has a separate ownership boundary: rebinding the dispatcher
changes admission only for future invocations. Each admitted command captures
its `RuntimeClientAttachment` before its first await and passes that exact
attachment through every later phase, so a catalog response from attachment A
cannot cause a follow-up mutation on attachment B.

## Commands

The TUI's current slash-command surface is grouped by purpose:

### Session lifecycle

A launch already starts on an empty Session; the commands below move between
Sessions afterwards.

- `/new` — create a new independent local Session.
- `/resume [session-id]` — search persisted Sessions, or activate the given
  Session directly.
- `/session` — show active Session metadata: name, id, node, conversation, and
  node count.
- `/name [text]` — show the active Session's name, or give it one. Sessions
  are unnamed by default; `/resume` lists an unnamed Session by its first
  message, and a name replaces that line without touching history, identity,
  or lineage. Nothing is ever resolved by a name.
- `/fork` — choose a historical user message and open an editable fork in a
  new Session.
- `/tree` — inspect the active Session graph, select a node, or branch from a
  historical user message within the Session.

These operations use the runtime-owned Session catalog and graph through the
canonical App Server operations. They change focus and reproject the authoritative
result while retaining the App Server process. The TUI
does not implement a parallel Session system.

### Model and capability inspection

- `/model [show|provider/model]` — open the searchable model selector, show the
  current model view, or select a model directly.
- `/tools` — show the runtime-published Active Tools and the Available but
  inactive Tools separately.
- `/skills` — show the active Skill catalog: the effective identities the
  attached Agent can lazily load under its all/exact/none prompt-visibility
  selection. Native projections provide User and Workspace collection roots.
- `/todos` — print the complete task list the agent is tracking, grouped by
  status. The panel above the editor shows the same list, bounded. When the
  attached runtime composes no Todo Plugin, it says so rather than
  reporting an empty list: there is no task list and no `todo` tool to create
  one.
- `/status` — show the runtime-composed Agent Status and diagnostics.
- `/observation` — list finite native domains and loaded Trace record IDs.
- `/observation trace <native-record-id>` — open that record’s finite inspection
  head and advertise its original fields, Tool Definition, or message collection.
- `/observation <domain> [page-offset]` — read one advertised collection page;
  use its returned continuation offset to advance at the same captured cut.
- `/content [index [byte-offset]]` — list advertised original content and fields,
  or read one selected byte window while retaining its source identity and cut.

### Control and presentation

- `/cancel` — request cancellation of the current primary attempt.
- `/agents` — list durable Agent identities, state and current activation.
- `/agent-answer <agent-id> <activation-id>` — inspect one activation’s result.
  Expanded Code Mode receipts keep this command for earlier activations after a follow-up.
- `/send-message <agent-id> <message>` — use one owner operation for both active
  delivery and inactive resume. The client never checks status to choose a path.
- `/wait-agent <agent-id>` — wait for the activation captured by the runtime;
  a later resumed activation does not extend the wait.
- `/interrupt-agent <agent-id>` — interrupt the current activation. The same
  Agent identity and canonical child conversation remain available for resume.
- `/jobs` or `/jobs active` — list up to 64 Jobs, newest first. Use `/jobs next`
  to continue with the same membership and current states. Start again to see
  new arrivals or refresh the active filter.
- `/job-status <job-id>`, `/job-wait <job-id>`, `/job-cancel <job-id>` —
  inspect and synchronize with finite detached Tool executions. Status is a
  non-blocking snapshot; wait targets exact terminal physical settlement.
  Completion arrives proactively in native projections and canonical inbound.
- `/compact [instructions]` — ask the runtime to compact context while idle;
  optional instructions use the native 4,096-byte UTF-8 limit. Busy admission
  preserves the running response; progress and completion remain authoritative
  App Server facts.
- `/debug` — show bounded presentation and protocol diagnostics.
- `/show-reasoning [on|off]` — change the display preference for model reasoning;
  it does not change runtime model configuration.
- `/expand [latest|all|none|<tool-call-id>|job <job-id>|interaction <conversation-id>::<interaction-id>|compaction [checkpoint-id]]` —
  expand or collapse display detail without re-executing or re-fetching.

Committed native checkpoints have one Pi-style `[compaction]` marker at their
transcript anchor. `/expand compaction` toggles the active summary; an explicit
checkpoint ID selects a loaded historical marker. `/context history
[after-activation]` reads one bounded native metadata page, and `/context
projection <checkpoint-id> [item-offset]` inspects its full checkpoint. A Ready
background summary remains a status fact until the runtime installs it.

### Lifecycle and help

- `/help` — list the available commands.
- `/quit` — shut down the runtime and exit cleanly.

Each either renders projection state, changes a client display preference, or
invokes exactly one canonical App Server operation. `/model` opens the
searchable selector over `model_catalog_get` and applies a choice through
`session/setModel`, while `/model show` renders the projection's own model view;
selection remains available during active execution. Native confirmation changes
the Session's selection for future independent Attempts; the running Attempt's
frozen model/Profile remains separately labelled, even for same-Model changes.
Profile changes preserve independent request/output overrides and Summary and Title
policies; choosing another Model resets only primary overrides. Uncertain outcomes
repair displayed state by reading authority, never by replaying the mutation.
Readback does not settle an unanswered native request; the TUI keeps that
diagnostic across reconnect. Deliberately selecting the current Model submits
the complete preserved configuration so native authority decides explicit intent
versus a no-op.

`/tools`, `/skills`, and `/todos` read the projection the client already
holds; `/status` prints the
runtime's own Agent Status rendering; `/compact` invokes one
`compact_context` operation and waits for its durable terminal result;
`/debug` shows bounded diagnostics and
never a credential; the human-input surface sends one finite typed response
per explicit action to one runtime-owned interaction, routed by its exact
`InteractionRef`. Global approval policy is authored in `rustx.toml` and published
by native configuration application. The TUI never
edits displayed Tool arguments, suppresses pending prompts, auto-answers them,
or keeps a local outcome.

`/show-reasoning [on|off]` and `/expand [latest|all|none|<tool-call-id>|job
<job-id>|interaction <conversation-id>::<interaction-id>]` are the two commands that touch
nothing but the screen. They send no request, and they are also bound to keys:

| Key | Effect |
| --- | --- |
| `ctrl+l` | open the same model selector as `/model` |
| `ctrl+g` | reopen the human-input surface while interactions are pending |
| `escape` | the focused overlay acts first; otherwise request runtime cancellation while an attempt or interaction is unsettled |
| `ctrl+c` | request runtime cancellation while an attempt or interaction is active, or quit when idle |
| `ctrl+o` | expand or collapse the most recent tool card |
| `ctrl+t` | show or hide model reasoning |

Escape precedence is an app-level ownership rule: a focused overlay receives
Escape first. On the human-input surface Escape is defined per interaction
kind — an open questionnaire gets its explicit typed decline, while an
approval only dismisses the surface (presentation-only; the interaction stays
pending and Ctrl+G reopens it) — and any other focused inspection or picker
closes, restoring editor focus. With no such
overlay, an unsettled attempt or pending interaction makes Escape a runtime
cancellation request; it never becomes an ordinary editor submission. The
same rule applies to Ctrl+C while an interaction is focused. Authoritative
resync uses the same rule in reverse by closing every overlay before any new
input is interpreted.

There is deliberately **no** `!bash`, no `@file` source-code feature, and no
client-side Skill execution. `/attach` intentionally reads only the selected
local file and transfers its bytes to native metadata preparation and the binary upload carrier. Agent file and
Skill operations still travel through the native Tool/capability path. The
subagent detail view reads the addressed server projection; it grants no
filesystem or capability authority.

## Composer, capabilities and permissions

| Editing state / key | Native intent |
| --- | --- |
| Idle Enter | Send through `turn/start` |
| Running Enter | Steer through `turn/steer` |
| Running Tab | Queue through `inbound/queue` (Tab completion is idle-only) |
| Esc / Ctrl+C | Existing runtime cancellation; focused overlays retain their documented Esc behavior |
| Ctrl+P | Open a slash-command entry surface without replacing the draft |
| Ctrl+R, connected | Search local submitted prompts; Enter accepts, Esc preserves draft and cursor |
| Ctrl+R, disconnected | Retry existing connection recovery |

The native attempt phase chooses Send versus Steer. Neither submission nor a
successful cancellation response invents execution state. Admission is sent
once; unknown outcomes are never replayed. Input typed while an admission
response is pending is retained. Local history holds the most recent 1,000
submitted text prompts, excludes slash commands, and is not persisted as Session
history. Search uses Pi Input, and previews never modify the editable draft until
accepted. Accepting history intentionally replaces the draft, including receipts.

The compact queue viewport reads `snapshot.inbound.pending`. `/queue` exposes
queued Human entries in native order. Enter edits plain text, Ctrl+D removes a row
and Ctrl+S promotes it into the observed active turn. Each operation uses the sequence
and revision captured on opening. A conflict is visible and
the surface never retries automatically. Reopen to acquire another observation.
There is no local reorder or queue. Reconnect reconstructs it from the snapshot.

Welcome lists active Extensions, admitted named Agent definitions, model-visible
Skills, every active Tool grouped by native Builtin/MCP server/Managed Python
origin, and admitted Workflows. `/capabilities` opens the same complete native
inventory in a scrollable surface. This is independent of historical Tool calls
and running Subagent instances. No resource directory or configuration file is
read to reconstruct effective capabilities.

`/settings user` reads User sources; `/settings workspace "/canonical/path"` reads
an explicit Workspace. Add `approval policy`, `approval full_access`, or `approval
inherit` to save typed source intent with exact revision CAS. Add `rescan` for native
reconciliation. No Session is required.

Native automatic `rustx.toml` repair (#464) is presented, never performed, here.
`/settings repairs` inspects the latest repair receipts of the User source and the
current Workspace (this client's Session directory); `/settings user repairs` and
`/settings workspace repairs` inspect one of them, and `/settings workspace
"/canonical/path" repairs` names another Workspace explicitly. Each is one
authoritative `configuration/sourcesRead` in the scrollable inspection view, with
redacted `-`/`~` change lines, reasons, revisions and backup availability — never a
value or the file. A newly observed receipt shows one nonblocking status line under
the transcript, combined for User and Workspace; an `unresolved` or
`commit_uncertain` receipt shows as a warning or error. The first keystroke
acknowledges it, a receipt identity is announced once across reconnects, and the
line is never a conversation Turn or model input. Source notices are routed by the
host itself, independently of any attached Session. `/session settings` reports native
preparation and application; native commits the prepared configuration at the
Session's safe boundary. Uncertain mutations are reread, never replayed. Runtime approval prompts
remain independent of these source-authoring commands.

To add a file while preserving prompt text, press Ctrl+P and enter
`/attach <local-path>`. The direct slash command also works on an empty Composer.
Paths are literal (no shell expansion or quoting). The client reads one regular
file within the server-advertised ordinary upload policy (currently 2 MiB/file).
It prepares safe metadata with a retained operation ID, transfers bounded binary
chunks to the native capability endpoint, and reads that exact operation for its
original receipts. No JSON byte payload or base64 fallback exists. Subsequent
input uses only Session-owned receipts, never the local path or a server path.
Text before the action is retained before the upload; text typed afterward stays
after it. The compact attachment row summarizes the preceding region. Native
fork/branch restoration retains exact receipt order; ambiguous flat edits across
restored upload boundaries remain refused. Drafts, including receipts, are local
to each Session/conversation and survive overlays and reconnect. An unknown upload
outcome reports uncertainty and is never automatically retried.

Pi Editor owns grapheme movement/deletion, terminal cell width, multiline editing,
large paste markers and bracketed paste. Paste packets bypass global shortcuts;
pasted Enter/Tab/Esc cannot send, queue or interrupt. A pasted leading slash stays
literal on subsequent submission. An explicitly typed command token followed by
a pasted argument (such as `/attach ` plus a path) remains a command; pasting
into the leading token makes it literal until the draft is cleared or replaced.
Command-token provenance, including a pending token-end paste decision, belongs
to the logical Session/conversation draft. Activating a retained draft restores
both text and provenance, including after a refused Attach and explicit selection
of the same Session. Temporary presentation drafts and A/B selection cannot turn
a retained literal message into a command. Truly clearing or replacing text still
starts a new command-provenance boundary.
Newlines and tabs follow Pi's text normalization.
No separate text editor or timing heuristic is introduced. OS IME composition
belongs to the terminal: Pi-TUI 0.82.1 exposes committed text, not composition
start/update/end. Committed CJK/emoji/combining text is tested. If a terminal emits
an IME confirmation as the same bare Enter/Esc bytes as a runtime control, this
client cannot distinguish them. Tests do **not** claim that impossible distinction;
IME candidate handling must remain terminal-side.

rustX retains Pi's default **hidden but positioned hardware cursor** to avoid a
second visible cursor alongside Pi's editor cursor. Pi's `Focusable` propagation
and `CURSOR_MARKER` position the hardware cursor for IME candidate windows; the
built-in Editor/Input supply the markers, including focused popup inputs. For a
terminal/IME requiring a visible cursor, launch with `PI_HARDWARE_CURSOR=1`
(for example `PI_HARDWARE_CURSOR=1 pnpm --dir tui start`). This enables Pi's
supported path without inventing composition events.

Physical conformance remains a release acceptance item, not an automated claim:

| IME | Terminal environment to dogfood | Status |
| --- | --- | --- |
| Chinese IBus Pinyin | Linux GNOME Terminal, hidden cursor then `PI_HARDWARE_CURSOR=1` | Not run: this development session has IBus installed but no DISPLAY/WAYLAND_DISPLAY or graphical terminal |
| Japanese IBus Mozc | Linux GNOME Terminal, hidden cursor then `PI_HARDWARE_CURSOR=1` | Not run: no graphical terminal or accessible OS composition session |

For each row, record terminal/IME versions and test Composer, command/history
inputs and queued-input editing: candidate window follows the caret; composing
Chinese/Japanese, candidate navigation, Enter confirmation and Esc dismissal do
not send/steer/queue/interrupt; an intentional Enter after composition does.
Repeat while an Attempt runs and after resize; separately paste multiline CJK
with Enter/Tab/Esc. A terminal forwarding candidate keys as ordinary control
bytes fails this physical item: rustX cannot distinguish their origin. Do not
mark Issue #373's IME acceptance complete from committed-text tests alone.

Completed Assistant tails use that exact transcript entry's `completed_response`
usage and native duration, never the current Attempt. Settlement rereads the native
snapshot through a live refresh: fresh overlapping entries win, immutable older
pages and their cursor survive, and overlays stay open. Unjoinable or unresolved
older windows fall back to the current native window without resetting overlays.
An older-page read is accepted only while its exact requested next-page boundary
still matches; a replaced boundary discards the response without retry. Only real
resync replaces attachment presentation ownership and re-subscribes.
Paging retains whole-conversation statistics rather than summing pages;
missing reports are absent, not zero. Context occupancy uses the native last-request
reading, and model changes do not relabel its historical capacity. Heavy generation
diagnostics remain outside ordinary chat.

Pi bounds the editor height. The queue/attachment/action context has a finite
viewport, and popup frames preserve actionable rows at 160×50, 120×40, 80×24,
60×20 and 40×15. Capability detail is scrollable through `/capabilities`; it does
not take priority over HITL or the Composer.

## Native HITL

Pending Approval and Questionnaire interactions arrive as runtime-owned
`interaction_pending` events and in
the authoritative `snapshot.pending_interactions` view. The presentation
reducer sorts and replaces those facts like every other projection value;
reconnect/resync discards local assumptions and rebuilds the list from the
snapshot. The renderer shows the immutable tool identity, mode, reason, and
validated arguments for Approval, and the bounded questionnaire facts, option
descriptions, previews, review tab, and client-owned custom row. Every
response — an Approval decision or one typed whole-questionnaire submission —
is a JSON-RPC reply to the live `item/interaction/request`, retaining the exact
routed `InteractionRef` it was collected for. Snapshot facts supply presentation;
the current callback identity establishes answer eligibility. Neither kind invokes a Tool, mutates
arguments, infers an outcome from detach/EOF, or callbacks into the Agent
Loop.

All live pending interactions — any mix of Approvals and Questionnaires, from
the primary conversation and from supervised subagents — are presented by one
human-input surface. It opens automatically while an interaction is pending,
lists every pending interaction with its source (`[main]` or the subagent's
name, e.g. `Question from reviewer`), and focuses exactly one at a time.
Focus starts at the smallest routed identity, never jumps when new
interactions arrive, advances deterministically when the focused interaction
settles, and moves with `Ctrl+Up`/`Ctrl+Down` — navigation settles nothing.
The focus is derived from the authoritative projection, so it is stable
across reconnect and resync. Plain editor input always remains an ordinary
inbound message, and the activity section keeps every pending interaction
visible while the surface is open or dismissed. The TUI never settles,
suppresses, or auto-answers an interaction locally.

Dismissing the surface with `Esc` on an Approval is scoped to that exact
interaction and to the queue as it stood at dismissal: the dismissed
interaction stays pending and unanswered, and the surface stays closed for it
until `Ctrl+G`. The dismissal never hides a *distinct* new arrival — when a
different interaction becomes pending, the dismissal is superseded, the new
arrival takes the focus, and the surface reopens on its own. The move emits
no response.

An Approval panel shows the runtime's prepared invocation — tool, origin,
mode, call identity, reason, and the validated arguments, bounded by default
and expandable with `Ctrl+E` or `/expand interaction` — and offers exactly two
decisions: `Deny` and `Allow once`. `Deny` is preselected, so a generic Enter
on a freshly opened surface can never grant execution authority; Allow
requires explicit navigation first. Expanded, the detail region shows the
*complete* formatted invocation: every reason and argument line is reachable
by scrolling the region with `PageUp`/`PageDown` (presentation-only; the
Deny/Allow controls stay pinned below the detail, and scrolling settles
nothing). `Esc` on an Approval dismisses the
surface without answering (the interaction stays pending; `Ctrl+G` reopens).
The surface displays the prepared invocation; it never reconstructs one from
display text.

The focused questionnaire keeps its established surface inside the same
overlay. It reconstructs from
`snapshot.pending_interactions` after attachment/resync, shows one tab per
question plus a review/submit tab, renders option descriptions and Markdown
previews, and uses a side-by-side preview when the terminal is wide enough or
stacks it on narrow terminals. `Tab`/`Shift+Tab` changes tabs, arrows move
rows, `Enter` chooses or submits, and `Space` toggles a multi-select option.
Every question includes the client-owned `Type something.` row with a 4096
Unicode-scalar draft bound. Partial submission is valid; unanswered questions
remain visible in review. `Esc` explicitly declines only the focused
questionnaire and `Ctrl+C` keeps its existing meaning of cancelling the owning
attempt. A local draft is never converted into a response by detach, EOF, or
attachment replacement; a settled interaction closes its panel and advances
focus to the next pending interaction.

Custom-answer editing delegates raw input to Pi-TUI 0.82.1's native `Input`,
so bracketed paste, multi-character batches, Kitty printable input,
grapheme-aware cursor movement, deletion, and the 4096-scalar bound share one
input path. The questionnaire component owns an explicit height-aware
viewport: every visible line is display-width bounded, the focused row and
Review/Submit remain reachable, and long Markdown previews can be inspected
with PageUp/PageDown without allowing preview content to displace the option
list.

The footer displays the authoritative effective mode as `approval PLAN`,
`approval AUTOMATIC`, or `approval FULL ACCESS`, and appends
`· next attempt …` when the runtime has accepted a busy-time mode request that
reconciles onto the next attempt — changing the desired mode never mutates a
running attempt. Full Access is not a local prompt suppression switch: it
changes only effective approval for eligible Tool calls. It cannot activate
disabled Tools, restore excluded Tools, bypass execution/concurrency
restrictions, or answer a pending interaction. `/tools` displays each Tool's
independent execution ownership; availability, activation, and the three-mode
permission matrix are shown separately.

## The model selector

`/model` and `Ctrl+L` open the same searchable overlay over the catalog
`model_catalog_get` published. The search field delegates cursor movement,
insertion, deletion, word editing, undo, kill/yank, and bracketed paste to
pi-tui's native `Input`; rustX still owns filtering/ranking over the catalog's
published facts, highlighted identity, and selection. Enter selects the
highlighted row and Esc closes the overlay. A visible overlay owns its input,
so the app-level Ctrl+L shortcut is ignored while it is open and Esc closes it
before cancellation is considered. The existing Ctrl+C interrupt-or-quit
policy remains unchanged.

The selector searches the model reference *and* useful metadata the catalog
publishes — protocol, modalities, capabilities, Model Profiles, and
limits. It preserves configured, effective, and attempt-frozen identities and
shows the highlighted row's effective facts exactly as published. The client
does not read `rustx.toml`, infer provider behavior from a model prefix, or
invent a reasoning scale. Selecting a row calls the canonical dispatcher
`session/setModel` path; subsequent events publish the effective model without
process replacement.

The footer shows stable operating context, in retention order: current/frozen
model, effective approval and any next-attempt transition, exceptional transport/
draining/read-only state, published context usage/window, optional human Session
name, then token usage. Healthy `online`, settled `ready`, transient work, raw
Conversation/SessionNode IDs, redundant provider names and permanent help hints
are absent. Missing optional values are omitted. `/session`, `/settings` and
`/debug` retain focused identity and settings diagnostics. Child views show
`read-only · Esc parent`; direct inspection shows `read-only inspection`.

The footer prefers one line, dropping whole optional segments before using a
second line for essential facts. Compact labels preserve full identities; if an
identity cannot physically fit, `model: /settings` explicitly defers its detail
instead of printing a misleading prefix. At extreme widths only whole segments
that fit are shown. No TypeScript cwd/filesystem/Git probe supplies footer facts.
Context uses `context.occupancy`, including the historical request's
frozen window. Conversation usage uses `transcript.statistics.reported_usage`
and its explicit coverage. Neither is reconstructed from the latest Attempt
or from loaded transcript rows. Absent occupancy is labelled unreported.
The working surface alone reports compaction, thinking, Tool execution and HITL.

Tool cards share one neutral Tool surface across every lifecycle. Native glyphs
and explicit status text use local foreground accents. Output, arguments and
truncation hints do not inherit success/error backgrounds. Specialized adapters
receive result content only; the common card owns native lifecycle metadata.

Global approval policy follows the published CFG3 generation. `/settings` reads
native effective policy and provenance. Edit User or Workspace `rustx.toml`, save,
the native coordinator applies independent policy automatically. Tool approval prompts
remain runtime-owned interactions; answering one does not change global policy.

The picker, confirmation and footer read native effective/pending facts. During a
frozen Plan attempt, requesting Full access shows `Current attempt: Plan` and
`Next attempt: Full access`; it does not change the admitted attempt. No optimistic
mode is stored. Snapshot replacement closes stale overlays and reconstructs
semantic display; it never replays a control request. With no admitted/running
attempt (including a settled historical attempt), the picker says `Effective:
Plan`. A published pending mode still appears separately as `Next attempt`; it
does not itself prove a current attempt exists.

## The model invariant

`snapshot.model` is the session's *desired* configuration.
`snapshot.attempt.model` and the `attempt_started` event carry the *immutable*
model an already-admitted attempt froze. While an attempt runs on A and the
session is switched to B, the UI shows both truthfully and the running attempt
never visually mutates to B. The next admission shows B.

This is proven in `test/model-invariant.test.ts` through the pure reducer and
end to end over the transport, and again against the real binary in
`test/integration.test.ts`.

## The semantic presentation model

The transcript is a grammar of semantic components, not a log of protocol
records:

```text
user            ▌ the question, verbatim
assistant text  ordinary Markdown, no banner
reasoning       dimmed, or one `Thinking…` marker when hidden
refusal         explicitly a refusal, never an answer
tool_call       one correlated tool card
tool result     folded into that card when folding preserves canonical
                order, otherwise that card's continuation in place
publication audit  explicit non-canonical Assistant output; proposed tool
                   calls are unaccepted and unexecuted
interaction audit requested/settled historical evidence, never an active prompt
```

Canonical block order is preserved exactly: `reasoning, text, tool_call, text`
renders in that sequence, streaming and committed alike, and streaming text
renders identically to the committed text so nothing reflows on commit.

When the runtime publishes a terminal non-success attempt outcome, the
transcript renders a bounded inline band beside the interrupted conversation:
cancelled, timed out, limit exceeded, model/provider failure, or runtime
failure. A completed attempt adds no error band, and transport EOF, detach,
restart, or missing assistant text never gets reinterpreted as cancellation or
failure.

### One tool call is one visual entity

rustX publishes three different facts about one logical call:

```text
assistant tool_call block   committed conversation content
foreground execution        attempt-scoped execution lifecycle
tool result message         committed conversation content
```

Their semantic ownership stays separate. `presentation/tools.ts` joins them for
*display*, keyed by the runtime's own `ToolCallId` — never by tool name,
argument equality, list position, timing, or adjacency, so two concurrent calls
of the same tool with the same arguments stay two cards. The card renders at
the assistant block that asked for the call and evolves in place:

```text
◇ Bash · preparing        ->  ◐ Bash · running · 40/900  ->  ✓ Bash · ok · 2.8s · exit 0
```

### One entity, canonical order

rustX's canonical model permits a `tool_call` that is *not* the last block of
its assistant message: `AssistantMessageBlock` holds a plain block vector, and
`StructuralIndex::build` rejects only duplicate calls, duplicate results, and
orphan results. So `text A, tool_call X, text B` followed by a result for `X`
is a shape the TUI must render, not one it may assume away — and drawing that
result inside the earlier `X` card would move it before `text B`.

Nor does it require a result message to immediately follow the message that
requested it, so `Assistant(tool_call X)`, `User(U)`, `ToolResult(X)` is
representable too — and folding *that* result would move it before the user's
turn.

> **A committed tool result folds into its call's card only if every canonical
> fact it would be moved across belongs to the same foldable batch.**

Fold eligibility is therefore a property of the **complete canonical interval
between the call anchor and the result position**, not of the owning
assistant message's block tail. A batch — an assistant message's trailing
unbroken run of `tool_call` blocks — folds only when both hold:

```text
inside the message   nothing but tool_calls follows the batch's first call
across the interval  every entry from the anchor through the batch's last
                     committed result is a result of that same batch
```

Any `User`, `System`, or unrelated `Assistant` message in that interval
unfolds the batch. The decision is per batch and all-or-nothing: folding only
the calls whose results happen to be adjacent would move results across their
own siblings. The plan is derived fresh from the ordered transcript every
time — no `alreadyFolded` memory — so a resync agrees with itself.

When a batch does not fold, each of its calls is drawn as two fragments of one
entity:

```text
A

◇ Bash · result below
  $ cargo test

B

↳ ✓ Bash · ok · 2.8s · exit 0
  $ cargo test
  test result: ok. 842 passed
```

One identity, canonical order intact, and never the pre-#79 duplication of a
raw call block plus a running card plus a separate result block. Expanding
either fragment expands both: they are one card.

### Renderers may format, never decide

> **Tool identity may select a presentation renderer.
> Tool identity may never select or infer execution semantics.**

A stable `ToolId` picks a specialized renderer — Bash, Read, Grep, Glob, Edit,
Write — so a shell call reads as `$ cargo test --all` instead of argument JSON.
A renderer formats already-authoritative facts and is never handed the
lifecycle, so it cannot express an opinion about it: running, success, failure,
denial, cancellation, timeout, interruption, progress, duration, exit code, and
truncation all come from the App Server. Nothing reads a status out of
output text, infers running from an absent result, or infers cancellation from
missing output. A renderer that does not recognise a shape returns nothing and
the generic renderer takes over, so unknown and MCP tools (including managed
Python tool packages, which are served as MCP servers) stay fully
usable.

### Visual collapse is not runtime truncation

> **Every externally-derived band of a collapsed card is finite in both line
> count and content length.**

One dimension is not a bound. `{"payload": "<100 kB>"}` is three
pretty-printed lines; a 50 kB path, Grep pattern, or Bash command is one line;
a 50 kB denial reason is one line. A "show the first 8 lines" rule prints all
of them in full. So every band carries a two-dimensional budget:

```text
header         glyph, title, runtime lifecycle    clipped, always visible
subject        the one-line identity of the call  bounded, always visible
call detail    argument JSON, a diff, a command   bounded when collapsed
reason         failure / denial prose             bounded when collapsed
result summary runtime-published counts           bounded, always visible
result detail  the body                           bounded when collapsed
truncation     the runtime's own TruncationState  always visible
```

The card shell owns the bound, not the renderers — a renderer never receives
the collapse context, so a huge MCP argument object, a large Edit diff, a
forty-line Bash command, and a partially streamed fragment are all bounded
without any renderer having to remember to do it, including renderers written
later, and including one that puts arbitrary prose in `summary`. The two
detail bands have separate budgets, so a verbose call never squeezes its
result off the screen. An elision marker names both dimensions when both
apply: `… 2 more lines · 49016 more characters · ctrl+o to expand`.

The status header names the settlement the runtime published — `failed`,
`denied` — and stops there. The runtime's prose explaining it appears once, in
the bounded reason band, because an always-visible header that no collapse can
shrink is the wrong home for an unbounded string. `cancelled (user_requested)`
keeps its reason: a `CancellationReason` is a small typed enum, not prose.

Expanding re-renders facts the client already holds: no re-execution, no
filesystem access, no network, no runtime request. The subject stays one line
either way; expanded, it is the complete published value.

### Collapse is finite *and* reversible

```text
client collapse    finite, and reversible from facts already held
runtime truncation authoritative, and irreversible
```

Every band the client bounds is a band the client can restore, because
restoring it spends nothing but `PresentationState`. That is what makes a
bound safe to apply to text a decision is made from. **One expansion state per
entity governs every expandable band of that entity** — a background card
never expands its result body while leaving its failure reason permanently
clipped, and a pending approval's runtime-published reason and validated
arguments are both revealed together.

The runtime's own `TruncationState` is the opposite kind of fact: those bytes
never reached the client. It is reported separately and always, and expanding
never undoes it.

### Pending approvals are bounded but never hidden

A 50 kB approval reason or a `Write` request carrying 50 kB of content is
collapsed by default, because an approval prompt that scrolls its own question
off the screen is one nobody can answer. `/expand interaction <conversation-id>::<interaction-id>` reveals
the complete reason and the complete validated arguments, rendered from the
interaction the client already holds — no runtime request, no re-execution, no
read.

This is disclosure, not a second approval gate. Nothing requires the detail
to be expanded before answering, and expanding cannot edit what is being
approved:
the arguments are drawn exactly as the runtime validated them, and the runtime
resumes the operation it already holds.

### Three identity domains, three preference sets

```text
ToolCallId       a logical model-issued tool call    foreground cards
ToolExecutionId  one finite background Job          Job cards
InteractionId    one runtime-owned pending approval  interaction cards
```

All three serialize as transparent strings and nothing forbids the same string
appearing in all three, so expansion state is kept in **three** sets rather
than one string-keyed set. No naming convention (`call_*`, `exec_*`) is relied
on anywhere — a wire spelling is not a type.

```text
/expand                               toggle the latest tool call
/expand latest                        the same
/expand all                           expand every tool, background, and
                                      interaction card
/expand none                          collapse all three domains
/expand <tool-call-id>                toggle one foreground card
/expand job <job-id>                   toggle one Job card
/expand interaction <conversation-id>::<interaction-id>  toggle one pending interaction card
```

A bare id addresses the `ToolCallId` domain, always: there is no search across
the namespaces and no "first match wins". `latest` stays scoped to the
`ToolCallId` domain too — "the latest" across three unrelated identity domains
would name whichever entity a tie-break rule picked, not the one on screen.

### Configured, effective, and attempt-frozen are three model facts

```text
configured   what the session asks for            SessionModelView.configured
effective    what the runtime would actually use  SessionModelView.effective
attempt      what the running attempt froze       AttemptModelView.primary
```

All three can differ at once. `/settings` retains all labelled facts. The footer
shows the actual current/frozen model first and `next` only when the next effective
model differs. A distinct configured value is lower-priority diagnostic context.
A settled attempt's historical model is not presented as the next attempt's model.
Whole optional segments drop before essential facts use the second row.

Catalog metadata and live configuration are likewise never merged. A catalog
row states what a model *offers*, including the profile the catalog would fall
back to (`catalog default medium`). What the session asked for and what the
runtime resolved are separate lines (`configured profile`, `effective
profile`). A catalog default is never presented as current configuration, and
no profile list is invented for a model that declares no profiles.

### Reasoning visibility is not reasoning configuration

The TUI consumes only canonical App Server reasoning blocks. Provider
spellings such as `reasoning` and `reasoning_content` never enter the
TypeScript protocol or presentation layer. Whether reasoning is *drawn* is a
client preference (`/show-reasoning`, `ctrl+t`); when hidden it collapses to a
`Thinking…` marker rather than becoming assistant text. What rustX *asks a
provider for* is the effective provider `requestParams` selected by `SessionModelConfig.profile`,
which only `session/setModel` changes.

### Working status is proven, never timed

The spinner names a phase only when a projection fact proves it — a pending
interaction, a running or assembled foreground execution, the kind of the
latest streamed block, the attempt phase. There is no timer and no inactivity
threshold, and no state is invented for a lifecycle rustX does not publish.

## Testing

```sh
pnpm --dir tui typecheck
pnpm --dir tui test
```

Everything is deterministic: scripted byte and record sequences, a data
barrier rather than a delay for readiness, and no elapsed-time wait used to
establish rustX semantic ordering. The one isolated parser-boundary helper in
`app.test.ts` waits for pi-tui's bare-Esc disambiguation window; it does not
synchronize App Server or Session behavior. The presentation suites drive
projection facts directly and assert on normalized strings — `transcript.test.ts`,
`tool-correlation.test.ts`, `tool-card.test.ts`, `model-selector.test.ts`,
`status.test.ts`, `identity-domains.test.ts`, and `reconstruction.test.ts`,
which rebuilds the whole visible UI from one fresh snapshot.
`agent-job-lifecycle.test.ts` scripts Agent Active → Stopping → Inactive → resumed
updates and reconnect while retaining one selection and child ConversationId.
It also checks Job terminal reconstruction, sends without status preflight,
activation-specific wait results and interruption without optimistic state mutation.
Agent waits are not automatically retried after response loss: another wait
could capture a later activation. Job waits retain the immutable Job ID.

`test/integration.test.ts` drives the **real** `rustx` binary over the real
stdio/JSONL and WebSocket transports against the shared local provider emulator
(no external service credentials). It skips itself with a clear reason when `target/debug/rustx` has not
been built; set `RUSTX_BINARY` to point elsewhere.

## Licensing

See [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md).
`@earendil-works/pi-tui@0.82.1` is consumed as a published MIT dependency; no
Pi source is copied into this repository.

### Effective settings and explicit defaults

`/settings` owns source authoring; `/session settings` owns Session selections and
configuration status. `/debug` displays low-level native facts. Reconnect rereads
authority without replaying controls or implicitly adopting configuration.

Use `/model profile set <id>` or `/model profile clear` to select request parameter presets
(profile IDs such as `default` and `clear` remain selectable through `set`), and
`/show-reasoning on|off` for display only. `/reasoning` is no longer a command.

There are no `/defaults`, `/save-default`, `/permissions`, or `/configuration`
compatibility aliases. `/model` does not save defaults. Native commits a prepared Session configuration
at its safe boundary, under the same lock as Attempt admission.
See [the complete source/lifetime matrix and write guarantee](../docs/effective-settings.md).

### Delete historical Sessions inside `/resume`

Select a Session and press **Ctrl+D**. Rust first returns an authoritative preview
for that exact Session identity. Review the target and native ownership counts.
**Cancel is selected initially**: Enter cancels; use Tab or Left/Right to choose
**Permanently delete**, then Enter. Esc cancels a pending preview or confirmation.
Once deletion or cleanup recovery is submitted, Esc is consumed; no cancel hint
is shown while these requests are pending. An attachment-bound
`SessionDeletionWorkflow` owns settlement and native list reconciliation even
when the popup disappears. Approvals and questionnaires still take focus
immediately. Unresolved deletion results wait while another popup owns focus
and are presented again afterward. A same-attachment snapshot invalidates the
old popup and preview, but preserves submitted-operation ownership. Actual
attachment replacement or terminal transport ends observation without replay
or a fabricated outcome.

Deletion is permanent from rustX's perspective, including owned internal lineages
and child conversations. Independent `/fork` Sessions and project
files are preserved. The current Session can be deleted directly; the server
settles its runtime before durable deletion. Agents share the Session
workspace, so deletion never touches project files.

A changed preview requires a fresh preview and another explicit confirmation.
`CleanupPending` means the Session has been removed and cannot be resumed, but
some local data still needs cleanup. Press **R** on the focused notice for one
native recovery attempt. Server-confirmed durability uncertainty also offers
explicit recovery. An unknown outcome means the response was lost: reconnect or
refresh authoritative Session state. It never offers **R retry native cleanup**
or replays deletion merely because the outcome is unknown. Closing a recovery notice
hides it without discarding its native recovery action; reopening `/resume`
restores it. Resolve that action before starting another deletion.

After an external-server reconnect, the TUI rereads deletion state before deciding
whether to reattach. A server-confirmed committed cleanup/durability result is
transferred into the new connection's deletion workflow, so **R** still recovers
the original deleted Session even when it is absent from the fresh Session list.
The deletion target is observed independently of focus: deleting historical B while
A is focused preserves recovery for B and reattaches A normally. A live preview
grants no cleanup authority; confirmed absence ends the obligation. Only when the
deleted target was focused does its observation prevent reattachment of that focus.
Neither reconnect nor the recovery action replays the original deletion.

A failed Session-list refresh means visibility is unavailable, not that the list
is empty. The native deletion result and any recovery action remain intact.
Reopening `/resume` queries the preserved search and uses the fresh native rows;
only a successful empty response represents an empty list. Old pre-deletion
responses remain invalid even when the refresh fails.

Recovery always targets the original Session. Pressing **R** captures the current
search and selected neighborhood for the list refresh, including after reopening
`/resume`; it never reuses another query's continuation offsets.

Search survives reconciliation. The selector rebuilds from offset zero using
fresh native continuation pages, rejecting responses from older list generations,
and selects the next matching neighbor (otherwise the previous or empty state).
Deletion of unrelated history leaves the current runtime, transcript, editor,
model and resources untouched and causes no model request.

The TUI only confirms SessionId/revision; Rust owns scope, blockers, commit and
cleanup. See [the native Session deletion lifecycle](../docs/session-deletion-lifecycle.md).

A stale execution leaves an attachment-owned fresh-preview obligation. Replacing
its pending preview with HITL or a snapshot discards that preview, but the next
available deletion surface requests another. The obligation is consumed only
when a live surface installs a new confirmation, or when the user explicitly
cancels the stale workflow. Execution still requires a new explicit confirmation.

A typed native Session failure from execute means deletion failed before logical
commit. The TUI reloads native visibility and offers no cleanup recovery for that
failure; another attempt starts with a new preview. This differs from an unknown
client outcome. Terminal transport ends observation without replay or migration.

Direct Tool restrictions leave separately selected Agent/Workflow dispatch intact.
A model request with no Tool surfaces also needs empty Agent/Workflow selections
and no Tool-providing Native Extensions.

See [Session-owned workspace uploads](../docs/session-uploads.md) for receipt admission, model paths, fork copies and durable cleanup.

Canonical workspace uploads render their typed basenames in the transcript.
The TUI does not parse model XML or assume client filesystem paths exist remotely.

Fork/tree restoration retains ordered upload receipts with the exact draft text.
The composer reports restored uploads and submits native receipts with the draft;
it never assumes a source or client filesystem path exists on the target host.

Deletion works directly for the focused Session after confirmation. The composer
is disabled during deletion; completion focuses an existing Session or the empty
Session selector. `/resume` implicitly ensures a runtime; there is no manual
unload command and no ordinary residency status.

### Export a Session archive

`/export [output-path]` downloads the native Session archive, including durable
descendants, to the **TUI machine**. The default is
`./rustx-session-<session-id>.zip`; `/export ~/session.zip` resolves `~` locally,
even when connected to a remote App Server. Existing files are not overwritten;
parent directories must exist. Failed transfers remove the partial output when
possible and report failure. The server receives only the Session ID.
See [archive format and transport](../docs/session-archive.md).

### Delivered files

A `present` call renders as a `Present` card with the declared paths. After the
canonical Tool result commits, the card lists the delivered files in their
committed order. Each committed Workflow delivery appears at its own transcript
position with the originating node and visit. Repeated deliveries of the same
path keep separate snapshots. `/files` lists the committed deliveries of the focused Session,
newest first, one bounded history page at a time (`Load older history`). Each entry
shows the filename, type, description, original path and Conversation, its
`message#i/n` or `Workflow sequence#i/n` address, and whether Save and Open are available. Press Enter for
actions, or `s`/`o` directly. Escape cancels a running action. No file action sends
a model request.

- **Save** writes the original bytes to a path you type on the
  **TUI machine**, exactly as typed (spaces included). Save reads one authorized
  range of up to 64 KiB at a time and checks the file version again before
  publishing the copy. Save works the same on Linux
  and macOS, for a local App Server child and a remote one. The file is created
  under a new hidden `.rustx-save-*` name beside the destination, written and
  synced, then appears at the destination in one step. Existing files,
  directories and symlinks are never overwritten, and a cancelled or failed save
  leaves no partial file at the destination. "Saved" means the save created the
  destination and checked that it holds the very file it wrote. The hidden
  file, and so the saved file, is created with restrictive Unix permissions
  (mode `0600`) whatever your umask; `chmod` it to share it. Access may also be
  governed by the directory's ACL or sharing policy (for example a macOS
  folder whose ACL its new files inherit); Save leaves that policy as it is.
  Anyone who can change that directory's entries may rename or replace the
  file later. If that directory changes
  under the save (for example the hidden file is moved, or the directory is
  renamed), the save never reports more than it can show: it is "saved" only if
  the destination holds its own file, otherwise "not saved" or "unknown", and a
  hidden file left behind, or one the save cannot show it removed, is reported
  with the path it was created at. Programs that can write that directory are trusted not to
  tamper with the save while it runs. A destination that already exists, or
  that cannot be checked, is refused before anything is linked: "not saved"
  then means nothing was attempted there. Once the final step has been sent,
  any error it reports leaves the outcome unknown unless the destination is
  confirmed to hold the saved file, because on a network filesystem an error
  can answer a repeat of a step that already succeeded; check the destination
  yourself. That includes filesystems without hard links (for example FAT or
  exFAT), whose error the message names; nothing is ever written there by
  another, unsafe route. A filename containing terminal control
  characters is not prefilled; type the destination yourself. Closing `/files`
  (or switching Session, reconnecting or quitting) cancels a running action on
  the server too.
- **Open** is best effort and is offered only for the App Server child this TUI
  spawned. It asks the system opener only after the native side verifies the file
  and this machine's own path names the same regular file at that moment. The
  opener looks the path up again itself, so a file renamed or replaced in between
  can be what it opens. Open reports only that the opener accepted or rejected the
  request, never that an application opened, or which file it showed. Use Save when
  the exact file matters. An Open the opener already received is still reported
  after `/files` closes.

Remote TUI delivery reads use the ordinary authenticated connection. Save writes
byte-exactly on the client machine. Open remains available only with proven shared
filesystem identity; a server path is never assumed to be a local client path.

Upload policy distinguishes per-file and per-transfer bounds from per-User-input
receipt count/byte bounds. `/attach` uses one file per transfer; native
`uploaded_content` finally validates all accumulated receipts at send/steer using
persisted admitted sizes. Prepared loopback capabilities are revoked on host drain;
an already admitted carrier remains host-owned until terminal settlement.

Session selector rows use native Catalog metadata in manual-name, generated-title, opening-preview, identity order. The active Session header uses its native Session snapshot, which carries manual/generated labels and identity but no preview. It never reconstructs a preview from transcript text.
