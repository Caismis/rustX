# Web Console Agent ownership

The conversation surface is one resident tree backed by `AppServerClient`:
`App` subscribes only to bounded chrome (`selectShell` / `ShellView`, without
execution snapshots), `ConversationLive` subscribes to the active Session
transcript/trace, `ConversationSeat` owns composer admission/send/stop,
`TurnProcess` keeps its elapsed clock local, and `ConversationTotals` reads
whole-conversation native aggregates. Explicit Session navigation resets drafts
and remounts Session-specific views; first creation preserves composer residency
across the create ACK handoff.

Feedback ownership is split by blast radius:

- Global blocking feedback: transport incompatibility/disconnection, active
  surface attach/classify invalidation, unresolved attachment release/close,
  and durable deletion/authority uncertainty.
- Action-local feedback: transcript/trace pagination (`history.error` /
  `trace.error`), Turn cancel, interaction replies, Session export, Settings
  lookup/mutations, Workspace mutations, model selection, uploads, and commands.

`runGlobal` is not passed into conversation components.

Surface classification:

| Surface | Class | Boundary |
| --- | --- | --- |
| Conversation header, Chat column, user bubble, reasoning | B | Native transcript order and exact live message identity; no event assembler |
| Composer card, footer seats, keyboard and focus | B | Native textarea draft and typed commands; native Send/Queue/Steer/Stop |
| Tool row/tree and specialized bodies | B | Native canonical Tool projection; no browser call/result pairing |
| Approval / Questionnaire takeover | B | Native pending interaction and exact response schema; drafts only are local |
| Model / reasoning menu and popup | B | Native catalog, Session selection and revision; no provider inference |
| Permission selector | B | CFG3 source CAS and automatic native application; attempt policy stays frozen |
| Conversation and disclosure | B | Retain Harness turn composition with shared controls under [DESIGN.md](../DESIGN.md) |
| Todo / Goal / Queue, lineage, activity, transport notices | C | Existing native owners and shared presentation |

`presentation/agent` imports only presentation and React. `app/agent` and
`bindings` translate native DTOs into finite render props. AppServerClient owns
transport generations, attachment/incarnation fences, read caches and uncertainty.
No presentation surface owns execution, canonical messages, Tool settlement,
interaction lifetime or durable configuration.

WEB-12 replaces the exact Attempt line with a deterministic product projection:
Working, Queued, Stopping, connection recovery, Needs verification and actionable
failure. Idle has no status chrome. A request to stop is never a successful stop;
unresolved request evidence survives even a suggestive settled snapshot.
Tool/Job/Agent/Workflow activity remains product UI. Child Agent cards expose
their durable identity and current activation for continuation; raw Agent status,
native mailbox data and revision evidence live in the existing Inspector. Interaction cards retain their questions, Tool arguments and review
subjects, while routing IDs and review instance metadata move to diagnostics.
Goal/Queue changes are limited to diagnostic text removal; their layout, native
references, CAS, controls and the WEB-11 composer contract are unchanged.

CFG3 Save transfers desired source configuration to native reconciliation.
The current Attempt retains captured policy; later independent Attempts can use
new policy. Native context candidates require explicit Session adoption. The
permission menu renders native desired/effective/captured facts without classifying
cache impact or publication behavior.

Canonical Tool results carry `ToolCallOccurrenceRef` (Assistant MessageId plus
block index). SQLite schema 40 validates this owner and atomically maintains the
derived `canonical_tool_calls` index for bounded cross-page reads. Canonical
history carries the relationship through clone, fork and tree copies, which remap
Assistant MessageIds and preserve provider correlation IDs. The foreground
projection carries the same occurrence; only that occurrence can receive its live
state. Provider call/Tool IDs alone are never historical identity. No unproven
turn folding or inferred subcall nesting is supported.

## Startup ownership and draft continuation

`App` owns an explicit New Conversation / Session center route. The shared
composer accepts browser `File` drafts before Session creation. The
application-layer `firstSubmissions(client)` owner
(`app/new-conversation/first-submit.ts`) owns creation and the Session-scoped
continuation for one client lifetime; the client announces authority retirement
and disposal and never imports it.

