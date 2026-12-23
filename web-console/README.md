# rustX Web console

Read [DESIGN.md](../DESIGN.md) first for coss UI, typography, interaction rules, and the retained conversation layout. rustX owns all runtime and product semantics.
The ordinary Session surface follows the [WEB-12 product audit](PRODUCT-SURFACE.md):
one identity/view header, contextual product status, and a Session actions menu.
Normal opening and restoration use the existing native client attachment path
without lifecycle buttons. Advanced connection recovery lives in Settings.
The normal Agent path uses the integrated Conversation, Composer, specialized
Tool cards, interaction takeover and model/permission controls. See
[Agent architecture](AGENT-ARCHITECTURE.md).
There is no legacy Agent mode or compatibility component API.


The rustX Full Web client: a Vite/React product over the native App Server.
Start with the canonical [local development launchers](../DEVELOPMENT.md).
The [Full Web dogfooding guide](DOGFOODING.md) and [conformance map](CONFORMANCE.md)
cover strict acceptance fixtures.
**Reuse the UI; keep runtime and protocol authority in rustX.**

Selected DeepSeek Harness source is checked in under `src/presentation/`, pinned to
`ddefc45fbc7f8e46dd73185e68295696d1297887`. Read [PROVENANCE.md](PROVENANCE.md)
and the per-file [source inventory](source-inventory.json). Building or running this
package never fetches Harness and requires no Harness Host or Agent.

## Install, check and build

Use Node 24+ and the exact pnpm in `package.json` (Corepack can install it).
From this directory:

```sh
corepack enable
corepack install
pnpm install --frozen-lockfile
pnpm typecheck
pnpm test
pnpm check:i18n
pnpm check:provenance
pnpm build
pnpm dev
```

Open `http://127.0.0.1:5173`. `pnpm preview` serves the production `dist/` at
`http://127.0.0.1:4173`. Both bind loopback. There is no frontend lint configuration;
strict TypeScript, deterministic tests, translation ownership, provenance and the
production build are the frontend checks. The CI job builds production once, inside
`pnpm test:e2e` right before the real-browser integration below. Rust-only jobs do
not depend on Node; generated protocol and TUI checks have their own jobs.
`pnpm test:issue-420-performance` records incremental rendering counters; it is a
measurement, excluded from `pnpm test` and from CI, and asserts no timing threshold.

## Normal local development

Use the [canonical development launcher](../DEVELOPMENT.md):

```sh
pnpm --dir dev web -- \
  --config /absolute/path/rustx.toml \
  --runtime-root /absolute/path/runtime \
  --workspace /absolute/path/workspace
```

It owns the real App Server, ephemeral transport credential, exact-root Product
Host configuration, browser launch credential, and Vite carrier. The browser opens,
authenticates, redirects to a clean URL and connects automatically. No endpoint or
token input is needed. Reload reconnects through fresh authenticated bootstrap.
Use `--no-open` for manual browser handoff; the authenticated startup URL is printed once.
The native settings resolver remains authoritative; no fake provider starts.
Choose an authorized Workspace or open a listed native Session. The browser never
supplies arbitrary cwd authority or supplies configuration authority.

Direct `pnpm dev`/`preview` remain component-only commands for focused UI work or
an independently managed runtime/Host. The [Host contract](WORKSPACES.md) describes
that operator-owned integration. Use the launcher for complete local composition.

Native authentication admits trusted clients of one user's App Server. WebUI,
TUI and external clients may share writable attachments to one Conversation.
The browser sends subprotocols `rustx.app-server.v104` and `rustx-token.<base64url-no-pad(token bytes)>` in its
WebSocket handshake. No arbitrary authorization header, native URL credential,
OAuth, tenancy, BFF or production hosting layer is introduced. Use the matching
App Server transport token, never a provider key. Provider/MCP credentials are
resolved by rustX and never entered, stored or requested here. The dedicated socket
token stays in page memory. The carrier's separate launch token is exchanged only
at `GET /?token=…`, before loading application resources. A tiny no-store page with
restrictive CSP stores only a separately generated browser-session proof in
origin-scoped sessionStorage and replaces the URL with clean `/`. The proof is sent
only as `X-Rustx-Browser-Session` on same-origin bootstrap/Product Host requests;
redirects are refused. Cookies are not authentication: they cannot isolate ports.
Reload reuses this tab's proof; carrier restart rejects it until a new launch exchange.
Neither the launch token nor App Server token enters browser storage or IndexedDB.
Only safe presentation metadata and up to 32 navigation IDs are stored in localStorage. They are hints to
read server state, not persisted conversation or interaction state.

For an external App Server, explicitly choose **Settings → Connection → Remote App
Server**, then supply its `ws://` or `wss://` root endpoint and transport token.
The token remains memory-only; reload starts in Local mode and never restores a
remote connection implicitly. Standalone `pnpm dev` without bootstrap shows recovery
and directs you to Settings. Neither mode falls back into the other. Remote attachment
does not grant Product Host Workspace authority. See [CONNECTION.md](CONNECTION.md).