| Boundary | Owning symbol | Fact / next permitted effect |
| --- | --- | --- |
| Draft gesture | `ConversationComposer`, `AgentComposer` | Resolve authorized Workspace; seal text, ordered browser `File`s and creation intent |
| Identity commit | `SessionRuntimeManager::create_session`, `SessionController::create_session_with_binding`, `SessionCatalog::publish_session` | Captured binding installed before catalog visibility; validated/persisted initial model and native identity |
| Client handoff | `AppServerClient.request` create ACK → `FirstSubmissions.submit` | Publish exact Session operation before `firstSubmitPort.handoff` prepares correlated Shell publication |
| Navigation | `ShellNavigationMachine` | Project native-owned draft continuation; publish executable route after attachment evidence and current-intent validation |
| Runtime readiness | `firstSubmitPort.attach`, `SessionLifecycleMachine`, native `load` | Capture exact attachment; consume established native model/configuration |
| Upload | `FirstSubmissions.submit`, `AppServerClient.upload` | Dispatch ordered files after readiness; capture each receipt before subsequent fences |
| Admission | `AppServerClient.send` / `turn/start` ACK | Consume local input only upon `inbound_accepted` |
| Catalog | Native `SessionSummaryInvalidations` | Refresh independently, never awaited by first-submit or attachment |
| Retirement | `FirstSubmissions.discard` / `AppServerClient.dispose` | Clear retained `File`s on admission/discard; disposal fences outstanding work |

`firstSubmitPort` fences endpoint, connection generation, authority revision,
navigation, and exact native attachment. Known pre-commit rejection keeps the
editable draft; unknown create/upload/admission outcomes never auto-replay and
remain inspectable/discardable. Settings target actors are shared with the
permission seat; no configuration coordinator lives in the composer.

The runtime publishes one native `turn_process` summary on exact Assistant and
Tool members for running, completed, and unsuccessful Attempts. Control
identity, cursor, counts, and clock come from native evidence; failed and
stopped Turns always remain open. `CompletedResponseView` owns successful
answer boundaries and `TurnTail` actions. See [CHAT.md](CHAT.md) for the
`TurnProcessView` boundary contract.

## Jobs and continuable child Agents (#411)

`RuntimeFacts` renders two native snapshot domains. `jobs` contains finite detached
Tool invocations keyed by `job_id`; a terminal Job never resumes. Status is an
immediate read, Wait targets that exact Job's physical settlement, and Cancel
uses the native settlement contract. Proactive runtime events trigger the normal
snapshot refresh, so terminal output appears without status polling.

`agents` contains durable child conversations keyed by `agent_id`. A card remains
mounted and identifiable as its native state changes Active → Stopping → Inactive
→ Admitting → Active. Admitting presents the exact native reserved generation;
Stopping may return to Active when the owner acknowledges reopened admission. `activation_id` identifies the latest finite activation and
`current_activation` identifies the current one. An activation ID is never used
as the Agent row key. Transcript reads address the durable Agent; committed child
messages and final reports use the canonical transcript renderer. Older pages
come from the native transcript endpoint, not a browser result cache. An open
transcript refreshes when native activation facts change, including settlement
and resume. Child artifact names render without borrowing the parent artifact
reader: the native API currently exposes only parent-scoped artifact reads.

Send message always sends the same `agent/sendMessage` operation. React never
chooses between steering and resuming. The registry atomically admits Active
input, reserves an Inactive activation, or rejects Admitting/Stopping input.
Interrupt ends only the current activation or cancels its pending admission.
Wait captures its target in the runtime and cannot be retargeted by a subsequent
resume. Both controls consume the native `agent_wait` result, showing the captured
activation and outcome. A captured ID with a null outcome means admission ended
before execution; a null ID means the owner observed Inactive. The returned Agent
object never overwrites a newer streamed projection: normal cursor-aware snapshot
refresh supplies the current row. A pending wait or resume request does not
disable interruption. Rejected sends preserve the draft. Requests are never retried after a lost response; reconnect replaces
the complete projection from native authority. Jobs and Agents remain scoped to
the exact current attachment.

Historical native Tool cards distinguish `job_*` from `subagent`, `list_agents`,
`send_message`, `wait_agent`, and `interrupt_agent`. Historical results never
replace the live roster. Trace records retain individual activation evidence and
carry native Agent correlation rather than deriving child identity from an
activation string. Typed `activation_origin` distinguishes a creation Tool, a
message Tool and client control. Only actual Tool origins provide a ToolCall link;
client controls never invent one. Finite Workflow child provenance retains its
native node identity and is labeled Workflow, without a fabricated ToolCall.

Reference source inspected: DeepSeek Harness
`packages/client/ui-subagent/src/client/sidebar-chat/index.tsx` and
`packages/client/ui-jobs/src/client/JobListAction.tsx` at
`477b4f420553e8a52c2fbccc464d7561b239c443`.
Adopted stable child-conversation detail, separate finite Job rows, retained output,
and snapshot-owned controls. Rejected the historical one-shot/continuable mode
branch and client lifecycle bookkeeping: rustX has one continuable Agent model.
No new upstream presentation source was imported or baseline repinned.