See [App Server transport/protocol](../docs/app-server-protocol.md) for supported
bind/authentication semantics and deployment boundaries. No browser UI can redact
secrets a developer intentionally includes in a prompt/Tool result. The client
does not retain a raw protocol log. A `configuration/sourceWrite` acknowledgement
is authoring evidence, not application completion: Settings keeps target/lifetime
fencing, read ordering and mutation acknowledgement as three separate facts. Only
`configuration/sourcesRead` results are adopted as the whole `SourceSettings`
projection; an acknowledgement confirms its one mutation and supplies the committed
revision the save contract needs, then the projection reconverges through one
bounded authoritative read owed by that commit. A published application version is
a standing obligation, level-triggered rather than an edge: it survives an
already-running convergence read, which re-evaluates the newest obligation when its
read settles and performs exactly one more bounded read while still behind — never
a timer, a poll, or one read per notification. That obligation is also owned: a
publication or acknowledgement obligation observed while a convergence owner is
running is never discarded, and a superseded read is never treated as a satisfied
obligation. If a newer one-shot read preempts the owner's read, the owner keeps or
deterministically transfers the outstanding obligation to another bounded pass
before releasing ownership, so no publication can be left unowned.
`ConfigurationApplication.version`
orders application publications only; it never orders authored source revisions or
whole projections, so an acknowledgement carrying an equal or older version can
never overwrite a projection accepted from a causally later authoritative read.
Drafts and their CAS bases remain user intent: native projection convergence
consumes a saved draft only when the projection reaches its acknowledged revision
and never rewrites an unsaved draft's base outside the explicit review workflow.

## Ownership and recovery

- `src/presentation/`: generic theme, primitives, responsive layout and incremental
  Markdown. No imports of app, bindings, client or generated protocol are allowed.
- `src/app/components/`: extracted product sidebar, bubbles, composer, Tool and
  interaction cards. Questionnaire DTOs and draft encodings belong here and in bindings.
- `src/app/` and `src/bindings/`: render generated native snapshots into these
  components and turn gestures into typed native operations. Canonical messages
  come from `snapshot.messages`; current activity comes from `snapshot.attempt`.
  An in-flight message with an already committed ID is suppressed. No Harness
  event model, fake V3 Session log, optimistic conversation or event reducer exists.
- `src/client/`: one WebSocket, generated `protocol/app-server/v104.ts` unions,
  correlation IDs, initialize/capabilities, bounded requests, native routing,
  replaceable snapshots, connection/attachment fences and wire observer. Rust DTOs
  remain authoritative. The shared generator normalizes schema `$ref` siblings
  before TypeScript compilation so canonical message fields are not lost; it does
  not alter the Rust schema or public wire contract.

Deletion recovery obligations are keyed by the deletion target SessionId, independently
of focus/navigation. Server-confirmed `committed_cleanup_pending` and
`committed_durability_uncertain` retain a **Retry deletion recovery** notice even
when that Session is absent from the list. Its explicit action calls
`session/recoverDeletion` through the client. Conversation controls stay fenced;
Deleted/NotFound remove the obligation and refresh the list, continued committed
outcomes retain the action, and a live observation clears committed authority.
Users can settle cleanup or durability without restarting the App Server.

Unknown transport outcomes grant no recovery authority. After a lost delete or
recovery response, reconnect observes `session/deletePreview` for the target before
reattachment; only a fresh committed observation restores recovery. Neither mutation
is replayed. A recovery notice remains available when another Session is focused.

Each Session has its own target tuple (SessionId, ConversationId, runtime
incarnation, attachment ID), Applied cursor and bounded checkpoint. A/B notifications
cannot share a projection. Successful attach yields an identity receipt, followed
by an independent checkpoint and receipt-gated subscription. Cursor-contiguous
events deterministically fold the same read model below React. Bounded checkpoints
initialize, recover or explicitly reconcile. Gaps and `resyncRequired` retire incremental continuation,
coalesce an authoritative read, then subscribe after its cursor. Native bounded
replay owns checkpoint overlap; no browser event log exists. See [CHAT.md](CHAT.md).

Session selection lives only in the Sidebar. The center header identifies the
current Session and offers bounded actions and Chat/Trajectory views;
there is no top Session tab strip or alternate picker. Close view is in each open
Session's Sidebar row menu; the 32-view bound is actionable there. Internal
`openViews` represents actual browser controller ownership, never a hidden tab UI.
Sidebar View options → Close all views also releases unlisted/restored views, so
missing catalog entries cannot strand capacity. This is explicit, never eviction;
server-owned work continues exactly as for closing one view.

Every ordinary Session label uses `sessionDisplayTitle`: explicit native name >
native `SessionSummary.generated_title.text` > native `SessionSummary.preview` > exact Session identity. Before a Session exists, the shell shows **New session**.
The server owns a persisted display projection: `preview` is computed from the
canonical root user message after its commit and stored in the session catalog,
never derived by the client or at list time. Canonical commitment and projection
publication are two separate server commit points, so `preview: null` may be a
legitimately empty projection (no ordinary user message, or no renderable text in
the first one) **or** an unrepaired publication gap that persists indefinitely.
The client never guesses which. Manual naming remains `session/name`; no LLM call,
generated title, truncation or first-message summarizer exists in React. After
authoritative canonical user-message observation, a previously unnamed view reads
exact native `session/summary` metadata. Canonical history alone never settles the
first-message check: a read settles it only when it was also causally after every
`session/summaryInvalidated` observed for that Session. Failures remain retryable on
authoritative refresh/reconnect; concurrent reads coalesce within one generation and
one invalidation epoch. A `session/summaryInvalidated` notification overrides any
earlier cached-null check and forces a causally later read — one begun before it can
neither satisfy nor clear it — so a healthy live client converges with no further user
turn, manual refresh, navigation, rename or reconnect, and a legitimate null never
polls. Catalog list acceptance participates in the same ordering: `session/list`
and `session/summary` each take a ticket from one monotonic observation clock when
they start, and so does every observed invalidation, so accepting a list row never
discharges an invalidation newer than that request's start cut — including for a
Session the row itself introduces, which no exact read could have been issued for
while it was uncached. Such a row is published and then repaired by one exact
`session/summary` reread; the reread changes metadata only and never page
membership, ordering or query selection. Invalidation evidence for an uncached
Session is retired once no older observation is still outstanding.
Drafts, accepted inbound and optimistic submission never supply preview text.
`session/list` is fuzzy, bounded catalog browsing, never exact identity resolution.
`view.summary` retains replaceable exact metadata for off-page/restored views without
changing the Sidebar page or owning catalog membership. Read-order/generation fences
prevent older observations overwriting newer summaries. Rename rereads the exact summary.

Every new connection has a new generation. Socket callbacks, resolved request
continuations and attachment workers are fenced. A fresh attachment/checkpoint replaces
stale observations; old attachment work cannot overwrite a new incarnation, even
within the same connection. Native retirement may close an attachment before a delete or branch-switch reply;
its acknowledgement applies only to the exact requested operation.

**Disconnect** closes only the socket and stays disconnected. An unexpected loss
marks observations stale. **Reconnect** is explicit: initialize, list, reattach
Sessions whose current `attachmentIntent` is `wanted`, then load bounded checkpoints.
There is no automatic connection loop. Selection controls focus; `openViews`
tracks bounded browser views; `attachmentIntent` records desired controller ownership;
`attachment`/target and uncertain-operation diagnostics record server observations.
Open Session sets intent to `wanted`. Closing a view sets it to
`released` immediately, before any RPC acknowledgement or failure. Server results
never change intent. Loss marks an observed route stale regardless of intent.

Closing a view through its Sidebar row menu removes its open-view hint immediately
and sends only **session/detach**
when an observed target is available. If attach is in flight, the release waits for
its exact target; an explicit reopen waits for release before acquiring a fresh
attachment. These operations are serialized per Session, bounded to 64 queued or
running changes, and fenced by connection generation. They are never retried.
A detach failure/uncertain result stays diagnostic without reopening the view.
Switching Sessions and React unmounting alone remain presentation-only.

Disconnect, closing a view, switching focus, and React unmounting never cancel,
answer, unload or delete. Detach releases only external controller/subscription
ownership, so work and pending interactions survive. Confirmed **Delete Session**
owns any required runtime retirement, including for the selected Session.
After lost detach acknowledgement, released intent prevents reconnect from
attaching or cold-loading the Session to discover the outcome. Only a later
explicit **Open Session** sets wanted intent again. A fresh attach
cannot by itself prove the previous mutation's outcome, so uncertainty remains.

The v3 endpoint/openViews/route navigation hints retain only wanted views and
the last safe selected page for reload restoration at the same normalized
endpoint; they never choose connection material. Open-view order is not the
selected Session. Cold Session restoration still requires native attachment;
new explicit navigation supersedes an unfinished startup restore. Workflows,
Schedules and New Conversation retain their own safe route hints. Uncommitted
Session drafts, input, commands and observations are not persisted. Only native
`unknown_session` can remove a missing saved identity; a partial catalog cannot.
Replacing App Server authority closes active browser views
and focus instead of reinterpreting their IDs against the new server. Old uncertain
operations and unresolved deletion obligations remain detached, read-only evidence;
they do not block replacement except at the explicit diagnostic capacity bound. See [connection ownership](CONNECTION.md).
A released Session remains in the Sidebar catalog, without
remaining a resume hint; no persisted observation or request state is introduced.
On a fresh page the Session remains available through the native list
for explicit Open. Opening or resuming resolves through rustX's canonical
configuration owners.

AppFrame owns narrow-sidebar visibility and reports explicit Escape, backdrop,
toggle and breakpoint dismissal to the XState v5 ShellNavigationMachine. Its
committed route is independent from its single disposable preparing actor. Beginning or retiring a
pending gesture leaves the displayed conversation's Stop/upload controls valid;
only a different conversation publication or authority replacement revokes its
committed fence. Primary-page publication retains Home operation ownership.
Sidebar catalog search owns only its directory read identity; it cannot replace
the route or retire an unrelated navigation intent.
Failure retires only its own pending intent, without refreshing, reopening or
releasing an attachment. Stale cleanup cannot retire a newer intent. Overlay
dismissal retires only viewport-close interest for an already selected cold
Session; its pending executable promotion remains current. Uncommitted
History/Fork/sidebar preparation retains its own cancellation rules. Successful
programmatic closure does not cancel the committed route. Settings, connection Settings and
owning-Workspace Settings synchronously retire preparation from every
conversation entry point before committing the Settings page. The Settings machine owns internal
target/section/detail navigation; its visibility belongs only to Shell. Primary
pages and overlay dismissal preserve Home native operation fences, draft identity
and admitted continuation ownership. Returning Home revalidates its authorization
and never replays attachment or execution. A current authoritative attachment permits
immediate presentation navigation without an
attachment refresh. Cold navigation commits only after lifecycle admission and
the final gesture, generation and attachment-control checks. Dismissal or a newer
gesture retires presentation authority; an already dispatched native operation
still settles in the Session lifecycle actor. Successful publication closes the
overlay programmatically without revoking its own commit. Selecting a cold
Session immediately projects that target's non-executable Session draft for
local input staging, including selection from another Session or Workflows.
It never grants runtime controls before attachment proof. On same-authority
reconnection, the selected draft keeps its logical editor and local files. Navigation
only observes an already-admitted current-generation Lifecycle Open or current
control proof; it cannot create another Open. The Lifecycle alone decides whether
recovery is allowed: unresolved Attach outcomes, released intent and known attachment
failure do not automatically retry. A legitimate fresh Attach permits explicit Send
while MCP is still preparing; fresh attachment/control evidence promotes that exact
target to an executable route. Reconnection alone never sends its draft or replays
an unanswered mutation. A
new selection, cancellation or authority change retires the old publication
interest. Saved
route restoration starts after connection setup and Settings handoff complete,
only while the initial draft has not been replaced. Forked Sessions display
inherited and new messages in one continuous transcript, matching Harness.
There is no fork-source notice or source-navigation screen; origin metadata
remains a native Session tree fact.
The browser-lifetime `ComposerDraft` owns editor incarnation, authored content
revision, selection and revision-correlated submission tickets. React subscribes;
it never mirrors stale component-local text back into that owner. Refocusing
the same Session preserves the logical editor destination, including sidebar
selection and cold attachment admission. Fast and prepared navigation share that
comparison. Selecting another Session or an explicit executable Node/Branch/Retry
transition establishes a separate editor. Native receipt and Conversation checks
remain independent of this local draft continuity.
Known native `inbound_accepted` settlement consumes only the submitted revision
and exact selected upload entries, even while the editor is unmounted. Later
edits, including equal text authored again, remain unsent. Older acceptance does
not unblock a newer pending submission. Lost acknowledgements remain uncertain;
there is no automatic replay. Native receipt authority changes retire receipts,
not recoverable local text or File selections. Explicit successful First Submission
Discard alone replaces the incarnation and clears the discarded draft; refused
Discard and obsolete settlement cannot replace the current editor. Deliberate
executable route replacement establishes a separate editor identity.

Initial restored content is adopted once when a new logical editor key is
published. An authorized native Fork/Branch transition publishes that fresh key
and its exact Conversation seed together; ConversationSeat validates the native
Conversation before exposing the seed. Refocusing the current Session preserves
its valid seed association. Later prop references, cleared presentation fields,
remounts and discarded incarnations cannot reinitialize an existing key or
overwrite an authored revision.

Submission tickets retain typed Session/Conversation identity separately from
attachment-specific receipt authority. Known acceptance always records the
historical ticket's native evidence, but edits the current projection only when
its editor incarnation and canonical Conversation match. Same-Conversation
reattachment may settle the exact text revision; it cannot consume replacement
attachment receipts. A Node/Conversation replacement fences all old consumption
without manufacturing an authored edit. Connection retirement makes a transmitted
unacknowledged input uncertain and old-generation replies cannot invent acceptance.
The normal CommandSession lineage frontier excludes Branch/Retry/Node navigation
while inbound acknowledgement remains outstanding. Real-native held-response tests
also exercise an explicit lower-level lifecycle Switch, proving the draft identity
fence independently of that UI admission exclusion. No settlement attaches,
refreshes, switches, executes or replays input.

Historical file references remain metadata; executable workspace/Artifact byte
preview callbacks are not inherited by that route.

Request IDs provide correlation only. Separate bounded lanes permit four waits,
two Agent message admissions, two lifecycle controls and eight transmitted ordinary
RPCs, within the transport's sixteen-request work bound; the overall 64-request
pending/queue bound remains. `turn/interrupt` shares the control lane with
`agent/interrupt` and `job/cancel`, independently of ordinary RPC capacity. Full
domain lanes refuse local admission before transmission. Only ordinary RPCs use
the 30-second response deadline, which closes the transport rather than resending;
wait, admission and control lanes have no response deadline. A transmitted
side-effect with no acknowledgement is **outcome uncertain**, including create,
delete, turn/cancellation, interaction and lifecycle operations. Unsent calls are
discarded. Reconnect reads authority first; no mutation is automatically replayed.
Only authoritative correlation proof repairs an uncertain receipt. Input admission
uses its exact `inputId` and `inbound/submissionLookup`; acceptance is not execution
or success. A suggestive snapshot alone proves no operation identity. Unresolved
evidence remains in the product warning and Connection Settings.
Up to 64 unresolved mutations can be retained; new mutations are
refused before diagnostics would be silently dropped. After inspecting evidence and
verifying affected work, Connection → Review uncertain operations permits explicit
browser-local acknowledgement of non-interaction notices. This sends no RPC,
asserts no outcome, and never retries.

Pending interactions come from native snapshots and exact interaction events, including routed
Subagent interactions. Approval, Questionnaire (all six native answer shapes and
partial submissions) and Review can be answered/cancelled. Controls are disabled
while stale, responding, acknowledged-but-refreshing, or uncertain. A lost
settlement acknowledgement is never resent. Native absence removes obsolete
controls and the corresponding uncertainty. A still-pending uncertain response
remains disabled; this client does not infer retry safety from a snapshot. A fresh
page has no saved request/Promise to replay: it only offers the interactions rustX
still publishes. Exactly-one settlement remains runtime-owned.

## Supported presentation

Native Tool calls/results use extracted disclosure cards. Current Todo, Goal and
pending inbound state render as the composer context docks ([COMPOSER.md](COMPOSER.md)).
Workflow, child Agent and Job activity keep named progress cards. Child Agents
retain one stable row through sequential activations, with canonical transcript,
message/resume, wait and interrupt controls. Jobs expose finite status, wait,
cancel and retained output. Chat, child conversations, history and command panels
have no generic collection browser. The developer inspector and its protocol log
have been removed; Trajectory retains execution-event details.

Supported native gestures: list/create/open, delete preview and revision-checked
delete, Send/Queue/Steer and cancel, Goal pause/resume/edit, typed slash commands,
native Fork/Branch/Retry and Session tree navigation, explicit model selection and configuration-owned approval policy,
answer/decline/cancel interactions and contextual reconnect. Closing a view releases
its controller without stopping work. Resync,
detach and cold attach remain native client capabilities, not permanent product buttons.
Commands are client grammar, never server command strings. Unsupported slash input
is refused without prompt fallback. Retry creates a native branch and executes its
returned input once; original canonical history remains unchanged. Fork relies on
#319 for independent destination upload ownership. Lost mutation responses remain
uncertain and are never replayed; navigation/reconnect fences late continuations.
Queue and Steer expose the shared native inbound mailbox. Exact pending edits
and removal use WEB-06 revisioned operations; native semantics provide no reorder action.

See [COMPOSER.md](COMPOSER.md) for the catalog and interaction contract and
[CHAT.md](CHAT.md) for historical boundaries, cold-lineage settings and retry order.
Workspace navigation uses the Product Host. Provider/model and MCP definitions
have native typed structured editors. Skill/Agent/Workflow content, terminal,
browser canonical history and Harness runtime authority are outside Web v1.
Assistant text uses the incremental Markdown foundation; reasoning/Tool/other
blocks retain disclosures. Native transcript paging and typed attachment cards
are described in CHAT.md.

## Reproducible real-server browser fixture

No real model credentials are needed. This uses the repository's external provider
emulator over real HTTP/SSE, with the ordinary App Server and native Tools:

```sh
# repository root
cargo build --workspace --bins
cd test-support/fake-provider
uv sync --frozen
cd ../../web-console
pnpm test:e2e   # CONTAINER_ENGINE=podman to use Podman instead of Docker
```

`pnpm test:e2e` is `pnpm build && bash scripts/browser-tests.sh`: it builds the
frontend from the current source (including the artifact provenance check), then
runs Playwright against its production output on port 5173 (which must be free).
Chromium runs only in the digest-pinned Playwright container started by
`browser-tests.sh`; no host browser is installed or used. The shared Playwright acceptance suite drives concurrent Sessions, streaming, browser loss,
interactions, detached publication, cold settings resolution and native protocol evidence.
Named provider gates and explicit observations establish ordering; there are no
race-proof sleeps. The provider scenario's final report **and exit status** must
succeed. Missing browser, Rust binary or emulator is a failure, never a silent skip.
Runtime screenshots and failure traces go to ignored `test-results/`. The ten deterministic
#345 shell references are checked in under `test/e2e/shell.spec.ts-snapshots/`.

The Composer model selector uses flex sizing rather than an inherited inline
baseline gap: its 28px button is centered as a control, not as a line of text.
The narrow-screen regression repaints its model/profile labels while the footer
is sticky, returns to the original reading position, then requires exact RGBA
identity. This detects the previously history-dependent one-pixel glyph shift;
it does not use a screenshot baseline or a rasterizer-noise allowance. The
intentional half-pixel toolbar alignment correction has updated references,
and the old dark-context model-label noise allowance has been removed.

## Manual dogfooding procedure

Follow [DOGFOODING.md](DOGFOODING.md). It supplies the Product Host configuration,
named local provider scenarios, exact prompts/gates, editor/CAS checks, and
keyboard/responsive checks. The fixture must be paired with its printed Host
configuration; running an unconfigured Web server intentionally fails closed.

## Application shell

[SHELL-ARCHITECTURE.md](SHELL-ARCHITECTURE.md) records the #345 baseline and
#536 navigation ownership. `AppFrame` composes a permanent 56px primary rail,
Home's resizable 280px secondary sidebar, the selected page and a retained Home
preview/workbench. The Home sidebar collapses completely; below 1024px it opens
as an overlay beside the still-interactive rail. Only UI geometry is stored in
`rustx-shell-layout-v1` by the application binding.

Home restores its last authorized conversation or draft with the same logical
editor, unsent text and local attachments. Switching primary pages preserves
admitted native work, configuration transactions and the right-side workbench.
Settings is an independent page with General, Models, Agent, Tools, MCP,
Extensions and Advanced; internal scoped/detail navigation stays with its own
machine. The rail returns to the previous Settings section. Exact Workspace,
Connection and repair-inspection entry points select their own target/detail.
There is no top-level Settings mask, focus trap, backdrop close or Escape close.
Every Workflow exit uses its existing dirty/unsettled-edit confirmation through
the Shell route owner. Native runtime invariants and protocol contracts are unchanged.

Menus, HoverCards, Tooltips and Modals own only presentation/focus state. The
workspace adapter projects native list/cwd, Host classification and current
snapshot status. Only AppServerClient and rustX's native owners execute product
operations. No old shell, alternate primitives or compatibility exports remain.

`MarkdownText` receives `{ text, streaming?, labels? }`. Canonical content is always
plain text from rustX. The parser freezes all but the final two blocks and caches
React elements with source-offset keys. An open top-level code fence advances a
second frontier: only its last completed line/current partial line is reparsed.
Completed highlighted lines retain tokens/grammar state and React groups of 32.
Non-append text resets the generation. Settling performs one full math-aware parse,
resolving references across freeze boundaries and replacing streaming caches.

Memory invariant: one current source value (references may share it), one current
frozen/tail AST, current rendered prefix/tail, and code-prefix/token caches, all
O(current document size). There is no per-chunk AST or rendered-tree history.
Immutable arrays copy references, not every historical tree. The open-fence
frontier retains a constant number of code-value strings, not one per chunk.
A single ever-growing paragraph/list, nested fence or single unterminated code
line can still require reparsing the unstable tail; this is not a universal
constant-time parser. Append detection compares the current source prefix.

Streaming TeX intentionally stays literal; settled TeX uses untrusted KaTeX.
Reference links/footnotes crossing a frozen boundary may stay literal until
settlement, matching the pinned architecture. Raw HTML stays literal. Links allow
HTTP, HTTPS and mailto. Chat and delivered Markdown load images from explicit
HTTPS URLs and display alt text for other sources. The Workbench document viewer
can also resolve relative images through the workspace that owns the document.
Unknown code languages remain plain. Clipboard denial does not report success.

The normal real-server acceptance test still runs against the production build.
Additional browser contracts use an isolated Vite fixture on port 5174, excluded
from the production entry tree, to exercise native focus and layout at 390/900/1440px.
See [PROVENANCE.md](PROVENANCE.md) for the source/closure audit and
[CONFORMANCE.md](CONFORMANCE.md) for the test coverage map.

### Mermaid acceptance

A `mermaid` fence shows source until the entire assistant message settles.
Closing the fence or starting a following A2UI view can finish parsing the
preceding Markdown section. Neither event allows a diagram to appear.
The same rule applies after the A2UI view closes if the reply is still streaming.

Once the message settles, Pele loads the diagram type on demand and renders
an isolated SVG image with links and embedded images disabled. Use **Show code** to inspect the source.
**Copy code** copies the source in either view. Unsupported diagrams and
rendering errors leave the code visible.

[The browser regression](test/e2e/mermaid.spec.ts) starts with a closed fence,
appends an A2UI draft without trailing prose and checks that only the source
is visible for that fence. It then settles the same reply and checks the inline
view, the diagram and the exact clipboard text. [Issue #712](https://github.com/Caismis/rustX/issues/712)
defines the acceptance criteria for both clients.

## CFG3 Settings

Global Settings edits User sources without a Session. Workspace Settings resolves
the selected registered Workspace through Product Host authorization, independently
of Session focus. User and Workspace edit structured authored
semantic units, including independent Provider/Model identities, Root capability
selections, Plugins, MCP definitions and complete named-Agent resources.

Save commits one revision-fenced source mutation and leaves the loaded runtime
unchanged until native application publishes complete independent units; context changes require explicit adoption
from the focused Session header with the runtime's published eligibility and exact candidate/binding
fences. Conflicts preserve the target-specific draft and original
revision; uncertain outcomes trigger rereads without mutation replay. The bound
User config path and fixed User resource root are displayed separately.

See [the complete Settings contract](../docs/web-settings.md) and
[configuration reference](../docs/configuration.md). Browser regressions exercise
Save/adoption, CAS external edits, named-Agent editing and desktop/mobile views.

The [Settings/native auxiliary architecture](SETTINGS-ARCHITECTURE.md) documents CFG3 ownership, draft recovery, resource cards, appearance and bounded artifact preview.

Session lists show durable facts, with no residency field or permanent residency
badges. Native server diagnostics retain exact attachment/incarnation observations
and process residency. Branch switching is semantic, not
a manual unload sequence. Deletion disables controls, closes the deleted view,
and focuses another existing view or the New Conversation draft route.

### Export

Choose **Session actions → Export**. Native preflight captures a finite Session
archive, including durable descendants, then the browser download manager streams
it directly from the authenticated App Server download capability. Web does not
assemble ZIPs or buffer their bytes. Preparation failures use the existing alert;
subsequent transfer status appears in the browser's download manager. See
[Session archive](../docs/session-archive.md), including TLS proxy routing.

Native image reads and Bash description/command presentation follow the
[shared native contract](../docs/image-reading.md). Image previews use the existing
managed artifact service, never browser access to a local path.

## Conversation reading

The selected conversation stays open. The Web console also keeps ten recently
visited idle conversations, favoring pinned conversations. Running conversations,
pending questions and unread completions have separate retention. Opening another
conversation can release an older view. Its saved history stays available in the
sidebar. Reloading the page reconnects the selected conversation.

An operator can set a native runtime limit. When runtime or attachment slots are
full, the selected conversation opens with read-only history. **Resume chat**
requests live controls again after capacity becomes available.

Chat has a bounded native Turn rail. Initial reading and older-history actions
assemble a Harness-style window of at least 50 conversational messages and two
Turns, or at most 500 messages, from native pages. Loaded pages accumulate without
evicting previously read messages or imposing a total history cap. Pending native
responses and Tools outside the latest head are reread automatically by identity.
Scrolling back to the latest message retains the loaded history.
Reply and reasoning grouping consult native content bindings before discarding
empty inline text. Deferred or evicted content keeps its place and is read from
its original live, Child or historical owner.
A distant jump reads one native window at the selected Turn alongside the
independently current live tail. Return to latest releases that historical
window. Navigation intent retires obsolete reads. See
[the reading contract](../docs/conversation-reading.md) for ownership, limits,
lineage mapping and deterministic intent rules.

## Open workspace

Use **Open workspace** (the folder icon of the split button in the current
Session header), or choose a discovered application from its chevron menu. This opens the Product Host's desktop. The local
launcher supplies its shared-filesystem mapping; remote/headless Hosts report
unavailability. See [desktop opening](../docs/open-workspace.md) for supported
applications, authorization, launch feedback and platform limitations.

### Workspace panel

The Files tab follows Harness's expandable directory tree, natural directory-first
ordering, file-type artwork and full native-path toolbar. Opening a file creates
an adjacent tab; repeated opens focus that tab, while the tree keeps its expansion
and scroll position. Each file keeps its wrap/view/scroll preferences. Inactive
file tabs retain no source bytes or read request. Code and plain-text views share
explicit reload, and the code view adds syntax highlighting, line numbers and
clipboard controls. Desktop actions reread the native Session target and validate
workspace-relative paths through the same descriptor traversal as file reads.
The macOS file-manager action reveals a file in Finder; Linux opens its parent
folder. Editor actions pass the literal file path with the Session root as cwd.


The conversation header's right-panel button opens a Start page with Workspace
files and New terminal. Pages and shell tabs share one header strip: “+” opens
a Start tab, selecting an entry replaces that Start tab, and the shell menu
launches the selected shell. Split/merge and draggable pane dividers support two
working panes. Terminal colors track the app theme while preserving shell OSC
palette overrides. Files are read from the current native Session's cwd;
paths are relative, symlinks are not followed, directory pages are bounded to
2,000 entries, and text previews to 1 MiB. Descriptor-relative browsing uses the same POSIX `openat`/`fdopendir`
implementation on Linux and macOS. Remote/unmapped Hosts do not gain filesystem access.

Workspace HTML is trusted document content. It defaults to the static,
script-disabled preview; General settings enables interactive previews for
running page scripts. Interactive documents may access the network and load
remote resources, subject to normal browser restrictions. Network isolation is
not part of this preview contract.

The interactive iframe retains its opaque origin and `allow-scripts` sandbox:
page scripts cannot access the parent application's DOM or storage, and receive
no Product Host callback or native filesystem API. Local JavaScript and CSS are
packaged before execution under the original document's workspace authority,
with at most 64 assets, 4 MiB per asset and 32 MiB in total. Runtime requests do
not authorize additional workspace reads. Closing or replacing the preview
aborts its pending reads, removes its iframe and revokes its owned document URL.
Browser acceptance covers local script execution, stylesheet packaging, parent
isolation and switching back to the static preview; it does not assert that
trusted interactive documents are unable to transmit data.

Terminals use Host-owned native `interactive-supervisor` units through `node-pty`
and lazy-loaded xterm.js. Choose an
installed shell on Start, open up to eight terminals per Host, switch tabs, or
explicitly close a terminal to terminate it. Collapsing the panel detaches the
renderer while the shell continues; reopening reads its bounded 256K-character output
window. Terminal creation is idempotent by operation ID. Input is never replayed
after a transport failure. Native `session/ownershipRetired` notifications settle
terminals through their exact native ownership-generation watermark, even after
native enumeration is unavailable. Delayed retirements preserve successor PTYs,
including when a Session selects an earlier node again. The Host observes this
connection before validating the target; disconnect closes admission and settles all its terminals. Every
input/resize/create still revalidates the exact native Session/node.

`LocalWorkspaceHost.close()` is asynchronous: success means every owned unit
reported all children reaped and its outer supervisor exited. Explicit close,
natural exit, retirement and shutdown share one settlement. Termination failure
rejects close and retains capacity; a PTY leader exit alone is not proof of
cleanup. Late terminal input is retired only after observing its exact retained
owner exit; it does not bypass process-group containment or absence proof.
Capacity is released only on successful settlement. Linux uses the
existing fixed process-group membership and subreaper boundary; macOS uses the
existing supervisor process-group contract. Terminals are not persisted across
Host restarts. These are user-operated shells with the Host
user's filesystem permissions, independent of agent approval policies. Host
transport/provider secrets are not copied into the shell environment.

Run `cargo build --workspace --bins --locked`, `pnpm install --frozen-lockfile` and
`pnpm build:host` after updating. The Product Host launcher supplies the
`interactive-supervisor` sibling of its selected native binary; an unconfigured
Host cannot admit terminal execution. The reviewed `node-pty` build
is enabled in `pnpm-workspace.yaml`; Linux needs Python, make, a C++ compiler and
Node headers for native addons; macOS needs Python and Xcode Command Line Tools.
The small Node-API workspace filesystem binding exposes descriptor operations
missing from `node:fs`, without relying on `/proc` or path-based reopening.
Development, build and test commands rebuild both addons from pinned source.
This also avoids node-pty 1.1.0's macOS prebuilt `spawn-helper` missing its execute
permission (upstream microsoft/node-pty#850), without runtime permission repair. Browser code
never imports these addons. The
workbench HTTP route uses the same authenticated carrier and native Session/node
admission as the existing desktop workspace action.

Workspace files and committed Session-file deliveries also open read-only GLB,
STL, STEP/STP, IGES/IGS and Open CASCADE BREP previews. The shared 3D viewer
supports orbit, pan, zoom, standard views, part selection and visibility. Geometry
keeps its authorized fixed copy and view state while parked in another tab;
Download retains the original source. See [geometry previews](../docs/geometry-previews.md)
for units, supported variants and resource limits.

### Temporary questions

Use **Ask a side question** in the Conversation header to open a right Workbench tab while Agent work continues. It reads a committed snapshot, which may exclude streaming work. Closing the panel keeps execution running; **Cancel question** explicitly cancels that Call. **Check status** recovers an uncertain receipt or incomplete display without submitting again. Temporary answers expire after five minutes and are never canonical conversation messages. Settings → Models exposes independent Classification and BTW model policies. See [native semantics and limits](../docs/auxiliary-consumers.md).


## Visual Workflow editing

Open **Workflows**, choose Global or an authorized Workspace, then create or open
one native YAML file. Select **Start** to declare arguments and the entry node.
The inspector has one scrolling Settings surface: configure the operation,
choose typed input variables, declare output, then connect successors. A display
title is independent of **Native identity and rename**. Advanced JSON edits the
same schema as visual fields without discarding constraints.

Parallel branches and Loop bodies stay on the main canvas. Select a private Start
or Return to edit its Block contract. Collapse changes only the view; Find or a
diagnostic expands the addressed child. Loop `until` and `carry` use committed
`result`; downstream nodes see the Loop aggregate. Text Model output is the whole
string, selected as the node itself.

Use the canvas toolbar for pan/select, Add, notes, Find, Organize, Fit and minimap.
Add-after and legal edge insertion are atomic. Ctrl/Cmd+A selects the focused
Block, Ctrl/Cmd+C/V copies/pastes typed fragments, Ctrl/Cmd+D duplicates, Delete
removes selection, Ctrl/Cmd+Z / Shift+Z undo/redo, and N opens Add. Text fields,
IME, dialogs and popovers retain their keys. Copy/Duplicate waits for owned
pending input to be resolved. Save and Check show every remaining field and can
return focus to it. Invalid external files remain preserved.

Resize the inspector from its divider, including with arrow keys. Narrow editor
widths use a bottom sheet. Markdown notes, geometry, titles and field order save
in the file and survive a clean browser profile and native Copy File. Viewport
and inspector width remain personal preferences. **Save File** is one revision
checked write; a conflict keeps local changes for explicit reconciliation.

See [the authoring contract](../docs/workflow-authoring.md) and [design, evidence
and test traceability](../docs/workflow-visual-editor.md).

Existing Workspace row status uses Native v83 Thread status independently of full
transcript attachments. Exact Thread identity and process-local revision order
snapshots and notifications; reconnect/overflow repairs use pure reads. Runtime
status, connection availability and native Turn outcomes remain separate.
