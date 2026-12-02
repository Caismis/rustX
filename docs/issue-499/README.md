# Issue #499: live MCP readiness with a submission-triggered wait

PR [#503](https://github.com/Caismis/rustX/pull/503) implements the owner-approved
replacement for the original #499 cache/grace design. The first executable
Attempt waits for the finite selected MCP startup batch's validated live results
or explicit terminal outcomes. Healthy tools are present in its first provider
request. Successful supported runtime catalog/recovery updates publish
automatically at the native safe boundary.

The original one-second grace, process-wide metadata hints, cached-tool
advertisement and manual startup-readiness adoption are superseded. Their design
and measurements remain [historical evidence](superseded-grace-design.md), not
acceptance criteria for this revision.

## Superseding capture-order and public recovery correction

Expanded review of `7e1997cb` found two further paths. With a queued capture Q,
binding Attach could combine the older cached draft P with later edits R before
the connecting owner finished resync. Withdrawing Q then prepended it to both,
changing P → Q → R into Q → P → R. App binding and raw-draft combination now
follow the finite resync and intent-confirmation work. Until that cut, Q and R
retain their independent ownership; withdrawal or known-unsent refusal restores
Q before R. Only then does the exact Conversation combine P ahead of both.
Prepared Session state supports the running/Queue presentation and exact-target
reconnection without granting message dispatch authority. No flat-text insertion
offset or recursive draft-part representation is introduced.

Native public Reconcile previously recognized stale epochs and Unavailable
sources, but missed a newer explicit refresh failure retained after an older
pending success published Ready with a current epoch. The runtime recovery
predicate now also recognizes that failure under its exact still-current source
authority. A new explicit whole-batch success can clear it; stale authorization
cannot trigger recovery and no automatic retry scheduler is added.

```text
TUI: cache P | capture Q | edit R -> await resync + intent
     withdrawal/refusal: Q → R     final exact binding: P → Q → R
     successful capture dispatch: send Q once; retained editor is P → R
Native: public R1 success pending -> public R2 newer failure
        publish R1 Ready/current epoch, retain R2 failure
        public R3 -> fresh listing under current authority -> clear R2
```

Earlier evidence remains immutable. The completed local Native/TUI/Web checks on
7e1997cb do not validate this follow-up. Its browser command was gracefully
interrupted after27 reported checks when the new counterexamples arrived; exit130
and owned-process settlement are preserved separately, never called a full pass.
Startup budget/configuration, native publication/Attempt admission and #504 scope
remain unchanged.

## Historical partial-observation and retained-input correction

Expanded review of `ec76eaf2` confirmed four remaining failure paths. The TUI
could prefer an older cached draft after Host preparation succeeded but Subscribe
failed, discarding newer pending input. It also called submission validation
while switching to an edited restored draft. Pending input now keeps its own
responsibility until exact Conversation binding completes. Combining retained
state preserves the full editable text, receipts and original ordering baseline
without constructing a submission. Explicit Send or upload-prefix capture checks
ambiguous restored ordering; navigation cannot turn it into an attachment failure or
silently make it valid.

Web observation recovery now publishes the still-selected draft after an
explicit successful same-generation Refresh. It observes the Lifecycle's existing
recovery/control proof, with no extra Open or Attach. A cancelled selection,
newer target, or replacement authority still revokes that publication. The
draft's text and local file survive; recovery does not send user input.

MCP catalog rejection now invokes the existing protocol-poison/shutdown owner at
all three health checks. The diagnostic remains sanitized. A damaged stdio peer
cannot avoid a shutdown request merely because validation failed before
`tools/call`. Generation retirement still waits for physical settlement. The
real-process regression uses a peer that ignores business stdin EOF and retains
a background child: it checks the production shutdown cut and both processes'
settlement before test-driven poison or retirement.

```text
TUI: pending Q -> prepared Host attachment -> Subscribe refusal -> retain Q
     explicit retry -> exact Conversation -> combine raw P+Q -> bind -> consume Q
     navigation preserves baseline; explicit input actions validate their capture
Web: failed draft route -> explicit Refresh -> existing current control proof
     same selected intent/authority -> observe only -> executable route
MCP: recorded corruption -> catalog health rejection -> poison + shutdown request
     Failed, tools/call=0                 generation owner -> physical settlement
```

CI1541's Linux contracts failure is retained as a real failed gate. Its public
`Auxiliary { reason: Busy }` did not preserve which native admission rejected it.
Result delivery precedes the old consumer's generation advance and counted
admission release; a separate deterministic interleaving proves that a prepared
next call can legitimately lose that generation fence without provider dispatch.
The retained-result capacity fixture now waits for that actual owner and parks
the unrelated primary admission worker at its existing test gate. It neither
retries Busy nor changes production admission or capacity. No claim is made
that the original CI failure's unrecorded subtype has been reconstructed.

The review16 checkpoint and independent review below bind the new source and
actual verification cut. Earlier evidence files remain immutable. Startup clocks,
configuration, protocol versions, Attempt freezing, automatic native readiness
publication and the separate #504 scope are unchanged.

## Historical metadata-input ownership and MCP diagnostic correction

Expanded review of `31d2394f` confirmed two further gaps. TUI selection still
awaited target metadata while A's draft remained active: typing Q in that window
could copy A's private P into B and mutate A. A real selector/keyboard red run
produced4 failures at held metadata and4 passing held-Attach controls. Selection
now caches A's complete draft and withdraws its presentation/dispatch target
before the first await, then activates an independent target draft. The same
connecting owner receives its node after metadata; no string comparison guesses
input ownership. A failed read or Attach cannot submit B's input to A.

Only never-bound input uses a disjoint pending key in the existing local draft
cache. Known Conversation drafts remain under their exact key, even after a
refused reconnect. A confirmed matching Conversation can combine its retained
ordered blocks with newly authored pending input; captured queued input has
already transferred and is not appended or replayed. A different confirmed
Conversation cannot inherit the old text or receipt. Fifteen new actual-App
cases cover typed/pasted metadata input, confirmed A uploads, refusal/reselection,
same/different Conversation caches, queued-input ownership and stale Host work.
The full 179-case focused set retains the earlier literal/Queue/structured-draft
proofs. Retired selectors cannot dispatch; explicit recovery obtains a new picker.

MCP catalog health validation could fail before entering `call()`, bypassing its
credential redaction. The malformed stdio preview could therefore enter a failed
Tool result and later model feedback. The generation's runtime now sanitizes
health, poison and listing error exits at the credential owner, including refused
invocation listing. Its framing recorder receives the same captured credentials
and redacts original reason/line text before the 256/160-byte preview bounds.
This ordering also protects long credentials crossing a preview boundary. rmcp
classification, original delivered bytes and first-violation ownership stay the
same; no new parser or credential framework is introduced.

```text
TUI: select B -> cache A/Conversation X -> withdraw A target -> activate B draft
     await metadata -> exact node -> Attach -> exact Conversation -> consume Q
     read/Attach refusal -> retain B unbound; next explicit selection owns retry

MCP: captured generation credentials
     raw invalid line -> redact -> bounded recorder -> poisoned transport
     health/list diagnostic -> redact -> bounded error -> pre-dispatch Failed
     canonical/model projection receives sanitized evidence; tools/call = 0
```

The [review15 checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review15.json) and
[independent review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview15.md) bind this follow-up. The
preceding31d local full browser run completed417/0, but it did not cover these
new counterexamples and does not validate later Native/TUI bytes. Earlier evidence
remains immutable. Because Native diagnostic code changes here, current timing
rows are measured again rather than attributed to the old ea1c70 closure.
Startup policy, absolute submission deadlines, physical retirement, frozen
Attempts, automatic runtime publication, authored adoption and #504 exclusions
remain unchanged.

## Historical Lifecycle recovery and logical-draft provenance correction

Expanded review of `3af1a52a` found two remaining owner gaps. The complete local
browser run ended **415 passed / 1 failed**: the unchanged shell replacement
oracle caught a lost-ACK Attach automatically reopened by navigation. Three
additional real-App negative cases reproduced the same bypass for unknown,
failed and released attachment intent. Focused review13 successes did not cover
this automatic-Open path and do not override that failure.

Navigation now owns publication only. It observes a current-generation active
Open already admitted by the Session Lifecycle, or an existing current control
proof. Its automatic preparation only waits for that transaction; it never issues
another Open. The Lifecycle's existing unresolved/released/error recovery guards
remain authoritative. A legitimate cold recovery still exposes the selected
draft's explicit Send before MCP finishes. Final execution requires fresh native
attachment/control proof. Known refusal or unknown dispatched outcomes require
a new explicit user action, not a second automatically queued Open.

The TUI's successful-reconnect repair still missed Attach refusal followed by
explicit reselection of the same Session. A temporary empty presentation draft
reset the editor's literal marker while retaining `/cancel`. Command origin now
belongs to `ComposerDraft`, alongside text and ordered upload blocks. One draft
activation boundary restores literal provenance and pending token-end decisions;
activating the same object leaves the Pi editor untouched. Actual clear or text
replacement resets command origin. Captured known-unsent message blocks restore
as literal input; no automatic request is replayed.

```text
Web Lifecycle RECONNECT -> policy admits one Open -> current-generation owner
    Shell draft D -------------------------------> observe/wait only -> route(D)
    unresolved / released / failed -> no recovery owner -> no automatic Open

TUI draft D = {text, command origin, pending token decision, ordered blocks}
    refusal -> retain D -> explicit selector -> temporary draft -> activate D
    next explicit Send consumes complete Q once; later draft input stays separate
```

Four new real-App Web cases cover the three refusal/uncertainty controls and
explicit Send while the authorized fresh Attach is held. An added real-browser
case holds live MCP discovery across reconnect: one explicit intent, zero provider
requests before release, then one first request with the exact tools/schema and
the selected Session's upload/text. The old shell replacement assertion remains
unchanged. Six new TUI App cases exercise the actual selector, successful control,
true clear/replacement, independent A/B drafts and confirmed upload receipts; a
new editor case checks a deferred token-end paste decision. The controlled
client cases prove wire semantics, not physical MCP cleanup.

Native initialization, physical settlement, runtime publication, configuration,
protocol versions and the measurement workload are unchanged. No #504 prewarm
feature or presentation is added. The new [review14 checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review14.json)
and [independent review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview14.md) supersede the insufficient
review13 client coverage; all earlier checkpoints and CI terminals retain their
original revision and recording cut.

## Historical reconnect publication and input-intent correction

Owner review of `0b7196c8` found three client gaps despite that head's successful
FULL CI1530. These follow-up corrections preserve the native startup policy:

- A still-selected cold Web Session keeps its logical draft and local files
  across same-authority reconnection, but receives a fresh generation-bound
  preparation/publication owner. Only current attachment/control evidence can
  promote it to an executable route. Old metadata, cancellation, a newer target
  or replacement authority cannot publish it; recovery itself submits nothing.
- TUI reconnect unbinds the old presentation without replacing the same logical
  draft's editor. Paste provenance, including a pending command-token extension,
  survives. Real clear/replacement boundaries still reset command provenance.
  Known-unsent captured message restoration explicitly retains literal text
  semantics after Escape or preparation rejection.
- The connecting TUI owner captures `{ content, queue }` together. After intent
  acknowledgement and attachment/resynchronization, an explicit running Tab
  remains Queue (`turn/start`); Enter selects Send/Steer from the current native
  projection. Complete ordered blocks, receipt identity and later typing retain
  their existing independent ownership.

```text
Web: selected draft D / carrier G0 --disconnect--> D / no old publication
     same authority G1 -> correlated preparation -> current control -> route(D)
TUI: same draft/editor D --reconnect--> D (including paste provenance)
     explicit Enter/Tab -> Q={complete blocks, queue choice} -> intent + Attach
     both confirmed -> consume Q once; later typing stays in D
     known-unsent refusal -> restore literal Q before later D; no auto replay
```

These are presentation and input-owner repairs, not a new readiness mode or a
second configuration engine. Native initialization, cancellation, settlement,
runtime publication and Attempt admission owners are unchanged. In particular,
they neither start a budget before submission nor implement #504 prewarming.
Prior checkpoints and terminal CI evidence remain immutable and apply to their
recorded revisions; CI1530's green verdict does not validate these later bytes.
The [review13 checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review13.json) binds the eight
source/test inputs and actual command receipts; its
[independent review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview13.md) is separate from author
execution. The added regressions cover two real-App Web reconnect orderings,
three stale-publication guards, one real-browser recovery and thirty TUI
App/editor cases, including literal known-unsent restoration.

## Superseding structured reconnect-input correction

Owner review of `a82d7b56` confirmed that the single-draft repair below preserved
plain text but the connecting Send still captured only the editor's tail.
Confirmed upload receipts and preceding text remained in `ComposerDraft.blocks`;
an empty tail prevented even the submission intent. This correction captures a
deep copy of the complete ordered `ComposerDraft.submission(text)` at explicit
Send, then clears that draft once. Its queued owner holds `UserInputBlock[]`.
Both ordinary and connecting submission use the same captured-input dispatch
method, which never clears later editor input. The obsolete empty-draft/string
reconstruction is removed.

```text
same Session/conversation draft: [prefix, confirmed upload, tail]
                 | explicit Send captures complete blocks Q
                 v
Q waits for intent ACK + confirmed Attach/observation
                 | both succeed                 | known-unsent refusal / Esc
                 v                              v
one dispatch(Q)                       restore [Q, later draft blocks]
later editor input survives ACK        no request until a new explicit Send
```

The original11 controlled cases on `a82d7b56` produced5passes/6failures;
the ready controls already passed. The final14 cases add independent later
typing to all three refusal/withdrawal paths. They drive the real command
overlay's `/attach`, upload preparation and confirmed status receipt before
cold reconnect. Both empty and nonempty tails dispatch the exact prefix/upload/
tail sequence; no confirmed bytes are uploaded again. New typing survives
attachment and input ACK, then its next explicit Send has no old upload. Known
unsent restoration preserves both captured and newer block order. These are
client protocol proofs with a controlled binary carrier, not real provider or
MCP process counts. Previously unknown dispatched input remains unreplayed.

The [review12 checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review12.json) binds this two-file
TUI change and its actual validation receipts. Native/test1012ea1c70, the Web
probe correction and existing measurement workload are unchanged. CI1528 and
its eventual terminal verdict belong to `a82d7b56`; this correction requires
its own actual-head FULL CI and Merge verification. Prior checkpoint files
remain immutable.

## Superseding acceptance-probe transport ownership correction

Full verification of `8752fbb4` exposed two orderings of the same test-fixture
capacity violation. The local run completed414passed/1failed: the Commands
probe injected a seventh ordinary RPC while two restoring Sessions occupied all
six positions. CI1527 also completed414/415, but its probe won a slot first and
the normal Fork-point read was refused. Native correctly enforced its bound;
none of these failures is reclassified as green or dismissed as a flaky result.
The TUI single-draft fix and all Native Linux/macOS lanes passed on that head.

`wireProbe` is a second sender on the browser's physical connection. It now
owns at most one active artificial read and six total pending reads. It waits
for real ordinary capacity and temporarily withholds only the browser position
displaced by that artificial read. A browser's own seventh ordinary request is
still forwarded unchanged, with or without a probe, so genuine product overload
and Native errors remain visible. Raw replies release fixture accounting even
when their browser ACK is held; pending browser work goes before the next probe.
Retirement rejects probe owners, drops unforwarded work and fences late frames.
Other lanes remain direct, and no error is retried or converted to success.

The19 deterministic tests drive the actual helper through controlled physical
route callbacks. They prove both capacity orderings, unmasked overload, all
other lanes, pending limits, raw held/lost ACKs and old-transport retirement.
This test carrier can change cross-lane arrival order when it withholds a frame;
it is not a proof that Native received a request before cancellation or that a
physical process settled. Native cancellation/retirement invariants keep their
independent owner/boundary coverage. No production capacity, client policy,
configuration or Commands assertion changes are introduced.

The [review11 checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review11.json) binds the exact
source, independent19/0 execution, full Web3291/0/4platform-skip and real
Commands1/0 receipts. It preserves both original414/1 failures and the discarded,
uncommitted finite cold-read barrier experiment. Best-effort cold reads can
legitimately retire before dispatch, and later React reads can still run; that
experiment is not retained as a second path. Complete415browser verification
and a new actual-head FULL CI/Merge verdict are required separately.

## Superseding cold-reconnect draft ownership correction

Owner review of `f35449b8` found that reconnect kept two copies of the same
Session draft: its cached pre-disconnect value and a temporary editable value.
An empty editor after Send or explicit deletion was treated as absence, so the
fresh attachment restored the old text. The reconnect path now keeps the same
`ComposerDraft` object in both the Session cache and its connecting editor.
Editor changes, including empty text, update that one owner. Ordinary navigation
to another Session still uses its independent draft; no global clearing or new
draft strategy is introduced.

```text
Session/conversation draft D = reconnect editor D = cached draft D
                         | edit / clear
                         v
                    current value (including "")
Send captures P -> intent ACK + confirmed Attach -> one input request
editor D keeps later R/S independently ---------> ACK cannot clear R/S
```

Four deterministic reconnect scenarios cover sending retained P, replacing P
with Q before Send, deleting P without Send, and typing R/S after Send while
Attach/input acceptance are held. Three explicit Sends produce exactly three
new `turn/start` requests (one per scenario); deletion produces zero. Each
scenario also holds one old unanswered input on the retired carrier and proves
it is not replayed. These are actual TUI client protocol counts over controlled
transport, not provider/MCP process measurements. A separate actual-app
A→B→A→B scenario restores each Session's cached text with two reused attachments
and zero submission intents, input requests, cancellations, detach or unload.

Before the fix, the new final-editor assertions failed in five of six selected
cases. After the fix, all95 focused startup/composer/focus cases and the complete
TUI suite (1214passed, 0failed, 1platform skip) pass. The initial incomplete
A/B test fixture trials are retained as nonpassing receipts; they are not counted
as production failures or green validation. Exact source hashes, red/green
receipts and independent review are in [review10](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review10.json).
Native/test1012ea1c70, all Web production/fixtures and the measurement workload
remain unchanged. FULL CI1526 and Merge verification succeeded for the preceding
`f35449b8`/`00978bbe`/`85bcbac4` only; the new commit requires its own FULL verdict.

## Superseding owner-review corrections

Owner review of `e8a446fd37dfa469df4b5553f00d1581fccc2cdd` found three
production gaps after the earlier source approval. The native fingerprint
`64e9a3768527922cae763bbade69b7774602097f75fdbd1c7207d9dbada95b46`,
its approval receipt, earlier measurement files and completed validation below
are historical checkpoints. That review missed loss of profile-composed Agent controls; its
approval does not verify these corrections or the final PR head.

- Web submission intent now uses the same existing `admitSessionOperation` proof
  and reserved-dispatch-slot authorization as attachment. A missing or canonically
  replaced Workspace root refuses intent before native initialization, including
  when a valid MCP configuration and peer remain behind the replacement.
  Removing a Workspace registration still preserves configured-root authorization;
  the [existing exact-root policy](../open-workspace.md) is unchanged.
- Runtime catalog reconciliation preserves the complete adopted capability base,
  including all five profile-composed Agent controls. Those controls stay outside
  the ordinary selectable Tool catalog and do not depend on an enabled Workflow.
  Unchanged observations remain semantic no-ops, while active Attempts keep their
  complete frozen inventory and the next Attempt receives eligible new schemas.
- Frozen-tool validation retains the exact transport, epoch and tools returned by
  discovery. One invocation may establish one transport; if that transport dies
  after discovery, that invocation fails without replacing it again or sending
  `tools/call`. A later independently owned invocation may reconnect.

The TUI clean-build prerequisite and fixture cleanup repair in `f7cae82a0` remains
separate. The shared browser gate now also supplies its mandatory cancellation
signal and retains cancellation diagnostics and cleanup. New source regressions
are mapped below. Earlier correction-specific measurement and independent-review
receipts are linked below; fresh full validation and final FULL CI/Merge
verification belong to the [PR validation record](https://github.com/Caismis/rustX/pull/503)
until their new receipts are recorded here. Earlier passing runs are not substituted for them.

## Superseding lifecycle-admission and cancellation corrections

Owner review of `5a86a5631019ea0c7c16e12ed07bd92aa3869198` found four
remaining lifecycle gaps. Its completed local Rust run (5468 passed, 0 failed,
16 ignored), complete browser run (406 passed), review3 fingerprints and CI
#1517 are historical evidence for that revision, not verification of these
corrections.

- `session/attach` has no generic Web RPC response deadline. Native initialization
  may remain pending before submission; the first accepted native submission
  arms the configured absolute deadline. A Web attachment already pending for
  25 seconds must not lose its connection five seconds into a fresh 15-second
  native budget. Actual transport loss still correlates every outcome exactly
  once, preserves uncertainty and never replays an operation.
- Attachment RPCs use their own finite lifecycle lane, bounded by Native's
  existing 32 external attachments per connection. They retain request ownership
  through response disposition. Excess attachment requests are explicitly
  refused; they do not enter an indefinite browser queue. Six cold attachments
  cannot occupy ordinary operation capacity. `session/create`, `session/read`
  and `session/settings` share two inert Session metadata positions; creation
  persists identity without initializing MCP. The whole first-submission path,
  including a new Session's eventual attachment, remains reachable. Fresh Host
  classification is still required at final dispatch; no cwd authorization
  cache is added.
- The initialized transport becomes globally connected independently from
  per-Session runtime restoration. Each bounded Session actor restores under
  its own generation, target, Host and observation proof. Cold attachment cannot
  block another Session or the submission intent that arms its native deadline.
  `connect()` completion is transport readiness, not attachment settlement.
- Startup discovery consumes exactly the transport acquired by its counted
  preparation owner. Listing cannot perform a hidden second connection attempt.
  Transport loss or invalidation fails that source; cancellation retires the
  same registered physical owner and waits for settlement. Occupied preparation
  permits and diagnostic evidence survive until their actual settlement boundary.

The connection envelope is **50**: 32 attachment, six ordinary, eight observation,
two metadata and two control positions. Process admission is bounded by
`max_connections * 50`, with noncontrol work limited to `max_connections * 48`.
Ready-input fairness is bounded by 50 response completions plus 51 observations.
The metadata lane shares the existing 64-request Web pending bound and its
30-second response timer starts at actual send. Attachment waiting has no such
response timer. TUI uses the same finite lane policy and keeps its existing
response-clock policy. No public mode or compatibility path is added.

The prior metadata-only change solved existing-Session node/cwd reads but left
new creation and attachment, pre-submission response timing and reconnect
readiness coupled to cold runtime waits. Its immutable review3 evidence remains
attributed below. Current command receipts, measurements, independent review and
exact final head/base/merge FULL CI verdict belong to this correction's evidence
and the [PR validation record](https://github.com/Caismis/rustX/pull/503).

## Superseding cold-navigation and recovery corrections

Owner review of `d2a5aff54e9e82df1680ad4887f6824cdb556976` identified two
client entry paths missing the submission-triggered deadline and a Delivery
fixture still equating its non-Attachment workload with the old whole-connection
capacity. The bounded native readiness policy remains unchanged.

- Web selection from an attached Session, Workflows or History, including cold
  History Return, immediately exposes the selected Session's own local draft.
  Navigation alone records no intent. Explicit Send records that exact
  Session/node's receipt under fresh Host authorization; uploads and execution
  still wait for confirmed attachment. The local pending draft does not activate
  the registered intake registry, retire the previous Session's intake or consume
  its in-flight ticket. Late acknowledgements cannot clear another editor's
  text, files or submission. This does not introduce a cross-Session draft store;
  the existing single-editor replacement rule applies at executable publication.
- TUI installs and watches the negotiated replacement Host before recovering the
  confirmed Session/node through its ordinary editable connecting flow. A new
  explicit Send can record intent while Attach is pending; exactly one
  continuation waits for both intent acknowledgement and attachment/observation.
  The old connection's unknown input is never replayed. Withdrawal, target change,
  replacement authority, disconnect and quit preserve their existing fences.
- The Delivery cancellation fixture explicitly fills the eighteen non-Attachment
  positions: six ordinary, eight observation, two metadata and two control. Its
  fourteen unrelated parked operations, physical read and two held metadata
  reads leave the final control position for cancellation. Physical settlement
  still owns the read permit; every response remains exactly once. Independent
  tests continue to cover the complete fifty-position envelope and Host's 48+2
  reserve, without manufacturing thirty-two attachment waiters here.

A further native owner competition was confirmed during validation: creating a
catalog observer's resident guard after Loaded publication could compete with a
newly admitted compaction or recovered Attempt. The observer owner is now prepared
and counted while composition is inert, before activation. Its future is polled
only after exact Loaded/result publication; losing activation, cancellation or
registry publication drops that unspawned owner. It adds no semantic preparation
admission after publication. A deterministic activation/observer barrier proves
that an idle Loaded runtime can admit exactly one compaction while the observer
is held, with zero provider requests, then settles the observer at close.

The historical CI #1518 compaction test lost its entered channel without retaining
the actual early admission reply. That original cause cannot be reconstructed
from its log. The new diagnostic records such a reply, and the concrete current
owner competition is fixed; neither fact retroactively establishes that CI
failure's cause. The preceding source review and focused green tests likewise did
not detect these entry paths or the obsolete capacity assertion.

## Superseding selected-target and viewport ownership correction

Complete browser acceptance on preceding `bfaca081` recorded **392 passed,
18 failed**. Nine sidebar, one stale retained-target and eight Settings tests
still expected the old pre-ACK route to remain on A. Those results remain failed
evidence. A separate controlled 390px production-client shell case confirmed a
real owner gap: closing the sidebar retired selected cold C's publication
continuation. C's intent and first input dispatched after Attach, but its route
stayed `session-draft`. The input acknowledgement was held, so that red case
proves the dispatch-stage publication cut; it does not prove acknowledged input
acceptance or a real Native/provider execution.

The selected Session's preparation/publication owner now survives unrelated
sidebar and Settings viewport actions. Only that exact gesture's later
viewport-close interest is withdrawn; its selected-target continuation stays
owned, including cold History Return. Explicit cancellation, a newer destination
and authority retirement preserve their existing boundaries; unselected
History/Fork preparation retains its former cancellation. Selection or panel
closure never synthesizes submission intent. Tests require the correct local
Session, zero execution before explicit Send/readiness, its first input exactly
once after Attach, formal route publication after acknowledgement and a usable
editor for the next input. A and B's unrelated state remains owned separately.

The focused final **25/0** command includes four real Native MCP browser cases
from Session/Workflows at both 1440px and 390px, plus three controlled 390px
sidebar/User Settings/Workspace Settings publication cases. Each real Native
case requires one provider request, one listing and zero `tools/call`; each
controlled shell case checks two exact C input dispatches, without claiming two
provider requests. The remaining sidebar, stale-target and Settings refusal/supersession cases retain explicit
authority and zero-implicit-intent checks. A development focused run was **23/2**:
the two failed cases attempted to fill correctly disabled editors after
controlled attachment refusal. The final tests assert that refusal, disabled input and zero intent
instead. That failed invocation remains failed evidence.

The first Web unit invocation failed six suites before test collection because
`pty.node`/`workspace_fs.node` were unavailable during imports while a concurrent
browser build was rebuilding native addons. It recorded 3214 passing tests and
four platform skips, not a complete green run. A separate serial rerun passed
all **3272 tests**, with four platform skips. No suite was skipped to replace
that failure. The [review6 record](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review6.json) preserves
receipts and trace identities; [independent source review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview6.md)
is separate from execution and current-head CI.

## Superseding Chat upload-fixture admission correction

Complete browser acceptance on preceding `5aece5c6` ended with **414 passed,
1 failed, 0 skipped**. Independent trace/source inspection of the Chat failure
found that programmatic `setInputFiles` ran during the last reconnect before the
replacement Attach/Subscribe completed, while its hidden file input was disabled.
Production rejected that pick before acceptance: no chip or upload RPC appeared,
and the next turn carried text only. This does not establish an accepted upload
being lost or a production intake-retirement regression.

Only the Chat acceptance fixture changes. It now waits for the current physical
socket's exact full-target Attach/Subscribe authority and an enabled picker, then
requires note.txt's ready chip and actual native uploadStatus receipt before
Send. The final input must carry that exact receipt. Original upload/provider
response, canonical receipt, reconnect persistence, actual image/lightbox and
URL-lifetime assertions remain. No production code, timeout, ignore or exception
handling changes. Cold-target local selection/submission is separately covered.
The exact final Chat invocation passed **1/0**, and final typecheck passed; the
old **414/1** complete invocation remains failed evidence. The [review7 record](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review7.json)
retains its actual terminal receipt, three archived artifacts and precise trace
scope. [Independent final source review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview7.md) is
separate from complete current-head verification.

## Superseding catalog-recovery test synchronization

CI #1522 on `866f6024` failed
`issue459_removed_profile_with_capability_change_recovers_before_adoption`
with `AdoptionError::Busy`: 4512 passed, 1 failed and 6 ignored in the Linux
contract lane. Its eligibility subscription preceded configuration preparation
and model selection. Eligibility is advisory, so an older preparation's queued
Busy/Eligible pair cannot prove that a later Attempt has released admission.
The historical failure did not log the precise Busy owner; this test gap does
not retrospectively prove a production ownership regression in that CI run.

Both analogous removed-model/Instructions and removed-profile/Capabilities
fixtures now await configuration owners, open a fresh eligibility cut and hold
the actual provider request. They prove that the current Attempt owns Busy,
explicit adoption is refused and the same candidate remains retained. Only
after releasing that provider request, observing its exact settlement and
confirming idle do they adopt. Original model, request, authored-intent isolation,
tool inventory and resource-retirement assertions remain. No production code,
retry loop, timeout or admission rule changes.

The [review8 checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review8.json) and independent review
record the exact test input and command scopes. The preceding complete local
browser run passed 415/0/0 skipped, with its original receipt retained. New full
Rust validation and actual new-head/base/merge FULL CI results belong to the
[PR validation record](https://github.com/Caismis/rustX/pull/503); CI #1522 remains
failed evidence regardless of other successful jobs.

## Superseding current-attachment reading-range fixture correction

The complete local browser invocation on `6a3e13cc` found one Chat scroll
assertion failure: an overflow check observed the old attachment's52-row retained
window before the new Attach acknowledgement. The final off-tail gesture acted
on its replacement's14-row fitting head, so it had no real scroll range. Native
initial pagination then assembled52rows and followed the tail to896px.

The test now confirms the current physical Attach/Subscribe, retirement of the
old ledger DOM and current Stop authority before its existing real-range check.
It retains the exact final `scrollTop === 0` assertion and all provider, history,
upload, image and URL assertions. No production attachment-key policy, timeout,
retry or sleep changes. Typecheck and the real Chat case pass. Independent source
and trace review is recorded in [review9](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview9.md).

The original invocation remains153passed/1failed/1interrupted/260notrun, exit130:
it was gracefully interrupted after archiving/diagnosis, not completed or green.
The [current checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review9.json) preserves its exact
receipt/artifacts and the unchanged Native/test ea1c70 full5475/0/16, TUI1209/0/1
platform-skip and Web3272/0/4platform-skip source scopes. A new frozen-source
complete415browser run and final actual head/base/merge FULLCI are required.

## Startup policy and its clock

```toml
[mcp_startup_policy]
wait_timeout_ms = 15000
```

The default is **15,000 milliseconds**. CFG3 applies User/Workspace precedence to
the complete object: an omitted Workspace object leaves the User object in force;
an empty Workspace object restores the product default. Positive integer values
and checked monotonic deadline construction are required. Native authoring,
schema, resolution, provenance and source round trips preserve the field. Existing
editors do not need a new settings control.

Preparation without an accepted executable intent can begin before the first
submission, with **no owner-level elapsed-time startup deadline**. Native captures
the first submission intent's monotonic timestamp before any MCP-dependent load, attach, claim or readiness
wait. It arms exactly one absolute clock:

```text
deadline = submission_received_at + effective_wait_timeout
```

With no accepted executable intent, sixty seconds of preparation before Send
consumes none of that budget. Remaining queueing, negotiation, every tool page and readiness validation share the clock.
Concurrent waiters, phase transitions, ownership handoff, UI reconnect and
revalidation cannot reset or extend it. Already-ready sources introduce no
artificial delay. No selected MCP means no MCP wait or I/O. Later ordinary
messages on the same initialization do not acquire another initial wait. A cold
Conversation load after unload creates a new physical initialization, whose first
accepted submission needing preparation owns its budget; this adds no artificial
15-second delay per message. Model response timeouts, Tool execution deadlines
and protocol negotiation/fallback remain separate.

Existing durable Pending Inbox work or a safe `ContinueAdoptedTurn` is already an
accepted executable intent. Native load/headless entry captures a prospective
monotonic recovery receipt before metadata resolution or allocation claim. Before
source preparation, including selected managed Python, read-only existing
`RecoveryEvidence`/`RecoveryPlan` recognition determines whether that receipt
applies. Empty or completed history alone leaves the clock unarmed. Recognition
neither reconciles history nor moves the existing recovery/replay owner.

An earlier recovery receipt discovered after a later Send can only tighten the
same absolute clock. For a load at T0 and Send at T10, learning the accepted
recovery intent changes the provisional T25 deadline to T15; it never supplies
another budget or extends a wait. The active waiter observes that earlier
absolute deadline. Persisted wall-clock age is not a monotonic submission receipt.

Only the finite native Root/enabled-Workflow demand closure starts work. Merely
configuring a source or naming an inert child profile performs no initialization.
The existing four-source preparation bound and independent outcomes remain. A
fresh Conversation owns its physical connections; metadata observed in a previous
Conversation does not prove live readiness. Ready means successful negotiation,
complete paginated discovery, canonical registration validation and a stable
invalidation epoch. A valid empty catalog succeeds. Pending discovery cannot prove
that an exact selected name is absent; live-confirmed missing names and duplicate
identities retain ordinary validation.

An optional Root source's terminal failure/timeout is reported honestly while
native tools and healthy siblings remain usable. Required Workflow and frozen
child contracts remain strict. This policy is shared by Web, TUI and headless
composition, without depending on polling or attachment count. TUI retains early
asynchronous attachment and an editable surface. App Server records
`session/submissionIntent` before waiting for attachment; headless
`compose_and_submit` captures native intent before composition.

Later frozen-child realization retains its separate **60-second** supervised
startup-handshake limit, starting when the parent awaits `Ready`. It covers the
child's remaining composition, selected MCP negotiation, complete discovery and
strict validation; expiry rolls back the owned launch through physical settlement.
The Root/enabled-Workflow submission batch uses the configurable policy above.

## Initialization and retirement ownership

```mermaid
flowchart TD
    I[Native load or headless entry] --> F[Capture prospective recovery receipt before metadata or claim]
    F --> V[Read-only recovery evidence before source preparation]
    V --> O[One counted selected-batch owner]
    V -->|already accepted executable work| D
    O --> Q[Shared four-source preparation slots]
    Q --> L[Negotiation, all listing pages, validation]
    S[First exact-node submission] --> H[Synchronous native Control receipt]
    H --> W[Request-owned receipt and weak manager index]
    W --> D[Arm or tighten shared deadline to earliest accepted receipt]
    D --> L
    L --> R[Live terminal source results]
    R --> C[Validate required contracts and commit initial snapshot]
    C --> A[Native activation then first executable Attempt]
    A --> P[First provider request contains healthy selected tools]
    D -->|deadline expires| X[Fence pending success and cancel MCP source owners]
    X --> T[Retire owned requests, processes and generations]
    T --> E[Prove settlement before releasing occupied counts and permits]
    E --> R
```

Cancellation or expiry is terminal for that initialization attempt. A late
response cannot revive it as Ready. Cancellation initiates retirement; it does
not prove process exit or HTTP-request release. Returning from initialization can
include the existing physical-settlement latency; the readiness deadline does
not promise that the whole submission returns in exactly 15 seconds. Dropped caller/RPC futures likewise
do not prove cleanup. Existing settlement owners retain physical accounting,
occupied permits and bounded diagnostic evidence until their strongest honest
settlement boundary. Drain fences late activation and settles retained candidates
and generations as well as active preparation. A later explicit retry is a new
owned initialization, not revival of the expired one.

Conversation unload/drain cancellation is separate from an optional source's
startup timeout. A shared generic `Initialization` belongs to the flight,
resident and exactly bound accepted receipts. Its short control mutex protects
only `retirement_requested` and the prepared native control, installed before
activation. It never spans SQL, activation or native retirement.

```mermaid
flowchart TD
    P[Prepared native control published] --> A[Actual activation CAS with short signal grant]
    U[Unload or host drain] --> M[Mark shared Initialization retirement]
    M -->|native control absent| T[Cancel token before publisher can install]
    M -->|native control present| D[Native lifecycle and admission drain cut]
    D --> T
    A -->|retirement before CAS| Z[Zero provider requests]
    A -->|CAS first| R[Recovery admission remains native-owned]
    D -->|drain before first admission| Z
    R -->|request dispatch first| O[One already-owned provider request]
    Z --> S[Settle preparation and runtime owners]
    O --> S
```

With prepared native control, retirement closes the existing native
`PreparationRollback`/drain boundary before publishing the cancellation token,
even if activation already won. Both the pre-CAS and post-CAS/pre-admission cuts
therefore prevent provider dispatch. A request that won admission earlier remains
owned through ordinary native shutdown. The short CAS grant ends before recovery
SQL and Attempt admission; native retirement runs after releasing host, registry
and initialization-control locks. Every Host `begin_drain` recollects current
initialization owners, permanently fences new initialization before the first
inventory and returns only after issuing their native admission fence. A receipt
is bound to one exact non-retiring initialization; it cannot follow a failed
owner onto a retry or resurrect a later unloaded incarnation.

## Runtime readiness and next-Attempt admission

Successful supported retry/reconnect/catalog reconciliation is runtime state
under the adopted source authority. Finite pending facts are captured before
next-Attempt admission under the native coordinator. Publication uses a
nonblocking native lifecycle commit grant: Busy retains the result and defers the
existing admission, while the worker awaits the actual `commit_available`
frontier outside the coordinator lock. It does not park controls behind an
independent background ownership mutex, poll an advisory eligibility stream or
create another input. Newer eligible facts are recaptured before resuming that
admission, so an older pending candidate cannot consume a later catalog update.

```mermaid
flowchart LR
    R[Eligible live result] --> M[Coordinator capture and pure source rebase]
    N[Next-Attempt admission] --> M
    M --> G[Try native lifecycle commit grant]
    G -->|granted| C[Commit runtime snapshot]
    C --> A[Next Attempt captures new tools]
    G -->|Busy| Q[Retain fact and defer existing admission]
    Q --> W[Await commit_available outside coordinator]
    W --> M
    M -->|admission wins before an eligible fact| F[Freeze previous complete Attempt snapshot]
    F --> S[Whole Attempt settlement]
    S --> M
```

An active Attempt keeps its entire registry, executors and declarations through
all model steps. Detached executions and children likewise retain their frozen
owners; they do not own publication of future runtime facts. Idle publication
requires no inbound input, provider/auxiliary request, user retry or history
mutation. Tool changes report actual request-shape/cache impact. No-op results
produce no semantic publication or model request. Successful but unpublished
refresh generations remain owned by drain, including behind an active Attempt.

Eligibility uses a continuous per-source authorization token plus exact binding,
selection and physical owner. Changing X → Y → X cannot revive X's earlier
completion, even for an Unavailable source with no connection. Unrelated
Todo/context/model changes, a sibling's new binding and unchanged no-op commits
do not revoke another continuously authorized source. At publication, the pure
coordinator rebase retains an eligible fresh retry R, current adopted non-MCP
resources and newer sibling S facts without another handshake or listing. The
complete adopted base includes all five profile-composed Agent controls, outside
the ordinary selectable catalog even with no enabled Workflow. A source that has
itself advanced cannot be overwritten by an older capture.

Authored instructions, source definitions/selection, environment, model/context
and other pending intent remain separate. Publication cannot adopt them. Captured
pending intent is retained and its candidates revalidated against the current
baseline, including newer model selection. Rebase uses the currently adopted
Todo, context, environment and model rather than restoring their captured old
values. Source authorization changes supersede stale success and stale failure.

A failed explicit refresh retains the committed last-good snapshot and a
source-scoped, chronological diagnostic. An older queued success, unrelated
sibling success or context-only adoption cannot clear a newer explicit failure.
A genuinely newer successful explicit whole-batch refresh clears it. Failure
under still-current runtime source authority remains a public Reconcile retry
reason even if an older success has restored Ready and the committed epoch. It
creates no endless automatic retry scheduler; ordinary authored adoption and
explicit retry retain their existing separate owners.

The current connection's validated catalog snapshot and discovery coalescing are
retained. Tool execution still checks the frozen exact name, description and full
schema against the live generation. Validation uses discovery's exact retained
transport, epoch and tools; losing that transport cannot trigger a second
connection establishment within the same invocation. Invalidation during
discovery or between validation and enqueue must win before the external-effect
frontier. No ambiguous
dispatched effect is replayed. The rmcp response cache remains disabled on every
transport generation, including reconnects; failed refresh never becomes stale
successful discovery. MRTR, Tasks, progress routing, generation leases and
terminal uniqueness/terminal-last keep their existing owners.

## Regression map

The following map identifies deterministic regression coverage in source,
including the superseding owner-review corrections. It is
not a claim that an earlier revision's green run verifies this revision. Final
execution results must be recorded against the final source/head below.

The startup owner cases live in [coordinator/startup.rs](../../src/capabilities/coordinator/startup.rs)
and [startup/http_tests.rs](../../src/capabilities/coordinator/startup/http_tests.rs).
Native receipt, recovery and publication cases live in
[mcp_readiness.rs](../../tests/scripted/app_server/configuration/mcp_readiness.rs);
headless cases use [composition/tests.rs](../../src/local_runtime/composition/tests.rs).

| Contract | Current regression |
| --- | --- |
| Session/Workflows/History navigation exposes cold B's exact explicit Send while A retains its Attempt, uploads and pending receipt ownership | Nine origin/settlement cases plus Host refusal in [cold-session-navigation.test.tsx](../../web-console/test/cold-session-navigation.test.tsx); editable cold Return in [history-draft.test.tsx](../../web-console/test/history-draft.test.tsx) |
| A real warm-Session or Workflows selection reaches B's intent while B's stdio listing remains held; zero provider/turn/B-upload before live readiness, then one exact-schema request | Two cases in [mcp-cold-navigation.spec.ts](../../web-console/test/e2e/mcp-cold-navigation.spec.ts) |
| Confirmed TUI Session disconnect → replacement handshake → cold Attach permits a new explicit Send; unknown old input is never replayed | Seven `confirmed cold reconnect accepts a new Send before attachment` outcomes plus retained-selector refusal in [startup.test.ts](../../tui/test/startup.test.ts) |
| Delivery cancellation reaches the remaining control position among eighteen non-Attachment owners, retains the physical read permit and answers unrelated requests once | `delivery_cancellation_capacity_scenario` in [protocol/delivery.rs](../../tests/scripted/app_server/protocol/delivery.rs), exercised by [app_server_file_read.rs](../../tests/boundary/app_server_file_read.rs) |
| Catalog observer residency is counted before activation and its deferred polling cannot compete with post-Loaded semantic admission | `catalog_observer_is_registered_before_activation_and_never_competes_after_load` in [compaction_ownership.rs](../../tests/scripted/app_server/compaction_ownership.rs) |
| An attachment waiting 25 or 61 seconds before Send survives ten more seconds of native readiness; real loss remains uncertain exactly once | `attachment remains pending for %i ms before first Send and ten seconds of native readiness wait`, `real attachment response loss remains one uncertain mutation after an unbounded initialization wait` in [request-lifetime.test.ts](../../web-console/test/request-lifetime.test.ts) |
| New identity creation, fresh Host proof, attachment and first input remain reachable while six cold peers wait | `first-submit create and attachment remain reachable with six cold peers; root replacement=%s` in [workspace-host-admission.test.ts](../../web-console/test/workspace-host-admission.test.ts); both real-browser destinations below |
| Same-authority transport reconnect accepts Send while cold Session A restores; Session B and navigation/authority fences remain independent | Four cases in [reconnect-startup.test.ts](../../web-console/test/reconnect-startup.test.ts); `same-authority reconnect accepts first Send while its idle-evicted Session prepares MCP` in [mcp-startup.spec.ts](../../web-console/test/e2e/mcp-startup.spec.ts) |
| Startup cannot reacquire a transport inside cancellable listing; invalidation, dropped caller and unproven close retain the original physical ownership | Four real-stdio cases in [acquired_catalog.rs](../../src/capabilities/coordinator/tests/parallel/acquired_catalog.rs) |
| Two acquired-transport catalog waiters share one complete live discovery | `acquired_catalog_waiters_share_one_complete_live_discovery` in [catalog_tests.rs](../../src/tools/mcp/connection/catalog_tests.rs) |
| Pre-submission time consumes no budget; readiness ten seconds after receipt reaches the first request | `preparation_time_does_not_consume_first_submission_wait`, `first_submission_joins_unarmed_early_preparation_with_one_native_budget` |
| No selected MCP takes no clock time, preparation slot or physical initialization | `no_selected_mcp_needs_neither_a_budget_nor_a_preparation_slot` |
| A completed live preparation adds no wait when the first submission arms its budget | `completed_live_preparation_needs_no_wait_when_submission_arms_budget` |
| Public headless submission captures time before composition and emits no early provider request | `headless_first_submission_waits_ten_seconds_for_exact_selected_tools`, `first_request_waits_for_complete_selected_mcp_discovery` |
| FIFO receipt ownership survives an unpolled first RPC and a later waiter | `first_unpolled_submission_receipt_keeps_its_absolute_deadline` |
| Pending Inbox and safe adopted-turn recovery use the earlier native load receipt, even if recognized after Send | `durable_recovery_receipt_precedes_later_send_and_bounds_initial_mcp`, `earlier_captured_recovery_receipt_tightens_a_running_wait_without_extension` |
| Exact-node receipt precedes a blocked catalog lookup; another node cannot arm that source | `accepted_exact_node_clock_precedes_blocked_catalog_lookup`, `submission_intent_requires_an_exact_node` |
| Cold attachment overtaking receipt lookup consumes the accepted clock before starting MCP | `cold_attach_consumes_an_accepted_receipt_before_starting_mcp` |
| Queued work, stale revalidation and handoff retain the absolute clock | `queue_and_waiter_handoff_cannot_restart_the_first_submission_clock`, `configured_source_queue_expires_without_starting_physical_work`, `stale_initial_capture_retry_does_not_restart_the_first_submission_clock`, `submission_clock_survives_unload_handoff_and_competing_attach_claims` |
| Expiry fences late success and retains physical ownership/permits through settlement | `expired_initialization_retires_a_late_process_before_returning_unavailable`, `dropped_startup_waiter_keeps_process_counted_until_settled`, `first_unpolled_submission_receipt_keeps_its_absolute_deadline` |
| One absolute deadline covers real HTTP negotiation and every listing page while healthy siblings stay usable | `submission_deadline_cancels_held_live_negotiation`, `submission_deadline_covers_complete_live_catalog_pagination` |
| Eight selected sources share one deadline, including four that never acquire a slot | `submission_deadline_bounds_eight_sources_including_unstarted_queue` |
| Loading-owner cancellation settles a real unarmed paginated HTTP request | `loading_owner_cancels_unarmed_paginated_preparation_and_awaits_settlement` |
| Source failures disable affected Workflows without blocking the Root; unselected sources stay inert | `source_failure_is_isolated_including_workflow_demand`, `one_mcp_server_failure_never_suppresses_a_successful_one`, `selected_root_waits_for_live_catalog_before_publication` |
| Shared preparation concurrency stays bounded across candidates | `mcp_handshakes_overlap_with_a_bound_of_four_and_undemanded_sources_stay_inert`, `simultaneous_candidates_share_the_coordinators_source_preparation_bound` |
| Independent connections require their own live catalog; concurrent discovery coalesces | `independent_connection_first_use_waits_for_its_own_live_schema`, `replacement_transport_revalidates_schema_and_coalesces_concurrent_fetches` |
| Admission winning first freezes all later steps while runtime recovery retains pending authored intent | `live_schema_recovery_preserves_whole_attempt_and_pending_authored_intent` |
| Publication winning first commits while idle without user input or history changes | `idle_runtime_catalog_publishes_before_the_next_attempt_without_input` |
| Background ownership cannot park runtime publication; a Busy native grant retains facts and controls remain responsive | `live_catalog_publication_never_parks_on_background_ownership`, `live_catalog_busy_frontier_defers_existing_admission_without_parking_controls` |
| Whole-Attempt shutdown retires successful unpublished refresh owners | `shutdown_retires_successful_refresh_queued_behind_an_active_attempt` |
| Source adoption supersedes both delayed successful and failed refresh completion | `superseded_refresh_completion_cannot_publish_into_authored_source_binding` |
| Older queued success and unrelated sibling success preserve a newer explicit failure until a fresh explicit success | `pending_success_publishes_without_erasing_newer_explicit_refresh_failure`, `sibling_live_catalog_success_preserves_failed_source_refresh_diagnostic` |
| Pure runtime rebase retains recovered R, newly adopted Todo and replaced sibling S | `completed_recovery_rebases_over_todo_adoption_and_sibling_replacement` |
| Per-source continuous authority rejects X→Y→X while unrelated authored/no-op commits preserve valid authority | `unavailable_source_binding_aba_never_revives_a_refresh_authority`, `unrelated_authored_noop_preserves_runtime_refresh_authority`, `runtime_noop_commit_retains_refresh_authority_without_publication` in [coordinator.rs](../../src/capabilities/coordinator.rs) |
| Unchanged runtime catalogs consume their observation without semantic publication | `unchanged_live_catalog_consumes_epoch_without_semantic_publication` |
| Failed explicit recovery retains last good without automatic retry | `failed_explicit_runtime_refresh_retains_last_good_without_automatic_retry`, `failed_refresh_preserves_a_ready_empty_catalog_and_its_owner` |
| Profile-composed Agent controls survive unchanged and changed catalogs with no enabled Workflow | `unchanged_catalog_keeps_named_agent_controls_without_a_workflow`, `active_attempt_keeps_agent_controls_and_next_attempt_gets_live_schema` in [profile_controls.rs](../../tests/scripted/app_server/configuration/mcp_readiness/profile_controls.rs) |
| Transport loss after discovery cannot reconnect again within the same invocation | `transport_lost_after_discovery_waits_for_the_next_invocation_to_reconnect` in [catalog_tests.rs](../../src/tools/mcp/connection/catalog_tests.rs) |
| Full schema and epoch checks refuse stale external effects | `same_name_description_changed_schema_never_dispatches_frozen_tool`, `invalidation_during_listing_rejects_capture_and_sdk_ttl_never_hides_failure`, `invalidation_after_validation_before_enqueue_refuses_tools_call`, `live_startup_catalog_cannot_commit_after_invalidation` |
| Unload and manager drain cancel unarmed loading and retire bound receipt provenance | `unload_and_drain_cancel_unarmed_loading_and_retire_bound_receipts`, `unload_cancels_loading_then_reload_waits_for_unload` |
| A failed receipt cannot follow a retry and resurrect an unloaded initialization | `failed_initialization_receipt_cannot_follow_retry_and_resurrect_after_unload` |
| Host drain fences cold and Loading receipts before its first inventory | `host_drain_fences_accepted_cold_and_loading_submission_receipts` |
| Native drain fences both pre-CAS and post-CAS/pre-admission cuts; already-dispatched recovery remains owned | `host_drain_and_native_activation_have_both_initialization_winners` in [load.rs](../../tests/scripted/app_server/load.rs) |
| Real stdio cancellation proves peer settlement | `cancelled_mcp_composition_settles_the_held_peer` |
| Protocol failure and bounded diagnostics retain native tools | `no_shared_mcp_revision_is_unavailable_not_fatal`, `an_oversized_mcp_diagnostic_is_bounded_before_authoritative_state` |
| Default, User/Workspace complete-object replacement and provenance | `mcp_startup_policy_defaults_replaces_and_preserves_provenance` |
| Authoring/redacted round trips preserve the policy; invalid values and deadline overflow are refused | `mcp_startup_policy_round_trips_through_authored_and_redacted_documents`, `mcp_startup_policy_rejects_nonpositive_or_noninteger_values`, `mcp_startup_policy_checks_the_absolute_clock_range` |
| TUI resolves exact-node metadata before intent/Attach and preserves editable early startup | `cold TUI navigation resolves one exact node before attachment and first submission intent`; `startup accepts input before attachment and handles ${outcome} without replay` cases (ready, withdraw, disconnect, rejection and intent-rejection) in [startup.test.ts](../../tui/test/startup.test.ts) |
| Actual TUI/native first request contains the exact tools | `early TUI startup waits for live MCP discovery before its first provider request` in [integration.test.ts](../../tui/test/integration.test.ts) |
| Fresh bounded metadata reaches control intent before six cold attachments settle, for known and unknown nodes | `bounded metadata admission for a %s node reaches intent while six attachment RPCs occupy every ordinary slot` (known/unknown) in [workspace-host-admission.test.ts](../../web-console/test/workspace-host-admission.test.ts) |
| Six held attachments cannot bypass fresh root or Host-authority refusal | `with six held attachments, bounded metadata admission still refuses a root %s at final Host validation` (deleted/symlink); `with six held attachments, Host authority replacement retires final submission-intent admission` in [workspace-host-admission.test.ts](../../web-console/test/workspace-host-admission.test.ts) |
| Web intent uses fresh Workspace authorization before both create-ACK completion and final dispatch | `Workspace directory revocation while create ACK is held prevents native submission intent and attachment`; `%s Session submission intent rechecks Host authorization in its reserved dispatch slot` (new/existing) in [workspace-host-admission.test.ts](../../web-console/test/workspace-host-admission.test.ts) |
| A real browser refuses a replaced root even with valid MCP behind its symlink; no runtime or provider starts | `Workspace directory replacement before create ACK sends no submission intent and starts no MCP runtime` in [mcp-startup.spec.ts](../../web-console/test/e2e/mcp-startup.spec.ts) |
| Native metadata bypasses saturated ordinary/observation lanes and retains exact response-disposition ownership | `metadata_reads_bypass_full_ordinary_and_observation_lanes_without_borrowing_control` in [protocol/admission.rs](../../tests/scripted/app_server/protocol/admission.rs) |
| Web metadata queueing preserves two positions and independent controls | `two metadata requests bypass full ordinary capacity and release only their own response slots` in [request-lifetime.test.ts](../../web-console/test/request-lifetime.test.ts) |
| Six real cold MCP attachments cannot prevent the selected submission from arming its own configured deadline | `first Send to an existing Conversation reaches Native through six cold attachment waits` and `first Send to a new Conversation reaches Native through six cold attachment waits` in [mcp-startup.spec.ts](../../web-console/test/e2e/mcp-startup.spec.ts) |
| Web first Send orders Create → Intent → Attach, with no pre-submission initialization | `first Send records native intent after creation and before any attachment wait` in [new-conversation.test.tsx](../../web-console/test/new-conversation.test.tsx); `Web first Send waits for live MCP discovery and the first provider request has the exact tools` in [mcp-startup.spec.ts](../../web-console/test/e2e/mcp-startup.spec.ts) |

These tests assert concrete cuts and counts. The early-preparation test advances
60 seconds before intent and ten seconds afterward with zero provider requests,
then records exactly one provider request with the discovered schema. The public
headless case likewise holds dispatch at zero for ten controlled seconds, then
requires one request containing exactly native Read plus the selected MCP tool,
and one `tools/list`. The unpolled-receipt case reaches the original 15-second
deadline, reports Unavailable and refuses semantic revision changes after the
late server answer; provider requests remain zero.

The no-selected-MCP test holds all four slots, leaves the clock unarmed and
requires zero elapsed controlled time and zero physical preparations. The
completed-preparation test finishes one live initialization before submission,
advances 60 controlled seconds, arms the submission budget and commits that same
candidate with zero added controlled time or I/O: one handshake, one listing,
one initialization, and zero pending retirements after explicit physical settlement. The real HTTP
deadline cases retain one healthy sibling tool: its peer receives one handshake and one listing; the held peer gets
one handshake and either no listing during held negotiation or two listing pages
during held pagination. Releasing the obsolete response cannot add a Ready
notification. Unarmed owner cancellation during page two requires one handshake,
two pages, zero Ready notifications and all four permits returned after settlement.
The eight-source case uses a controlled three-second deadline: exactly four negotiations start,
the other four never acquire physical ownership, no listing starts, all eight
outcomes become Unavailable, and all four permits return after settlement. A
later waiter cannot extend the clock, and late responses produce zero Ready
notifications or committed MCP tools.

The queued-source test holds all four permits and requires zero physical MCP
preparations at expiry. The late-physical-owner test requires three free permits
while one expired owner is still held, then four only after settlement, with zero
Ready notifications and no pending retirements. Cold attachment records exactly
one listing, zero provider requests and no retained receipt after registration.
Unload/drain cases retain zero provider requests and no resident runtime after a
late response; Host drain also prevents a cold preaccepted metadata job from
starting composition between inventories. The native activation-winner test seeds
one durably accepted inbound: retirement before the actual lifecycle CAS and
retirement after CAS but before first admission both require zero provider
requests. If recovery dispatch wins first, ordinary drain settles exactly one
request without starting a second. The recovery-budget regression covers Pending
Inbox and already-adopted safe continuation: T0 load receipt tightens a later T10
Send's provisional T25 deadline to T15, preserves the healthy sibling in exactly
one provider request, and refuses publication after the late source completes.
The failed-owner receipt test requires exactly two compositions/listings for
failed A and successful retry B, zero provider requests, and no third incarnation
after B unloads. The no-op catalog case records two
listings and one explicit successful Tool call, while capability/resource/binding
revisions, publication count and canonical history stay unchanged and provider
requests stay zero. TUI and browser acceptance require one first provider request
with the exact full schema and one peer listing.

New publication regressions hold background ownership or the actual lifecycle
commit frontier while catalog schemas progress string → integer → number. The
Busy-frontier case asserts three listings, zero tools/call effects and exactly one
next provider request with the newest number schema; native control reads finish
while the frontier remains held. Drain of a successful pending refresh behind an
active Attempt requires two listings, one existing provider request, zero pending
retirements and no resource revision publication. Source-binding supersession
covers success and failure with zero provider requests and no stale diagnostic.
Chronology tests retain explicit failure across older/sibling success and clear it
only on a newer explicit refresh. The R/Todo/S rebase case uses three listings per
source, starts no provider before publication and then sends exactly one request
containing recovered R, Todo and S's integer schema without rediscovery. These are
assertions exercised by the superseded 64e9 native invocation recorded below;
that run does not verify the subsequent owner-review corrections.

The new Agent-control cases assert all five controls in the registry and actual
provider requests, excluded from the selectable catalog with no Workflow. An
unchanged observation produces zero publication/provider requests; explicit
recovery retains the same inventory with three listings and one prior Tool call.
The held two-step Attempt keeps its original schema in both requests; the next
request carries the new schema, with two listings and zero stale `tools/call`.
The transport-loss case holds validation after one handshake/list, closes that
transport and requires failure with zero Tool calls and no second handshake. A
later invocation makes the second handshake/list and exactly one Tool call;
request ownership settles to zero.

New Web admission cases remove a real root after create acknowledgement is held,
or replace it between initial authorization and the reserved dispatch slot for
both new and existing Sessions. They require zero intent/attach/turn requests.
The browser negative case preserves valid MCP behind a changed canonical path
and additionally requires zero loading/loaded runtimes, listings and provider
requests. The browser positive case still requires exactly one first provider
request, one listing and the complete schema. These are regression assertions;
their execution status is recorded against the corrected source in the PR
validation record, not inferred from the earlier receipts below.

The saturation cases reach six actual held attachment RPCs after native settings
and Host admission for Sessions A–F. Without releasing any response, a fresh
settings read and one exact-node submission intent dispatch; an unknown node also
requires one fresh `session/read`. The selected receipt names the exact Session
and node, and loaded runtimes remain zero at that cut. Separate barriers replace
or delete the real root, or replace the real Host authority during final
validation: all refuse intent and `turn/start` while those six attachment
RPCs remain held, with no uncertain mutation. No sleep establishes these orders.

The real browser saturation cases restore six Conversations and hold all six
live listing requests without a submission. First Send to an existing target
reaches Native with its exact Session/node while all Attach replies remain held.
Without releasing discovery, that Conversation's configured one-second native
deadline permits exactly one provider request with no MCP tools; exactly one
Attach replies and the other five Conversations remain unarmed. A second case
creates a new Session and dispatches its submission intent and seventh attachment
without releasing any original peer. Releasing only the new peer permits exactly
one provider request containing its complete selected schema, while all six
siblings stay held. The same-authority reconnect case first confirms an attachment, then waits for
actual Native idle eviction before reconnecting. Its new attachment and discovery
remain gated while intent is accepted. It records exactly two live discoveries
(one per incarnation), makes zero provider requests before readiness and one
afterward, and requires the same Conversation with a new incarnation and claim. Native/client lane tests assert all
50 positions, refusal of a 33rd attachment, retained response-disposition ownership
and both reserved controls. Focused browser acceptance is separate from the
complete browser suite.

Controlled time, channels and explicit barriers establish ordering. Outer
watchdogs only bound deadlock diagnostics. Real process/HTTP tests establish
actual physical settlement rather than treating dropped futures as proof. This
source map must be paired with execution results for the corrected source; its
definitions alone are not a verification verdict.

## Reproducible measurement workload

The ignored fixture in [revision 2c562944d](https://github.com/Caismis/rustX/tree/2c562944d49c0bd7a35b59200fbd000b96883b72) is
`capabilities::coordinator::startup_performance_tests::model::bounded_live_startup_timing`:

```sh
RUSTX_STARTUP_TIMING_JSON=/absolute/path/current.json \
  cargo test --lib --all-features \
  capabilities::coordinator::startup_performance_tests::model::bounded_live_startup_timing \
  -- --ignored --exact --nocapture
```

It measures 0/1/4/8 selected sources for fast, slow and failed live discovery,
both fresh and fresh after a separate earlier Conversation observed equivalent
metadata. Fast handshake/list phases are 10 ms each; slow/failed phases are
1,500 ms each. Sources run on real loopback HTTP; no MCP server process is spawned
by this workload. The four-source bound applies, so eight slow sources need two
waves. The native measurement begins with immediate submission intent and the
configured initial budget, rather than charging pre-submission time.

SDK handler factory invocations are counted separately from physical transports;
one handler instance is not one connection. Exact negotiation/list counts prove
one live initialization per selected source.

A baseline preparation rejection is recorded as a failure with null request and
capability-publication times and zero model requests. The adapter never converts
that failure into success. Current optional-Root failure rows must reach one
actual request with their honest Unavailable states.

Each successful row records the actual first provider request and exact full Tool
definitions, capability readiness/terminal completion, startup settlement, first
affected Tool dispatch/completion, protocol/HTTP counts and SDK handler instances and peak
concurrency. The single scripted provider response has no external provider
latency. The first affected Tool is invoked through the native executor after
that model Attempt settles; it is explicitly a post-Attempt measurement, not a
claim that the scripted model called the Tool. Failed sources contribute no tools.

Compare the same workload against archived main
`00978bbe3072b211efe835950f7f99666e1cc02d` using
[adapt-baseline.py at that revision](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/adapt-baseline.py). The adapter changes only the absent initial
preparation API seam and test module hook, records copied/installed hashes, and
does not change baseline production semantics. Both revisions must use the same
fixture bytes, toolchain, environment and timing boundary.

Measured baseline: `00978bbe3072b211efe835950f7f99666e1cc02d` (preserved; not rerun in this round).
Current measured Native/test inputs are `069885bc61fc6425a4ec0cf84d0cd88cb1ddec512c60a2df5fa09c0739e17333` across1013 files. The two performance fixtures and baseline API seam are unchanged. This fresh24-row final-source execution took51.927s.
The current5-file delta from `7e1997cb` is `190809225e7a819cee516b898225c416e19c15baceb6db1654130746ba4dbd0d`. The cumulative source/test delta since `31d2394f` is `8b3025fbcdf8bd9a01c073bbbf07c9e94bd80daf2bb170f5a8cea492349fb33a` across20 files; since `0b7196c8` it is `dd4de753f0a25a76fbc4ce71917375306a2f7c8a5ced8de80ab201b84f0bd2ea` across25. The new measurement manifest records all5 current inputs and the three Native replacements against the preceding inventory. All67 previously committed evidence files, including review16 measurements and manifest, remain unchanged.

- [Current Native069885 measurements](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review17-current.json)
- [Current fixture/environment/source manifest](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review17-manifest.json)
- [Independent public-retry/input-owner review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview17.md)
- [Historical Nativea25e40 measurements](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review16-current.json)
- [Historical a25e40 fixture/environment/source manifest](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review16-manifest.json)
- [Independent earlier protocol-retirement/input-owner review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview16.md)
- [Historical Native1ea25 measurements](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review15-current.json)
- [Historical1ea25 fixture/environment/source manifest](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review15-manifest.json)
- [Independent earlier metadata/diagnostic owner review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview15.md)
- [Historical Native ea1c70 measurements](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review8-current.json)
- [Historical ea1c70 fixture/environment manifest](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review8-manifest.json)
- [Independent earlier catalog-recovery review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview8.md)
- [Historical Native ac3d1c measurements, recorded in review5](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review5-current.json)
- [Measurement fixture/environment and original review5 source identity](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review5-manifest.json)
- [Independent production navigation-owner review (review6)](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview6.md)
- [Historical sole Chat-fixture source review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview7.md)
- [Historical review5 source review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview5.md)
- [Historical metadata-input/diagnostic checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review15.json)
- [Historical Lifecycle recovery/logical-draft checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review14.json)
- [Independent Lifecycle recovery/logical-draft review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview14.md)
- [Historical reconnect publication/input-intent checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review13.json)
- [Independent preceding reconnect publication/input-intent review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview13.md)
- [Historical structured reconnect-input checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review12.json)
- [Independent structured reconnect-input review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview12.md)
- [Historical acceptance-probe owner checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review11.json)
- [Independent acceptance-probe review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview11.md)
- [Historical TUI draft-ownership checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review10.json)
- [Independent TUI draft-ownership review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview10.md)
- [Historical reading-range checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review9.json)
- [Independent current reading-range fixture review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview9.md)
- [Historical catalog-recovery checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review8.json)
- [Historical review7 verification checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review7.json)
- [Historical review6 verification checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review6.json)
- [Historical review5 verification checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review5.json)
- [Baseline raw measurements](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-baseline.json)
- [Baseline adapter and installed-source hashes](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-baseline-adapter.json)

The immutable [review4 measurements](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review4-current.json),
[manifest](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review4-manifest.json),
[review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview4.md) and
[checkpoint](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review4.json) describe preceding `d2a5aff5`.
Review3's [measurements](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review3-current.json),
[manifest](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review3-manifest.json),
[review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review3-independent-review.md) and
[validation](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review3.json) describe `5a86a563`.
All older review2/64e9 receipts likewise remain historical and verify neither
these client entry paths nor the native observer ownership correction.

## Current submission-admission startup matrix

Milliseconds; each cell is fresh / fresh after a separate earlier Conversation.
Single samples, not percentiles or latency thresholds. Both orders own fresh
physical connections.

| Workload | Sources | Baseline first request | Current first request | Current terminal capability readiness | Current affected Tool dispatch | First-request change |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| fast | 0 | 55.9 / 35.7 | 56.7 / 31.0 | 1.4 / 0.3 | — / — | 0.8 / -4.6 |
| fast | 1 | 117.4 / 91.7 | 118.8 / 93.9 | 86.0 / 49.7 | 136.1 / 111.2 | 1.5 / 2.3 |
| fast | 4 | 95.3 / 85.3 | 91.0 / 94.7 | 49.9 / 51.0 | 109.0 / 112.4 | -4.4 / 9.4 |
| fast | 8 | 138.5 / 139.4 | 144.7 / 141.8 | 102.0 / 100.6 | 162.4 / 159.5 | 6.2 / 2.3 |
| slow | 0 | 32.6 / 31.1 | 31.1 / 30.7 | 0.3 / 0.3 | — / — | -1.5 / -0.4 |
| slow | 1 | 3076.4 / 3082.4 | 3070.1 / 3066.8 | 3033.1 / 3032.8 | 3087.6 / 3084.9 | -6.3 / -15.6 |
| slow | 4 | 3076.9 / 3082.6 | 3078.3 / 3069.1 | 3034.2 / 3033.5 | 3099.6 / 3087.4 | 1.4 / -13.5 |
| slow | 8 | 6110.7 / 6117.8 | 6122.3 / 6120.6 | 6067.5 / 6069.5 | 6140.8 / 6138.5 | 11.6 / 2.8 |
| failed | 0 | 32.1 / 33.7 | 34.5 / 32.1 | 0.3 / 0.3 | — / — | 2.5 / -1.6 |
| failed | 1 | Rejected / Rejected (0 requests) | 3074.0 / 3078.1 | 3033.6 / 3033.6 | — / — | n/a / n/a |
| failed | 4 | Rejected / Rejected (0 requests) | 3075.3 / 3071.8 | 3031.9 / 3029.5 | — / — | n/a / n/a |
| failed | 8 | Rejected / Rejected (0 requests) | 6110.3 / 6111.0 | 6066.9 / 6065.5 | — / — | n/a / n/a |

For failed workloads, terminal capability readiness means the explicit
Unavailable outcome has settled; it does not claim successful source readiness.

| Workload | Sources | Provider requests | Handshakes | Listings | tools/call | HTTP requests (fresh / repeated) | Handler instances (fresh / repeated) | Peak phases (fresh / repeated) | Server processes | Active phases after shutdown |
| --- | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: | ---: | ---: |
| fast | 0 | 1 / 1 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| fast | 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | POST=3 / POST=3 | 4 / 4 | 1 / 1 | 0 / 0 | 0 / 0 |
| fast | 4 | 1 / 1 | 4 / 4 | 4 / 4 | 1 / 1 | POST=9 / POST=9 | 10 / 10 | 4 / 4 | 0 / 0 | 0 / 0 |
| fast | 8 | 1 / 1 | 8 / 8 | 8 / 8 | 1 / 1 | POST=17 / POST=17 | 18 / 18 | 4 / 4 | 0 / 0 | 0 / 0 |
| slow | 0 | 1 / 1 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| slow | 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | POST=3 / POST=3 | 4 / 4 | 1 / 1 | 0 / 0 | 0 / 0 |
| slow | 4 | 1 / 1 | 4 / 4 | 4 / 4 | 1 / 1 | POST=9 / POST=9 | 10 / 10 | 4 / 4 | 0 / 0 | 0 / 0 |
| slow | 8 | 1 / 1 | 8 / 8 | 8 / 8 | 1 / 1 | POST=17 / POST=17 | 18 / 18 | 4 / 4 | 0 / 0 | 0 / 0 |
| failed | 0 | 1 / 1 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |
| failed | 1 | 1 / 1 | 1 / 1 | 1 / 1 | 0 / 0 | POST=2 / POST=2 | 2 / 2 | 1 / 1 | 0 / 0 | 0 / 0 |
| failed | 4 | 1 / 1 | 4 / 4 | 4 / 4 | 0 / 0 | POST=8 / POST=8 | 8 / 8 | 4 / 4 | 0 / 0 | 0 / 0 |
| failed | 8 | 1 / 1 | 8 / 8 | 8 / 8 | 0 / 0 | POST=16 / POST=16 | 16 / 16 | 4 / 4 | 0 / 0 | 0 / 0 |

The clock starts before native source preparation and includes candidate commit, runtime construction, activation, admission, context assembly and actual ModelAdapter::stream entry. Authored configuration, loopback server startup and Tool storage setup are outside the clock. Fast negotiation/list phases each delay10ms; slow/failed phases each delay1500ms. These delays define a workload and do not prove races. First affected Tool dispatch is an explicit call after the measured model Attempt settles, not a model-generated tool step. Handler-instance counts are SDK factory invocations, not physical connections or MCP sessions.

Historical cached/grace results, including the former42ms warm result, are superseded and not measurements of this design. This PR prioritizes live first-request Tool completeness. Issue #504 separately owns overlapping native preparation with user composition.

Fresh samples versus the preserved baseline include **-6.3ms
for one slow source**, **+0.8ms for no sources in the fast profile**,
**+6.2ms for eight fast sources**, and **+11.6ms for eight slow sources**.
Baseline was not re-executed in this public-retry/input-owner round.
Single shared-host samples do not establish statistically significant overhead
or improvement. Repeated Conversations still own fresh physical connections.
Failed baseline rows have no request-latency denominator: baseline rejects
preparation with zero provider requests; current optional failures settle and
then make exactly one request.

Compared with the superseded one-second/cached-advertisement contract, the
intentional regression is waiting for complete live selected tools: the eight
slow-source first request is about6.1seconds in this workload. The historical
42ms result belongs to its historical SHA and a different workload; it is not a
current result or a comparable denominator. #504 may overlap this work with user
composition time later.

## Current verification checkpoint

[Review17](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review17.json) binds the capture-order and public
Reconcile recovery corrections. Its [independent review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview17.md)
authored none of the changes and separately executed TUI201/0/typecheck and all96
public configuration owner cases, including23 MCP readiness cases. The final5
source/test inputs have digest
`190809225e7a819cee516b898225c416e19c15baceb6db1654130746ba4dbd0d`;
the independently enumerated1013-file Native closure is
`069885bc61fc6425a4ec0cf84d0cd88cb1ddec512c60a2df5fa09c0739e17333`.
All67 previously committed evidence files at7e1997cb remain byte-identical.

The immutable checkpoint records actual focused, lint/build, mandatory-emulator
and fresh24-row measurement results at its recording cut. Full final-source
local Native/client/browser checks and exact final head/base/test-merge FULL CI,
macOS and Merge verification are tracked in
[PR#503](https://github.com/Caismis/rustX/pull/503). Pending checks are not green.
Earlier heads' successful checks do not validate this follow-up. The previous
7e1997cb local Native run passed5479/0/16ignored; full TUI passed1293/0/1skip
and Web3305/0/4skips. Its local browser command was gracefully interrupted with
exit130 after27 reported checks because these new findings superseded the run;
all owned fixtures settled. Those partial checks are not a browser pass.

## Historical review16 verification checkpoint

[Review16](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review16.json) binds the four partial-observation,
raw-draft and protocol-shutdown corrections plus the retained-result fixture's
owner synchronization. Its [independent review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview16.md)
authored none of these changes and separately executed Web126/0, TUI192/0 and
typecheck, Auxiliary10/0, catalog19/0 and framing9/0. The final14 source/test
inputs have digest `aaa57d4b1f7312e9304837d091193f5250233bb1d075235a2ba1031bf9256799`;
the independently rehashed1013-file Native closure is
`a25e40e7636f406209fd5ef14f33218d3027bef8856d193f482169916902db3c`.
All63 evidence files previously committed at ec76eaf2 remain byte-identical.

The immutable checkpoint records actual focused, formatting, Clippy, all-binary
build, mandatory-emulator and fresh24-row measurement results at its recording
cut. Full local Native/client/browser checks and the exact final head/base/merge
FULL CI, macOS and Merge verification verdict are tracked in
[PR#503](https://github.com/Caismis/rustX/pull/503). Checks pending at the cut are
not successes; no earlier head's result validates these later bytes.

CI1541 on ec76eaf2 genuinely failed Linux contracts at Auxiliary retained-result
capacity. Its Busy subtype was not recorded. The new deterministic proof and
owner barriers do not retroactively classify that gate as a pass. The same
ec76 source's local browser run later completed417/0/0skip/0retry; this also does
not verify the new Web correction. All historical cuts below retain their scope.

## Historical review15 verification checkpoint

[Review15](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review15.json) records target-draft ownership before
TUI metadata resolution and source-credential sanitization before MCP diagnostic
preview bounds. Its [independent review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview15.md) is separate
from implementation and test authorship. The final eight source/test inputs have
digest `3e4002cbc330829ba404e481cb078558ab30e05b17356b319bc0a527de267690`;
the 1013-file Native closure is `1ea25f55fe1012ad6f26e2bd1e718c427ef82c193659e279d29c6daedbc797ff`.

Actual App input/selector tests cover typing and paste while metadata or Attach
is held, complete prior drafts with confirmed uploads, refusal/reselection,
retired Conversation identity and stale metadata. Independent focused execution
passes179 TUI cases. Complete local TUI passes1280/0/1 platform skip and
Web/Host passes3300/0/4 platform skips. The initial shared-binary TUI run
failed1277/3/1 and remains failed; the complete rerun uses the supported
`RUSTX_BINARY` override with hash-verified copies of all three sibling products
to avoid concurrent Cargo relinking. Two real stdio validation cases cover short and long
credentials after healthy discovery: each establishes one transport generation, performs one listing,
zero tools/call effects and proves supervisor retirement before its diagnostic
assertions. Independent catalog19/0 and framing9/0 pass on the final inputs.

The immutable checkpoint preserves the red reproductions, the intermediate
Clippy failure and earlier measurement, and every full check's actual state at
its recording cut. Full local Native/client/browser checks and the actual final
head/base/merge FULL CI verdict are tracked in
[PR#503](https://github.com/Caismis/rustX/pull/503). Pending checks never count as
green; an earlier head's green run never validates later bytes. Startup receipt,
absolute deadline, safe publication and #504 scope remain as documented above.

## Historical review14 verification checkpoint

[Review14](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review14.json) records the Lifecycle-only Web
recovery and logical-draft provenance correction. Its [independent review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview14.md)
is separate from implementation and test authorship. Complete local TUI passes
1265/0/1 platform skip. The eleven-case TUI subset (seven new cases and four
migrated controls),138 focused Web cases and three actual-browser cases pass.
The later full local run passes417/0/0skip/0retry, including the unchanged
lost-ACK shell oracle. These results belong to head `31d2394fe935e545466f18f9ae8fac18083422cb`,
base `00978bbe3072b211efe835950f7f99666e1cc02d` and its unchanged Web inputs;
they do not cover the subsequent TUI/MCP fixes above. Its Native1012 closure
`ea1c7076d0b16fae90bdcc40d51f4fcec2385b2840b42c202bcad4071fc41177` and
performance sample remain historical. The review13 full browser run's415/1
failure remains a failure; focused successes never supersede that expanded run.

## Historical review13 verification checkpoint

[Review13](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review13.json) binds the preceding8 inputs.
Independent focused execution passed157 TUI and134 Web cases; full local
TUI1258/0/1 and Web3296/0/4 passed. The later complete browser run failed415/1
on `sidebar attachment ownership: replacement`: automatic navigation reopened
an Attach whose dispatched outcome was unknown. Its immutable checkpoint was
written before that full run completed. The new correction above fixes the
owner without changing the original assertion. CI1539 and its terminal status
belong only to `3af1a52a` / `00978bbe` / `5a677d13`.

## Historical review12 verification checkpoint

[Review12](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review12.json) binds complete structured input
capture, direct dispatch and known-unsent restoration within the same reconnecting
Session/conversation. Fourteen controlled regressions and the complete TUI suite
(1228passed/0failed/1platform skip) pass. The prior pure-text cases still pass.
Native1012ea1c70, Web/probe inputs and the measurement workload remain unchanged.
Its recording-cut pending state remains immutable. Its eventual FULL CI1530 and
Merge verification succeeded for head `0b7196c846932ddf28fb7d2fee14267562904464`,
base `00978bbe3072b211efe835950f7f99666e1cc02d` and tested merge
`163a0545d627e0d3464537df69b8634a15ecc93a`; that result applies to those bytes.

Recording correction: review12's `preserved_development_failures` annotation
labels `review12-structured-draft-first-green` as11/0. Its actual unchanged raw
log is14passed/0failed, SHA256
`f95bf55e2a87046d1df4f9d85182e75bea1310108043edf5165671ce4fa7f182`.
That wrapper did not capture a before/after source fingerprint and ran before
the final source freeze, so it is not final-source proof. The original
checkpoint and receipt remain unchanged; the exact final5fc3830c source is
verified by the independent109/0 and complete1228/0/1platform-skip runs.

## Historical review11 verification checkpoint

[Review11](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review11.json) adds only concrete acceptance-probe
accounting and19 actual-helper unit tests. [Independent review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview11.md)
found no blocking issue within that fixture contract. Full Web/Host3291/0/4
platform skips and the unchanged Commands real-browser case1/0 pass. Native1012
ea1c70 and the TUI single-draft source are unchanged: the actual review10 full
Cargo5475/0/16, TUI1214/0/1platform skip, generation/drift and complete lane checks
retain their exact command/time/input scopes. They are not new invocations after
this test-only follow-up. A fresh complete415browser run and actual final head/
base/merge high-risk FULL CI/Merge verification are tracked in
[PR#503](https://github.com/Caismis/rustX/pull/503). Pending jobs never count green.

## Historical review10 verification checkpoint

[Review10](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review10.json) binds the two TUI source/test
changes, all95 focused and1214 complete TUI passes, exact empty-draft ownership
and independent review. The default15000ms native submission clock, selected
batch readiness and automatic runtime publication are unchanged. Fresh complete
Rust/browser validation, post-commit protocol drift and final actual head/base/
merge FULL CI/Merge verification are tracked in
[PR#503](https://github.com/Caismis/rustX/pull/503). A pending run is never counted
as success. All previous checkpoint files retain their original scopes and bytes.

## Historical review9 verification checkpoint

[Review9](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review9.json) binds the sole seven-line Chat fixture
correction, its independent trace/source review and exact typecheck/focused1/0
receipts. Native/test1012ea1c70 remains unchanged, so the actual preceding full
Cargo5475/0/16, TUI1209/0/1platform-skip, Web3272/0/4platform-skip and new24row
Native measurement retain their original command/time/input scopes. They are not
new invocations after the Chat follow-up. The failed/interrupted old browser run
remains failed/incomplete. A fresh complete415browser invocation is running on
the frozen final source. Post-commit protocol drift and actual final head/base/
merge FULLCI/allselected/Merge verification are tracked in
[PR#503](https://github.com/Caismis/rustX/pull/503), with no pending job counted green.

## Historical review8 verification checkpoint

[Review8](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review8.json) records the single Rust test delta,
its fresh Native/test identity and independent source review. All4 focused
catalog-recovery cases pass, including both retained-candidate Busy checks;
format, full Clippy and all-binary build pass; a new24-row startup measurement passes. Production sources,
Web/TUI/protocol and original measurement workloads are unchanged. The preceding
complete local browser execution passed415/0/0skipped, with its actual receipt
retained. New full Cargo, post-commit protocol drift and
actual new-head/base/merge FULL CI/Merge verdict are tracked in
[PR#503](https://github.com/Caismis/rustX/pull/503). This immutable checkpoint does
not turn any pending job into success or erase the preceding CI4512/1 failure.

## Historical review7 verification checkpoint

The [review7 receipt set](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review7.json) binds the sole final
Chat test input and cumulative source identities in that record. Its exact typecheck
passed in 15.43 s; canonical-container Chat acceptance passed 1/0 in 49.22 s wall time
(33.2 s for the case). A fresh independent source review verifies that correction.
Only `web-console/test/e2e/chat.spec.ts` changes; Native ac3d1c, all production
Web/TUI/protocol sources, unit tests and measurement fixtures remain unchanged.

The prior 3272/0/4 platform-skip Web unit result and 5475/0/16 Native result apply to
their identical inputs; TUI 1209/0/1 platform-skip and the 24-row Native measurement
likewise retain their original command/source/time scopes. None is a new command
or final-head CI verdict. Current complete **415-case browser acceptance and the
actual final-head/base/merge FULL CI and Merge verification remain pending**.
[PR #503](https://github.com/Caismis/rustX/pull/503) records their eventual exact
results. The preceding 414/1 full browser invocation is not passing evidence.

This correction establishes the fixture's upload admission before its existing
assertions. It adds no production readiness path, automatic input/model retry,
new startup UI or #504 prewarming. The Native 15000 ms submission budget, physical
settlement, frozen Attempts and authored-configuration isolation are unchanged.

## Historical review6 verification checkpoint

The [review6 receipt set](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review6.json) binds four exact Web
inputs `22db9a75023fc0729c6030f53006b588c12c32a698941c9e36db2bbbc1282344` and the cumulative identities in that record.
A fresh [independent reviewer](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview6.md) approved that final
source separately from command execution. No Native, TUI, protocol, lockfile or
measurement fixture changes in this follow-up.

| Command or boundary | Result and scope |
| --- | --- |
| Final serial `pnpm --dir web-console test` |3272 passed, 0 failed, 4 platform skips; 213 files passed and 1 platform-skipped |
| Final Web typecheck, i18n and provenance |all passed; 311 source records and 287 notices verified |
| Canonical pinned-container focused browser command |25 passed, 0 failed; 71.26 s wall time |
| Complete Native all-target suite |inherited from identical Native ac3d1c: 5475/0/16 across 20 targets; no new invocation claimed |
| TUI suite |inherited from unchanged TUI/protocol/native inputs: 1209/0/1 platform skip |
| Native compaction and protocol drift |unchanged-source 9/0 and successful postcommit protocol check retained with their original receipts |
| Startup measurement |same Native ac3d1c and fixture bytes; 24 recorded rows retained, no new measurement claimed |

Complete final **415-case** browser acceptance and actual final-head/base/merge
**FULL CI and Merge verification remain pending** at this checkpoint. The
[PR validation record](https://github.com/Caismis/rustX/pull/503) receives their
final receipts without altering reviewed source merely to record remote results.
The preceding 392/18 full run, controlled red 1-failure, focused 23/2 and initial
native-addon unit setup failure remain failed evidence; a passing subset or old
CI cannot substitute for the full current result. Earlier immutable review5
receipts remain explicitly attributed below.

The default 15000 ms Native submission clock, four-source preparation limit,
physical retirement, exact live schema/epoch fences, frozen Attempts and explicit
authored adoption rules remain unchanged. This correction concerns the selected
Session's client publication owner; it adds no #504 prewarming, settings mode,
startup banner, new admission lane or automatic input/model retry. Keep the
worktree and PR for review; do not merge or enable auto-merge.

## Historical review5 verification checkpoint

The [review5 receipt set](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review5.json) identifies Native
inputs `ac3d1c568596d75dc6cc6982f6a4ed23d8097bac0cec08db711e7b4147244bf8` and the exact follow-up/full repair inventories in that record.
A fresh [independent reviewer](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview5.md), who authored none
of these changes, inspected the client entry paths, native observer owner and
actual follow-up inventory. Source approval, focused execution and current-head
FULL CI/Merge verification remain separate forms of evidence.

| Command or boundary | Completed result |
| --- | --- |
| `git diff --check`; `cargo fmt --all -- --check` | passed |
| `cargo clippy --all-targets --all-features -- -D warnings` | passed |
| `cargo build --bins` | passed, including real supervisors |
| `RUSTX_REQUIRE_PROVIDER_EMULATOR=1 cargo test --all-targets --all-features --no-fail-fast -- --test-threads=4` |5475 passed, 0 failed, 16 ignored across 20 targets; 796.65 s wall time |
| Native compaction/load/readiness owner cases |40 passed, 0 failed; independently recorded scoped receipt with actual log hash |
| Real-process Delivery boundary cases |all 5 passed in the complete final Native invocation; earlier standalone receipt has the limited scope below |
| Post-commit Native compaction ownership suite |9 passed, 0 failed in 2.79 s on the same final Native inputs |
| `pnpm --dir protocol/app-server check`; Protocol/TUI/Web typechecks | all passed; generated artifacts have no drift before and after commit `9a0f3383` |
| `cargo run --all-features --example check_test_lanes` | complete Linux FAST/FULL coverage passed |
| `RUSTX_REQUIRE_PROVIDER_EMULATOR=1 pnpm --dir tui test` |1209 passed, 0 failed, 1 platform skip |
| `pnpm --dir web-console test` |3270 passed, 0 failed, 4 platform skips |
| Canonical pinned-container focused browser acceptance | final exact Composer case passed (1/0); the other 22 cases passed within each failed 23-case invocation, never an aggregate 23/0 |
| Web i18n/provenance | passed; 311 source records and 287 notices verified |
| Explicit current startup measurement |1 passed; all 24 rows recorded |

Complete final 410-case browser acceptance and new-head FULL CI/current Merge
verification remain pending. Post-commit protocol drift passed on `9a0f3383`;
this documentation-only correction changes no protocol inputs. The remaining final
receipts and exact head/base/merge identities
are maintained in [PR #503](https://github.com/Caismis/rustX/pull/503), without
changing reviewed source merely to record a CI result. An earlier head's green
lanes or a focused suite cannot substitute for those results.

A post-commit attribution audit corrected the initial `9a0f3383` checkpoint's
scope descriptions. Its standalone eight-case compaction invocation was a
pre-observer development run, not verification of final Native `ac3d1c`; the
current complete run and a new exact nine-case compaction run establish that
coverage. The earlier five-case Delivery invocation likewise preceded the
observer change: its fixture bytes stayed unchanged, and all five cases also
passed in the complete final Native run. Seven generic receipt descriptions had
pointed to a failed focused browser invocation; the actual final Composer proof
is `review5-browser-composer-final` (1/0). The [corrected receipt set](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review5.json)
records these exact corrections and the original checkpoint's hash. Original
times, exit statuses, counts and log hashes are preserved; no failed run becomes
passing evidence. The original checkpoint remains available in Git history.

The receipt set retains the first provenance failure: the Composer's source hash
and treatment record had not yet been updated. Only that existing source record
was corrected, preserving upstream attribution and license. The first focused
browser run passed 22 cases and failed the Composer placement comparison because
its pre-reload reference captured an intermediate reconnect frame. A second run
also passed 22 cases and failed at the new pre-disconnect gate: its attempted
Native-status-set oracle included an older native anchor outside the bounded
transcript window. Hidden annotations also remained in the DOM, so collapse alone
could not define the expected placement. The final test uses the actual Load
earlier and Attempt-expansion controls to materialize the native anchors before
checking their complete identity/anchor placement at all three boundaries.
Original reload and domain assertions remain. Both attempts stay failed evidence;
the exact final source review and one-case rerun are recorded separately. A final
Web typecheck also exposed the protocol array's optional type; the fixture now
explicitly rejects absent status facts and narrows the actual array, with no
empty fallback. Its new typecheck and exact browser rerun both passed. Historical review4 full Cargo/browser and CI failures remain attributed
to `d2a5aff5` as recorded below.

The default 15-second submission clock, four source-preparation permits,
immutable Attempt snapshots, explicit authored adoption and physical retirement
policy are unchanged. The observer is a resident drain owner, not a new semantic
admission after Loaded. Existing external live-provider/fixture/measurement
ignores remain explicit; the mandatory emulator is not replaced or skipped.
Linux is tested locally; current FULL CI must independently establish macOS.
Windows has no current workflow lane. Keep the worktree for review; do not merge
or enable auto-merge. #504 remains excluded.

## Historical review4 verification checkpoint

The [review4 receipt set](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review4.json) binds Native inputs
`1de0fab54d77028c602d9d37d623458bfc4e72b279a7b1488e2f18f595b772e0`
and the complete 32-file repair fingerprint
`30b2ad859a0a1f224d5c052693d4c4063d679248d1b8e8c0671fbd7d1d68f753`.
A fresh [independent reviewer](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/independentreview4.md), who authored none
of these changes, inspected the full follow-up, both new test files, generated
18→50 diagnostics and the exact final source inventory. No actionable finding
remained. Source approval is separate from execution and CI.

| Command or boundary | Completed result |
| --- | --- |
| `git diff --check`; `cargo fmt --all -- --check` | passed |
| `cargo clippy --all-targets --all-features -- -D warnings` | passed |
| `cargo build --bins` | passed, including real supervisors |
| MCP acquired-transport, catalog and cancellation regressions |22 passed, 0 failed |
| Native protocol suite, including response ownership/global control reserve |93 passed, 0 failed |
| Native physical transport suite |42 passed, 0 failed |
| `pnpm --dir protocol/app-server generate` | passed; only generated diagnostics 18→50 |
| Protocol/TUI/Web typechecks | all passed |
| `RUSTX_REQUIRE_PROVIDER_EMULATOR=1 pnpm --dir tui test` |1201 passed, 0 failed, 1 platform skip |
| `pnpm --dir web-console test` |3256 passed, 0 failed, 4 platform skips |
| Canonical pinned-container focused MCP browser acceptance |5 passed, including new Session under six held peers and actual idle-evicted reconnect |
| `cargo run --all-features --example check_test_lanes` | Linux FAST/FULL coverage passed |
| Mandatory provider emulator self-tests |55 passed |
| Launcher typecheck/tests | passed,41 tests |
| Web i18n/provenance | passed; 311 records verified |
| Explicit current startup measurement |1 passed; all 24 rows recorded |

Those were the passing focused checks at the review4 commit checkpoint; they
were not full verification. Its subsequent mandatory full Cargo invocation
exited 101 (**5473 passed, 1 failed, 16 ignored**): the Delivery fixture still
asserted eighteen total positions. The complete browser invocation exited 1
(**406 passed, 2 failed**), exposing helpers that treated navigation/transport
completion as confirmed target observation. Both failed standard-wrapper receipts
are retained in the [review5 record](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review5.json); neither
was converted into green evidence. Review4's post-commit protocol drift check
passed. CI #1518 likewise failed the obsolete Delivery assertion; its compaction
entered-channel failure lacked the original early reply and is not retrospectively
attributed to the concrete observer competition fixed above. CI #1517 passed for
preceding head 5a86a563/base 00978bbe/merge 7617ad4; it verifies neither follow-up.

The receipt set retains the initial test-only privacy/type errors and the first
full Web fixture failures. Exact actor publication and final-validation gates
replaced obsolete connect/ordinary-slot assumptions; assertions and timeouts
remain. The first browser reconnect fixture incorrectly disconnected an
unacknowledged Attach, which correctly stayed uncertain and was never replayed.
The corrected case first confirms the claim and observes actual idle eviction.
Its next run reached the real provider boundary but exposed another fixture
assumption: short attachment IDs may repeat across runtime hosts. The test now
requires the complete target and new incarnation under the same Conversation.
Both failed invocations remain failed evidence; the exact final focused run is
recorded independently. A prolonged initial Docker creation coincided with
severe host I/O pressure; no daemon or unrelated service was changed.

The default 15-second submission clock, four source-preparation permits and
physical retirement policy are unchanged by these client/cancellation fixes.
All external live-provider/fixture/measurement ignores remain explicit; the
mandatory emulator is not replaced or skipped. Linux is tested locally; current
FULL CI must independently establish macOS. Windows has no current workflow lane.
The worktree is retained; do not merge or enable auto-merge. #504 remains excluded.

## Historical review3 validation and scope

[Review3 command receipts](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-review3.json) identify
native inputs `af7492fe25e1894940a5f38fd6126d9adcf35d14b3dd00c02e9f66ed3aed840a` and the exact repair set in that receipt.
[Independent review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-review3-independent-review.md)
approved those contents; it is source review, separate from execution evidence.
The following completed current-source invocations exited 0:

| Command or boundary | Completed result |
| --- | --- |
| `cargo fmt --all -- --check` | passed |
| `cargo clippy --all-targets --all-features -- -D warnings` | passed |
| `cargo build --bins` | passed; real supervisors built |
| `pnpm --dir protocol/app-server generate` | current artifacts generated; post-commit drift check remains a separate check |
| Protocol, TUI and Web typechecks | all passed |
| `RUSTX_REQUIRE_PROVIDER_EMULATOR=1 pnpm --dir tui test` | 1200 passed, 0 failed, 1 platform skip |
| `pnpm --dir web-console test` | 3245 passed, 0 failed, 4 platform skips |
| Focused pinned-container `mcp-startup.spec.ts` | 3 passed, including six real cold MCP attachments |
| Exact native protocol suite | 92 passed, 0 failed |
| Exact `t14_t20_reaped_websockets_preserve_global_control_reserves_over_native_waits` | 1 passed, 0 failed |
| `cargo run --all-features --example check_test_lanes` | Linux FAST/FULL lane coverage passed |
| Launcher typecheck/tests | passed; 41 tests |
| Mandatory provider emulator self-tests | 55 passed |
| Web i18n/provenance checks | both passed |
| Explicit startup measurement | 1 passed; all 24 rows recorded |

The committed review3 checkpoint predates its completed all-target Rust
rerun (5468 passed, 0 failed, 16 ignored) and complete browser acceptance
(406 passed). These later results remain attributed to `5a86a563`; they do not
verify the lifecycle corrections above. FULL CI/Merge verification was still
pending when the owner requested this follow-up. Protocol generation above is not a claim that the post-commit drift
check passed. Their final command receipts and exact resulting head/base/merge
identities remain in [PR #503's validation record](https://github.com/Caismis/rustX/pull/503); pending jobs are not
passing evidence.

The receipts preserve the initial Clippy duplicate-arm failure, focused/first-full
Web runs with stale ordinary-slot fillers, and the first focused browser setup
with a noncanonical persisted endpoint as superseded attempts. The equivalent
numeric match-arm merge preserves distinct lanes. Test fillers now use actual
ordinary methods without loosening assertions or timeouts; the browser seed uses
the product's canonical endpoint. Intermediate 7bca native-focused/protocol/
transport runs are excluded from this final-source checkpoint, and the zero-match
reconnect filter is not counted as correctness evidence. The exact named
reconnect regression above ran instead. Historical review2 full/failed/pending
records remain attributed to their own inputs.

### Superseded source review and completed native/client checkpoint

- Worktree: `/home/capi/.codex/worktrees/issue-499/rustX`.
- Branch: `codex/issue-499-cache-aware-mcp`.
- Previous committed head: `385fd43da3ea820bcc3b7768e4550f070209c12d`.
- Fetched base: `00978bbe3072b211efe835950f7f99666e1cc02d`; it is already integrated.
- Historical implementation commit: `06c6b7c46d8f8cdf7ce304d352acf75f012deff3`; its evidence-only follow-up retained these native inputs.
- Superseded reviewed native inputs: `64e9a3768527922cae763bbade69b7774602097f75fdbd1c7207d9dbada95b46`
  across 1010 files. The [earlier independent review](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/submission-live-independent-review.md)
  approved those inputs but missed the Agent-control loss found by owner review.
  That receipt is historical, separate from test execution, and is not approval
  of the corrected source.

[Command receipts and extracted results](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-redesign.json)
record exact arguments, UTC times, environment, exit status and raw-log SHA-256.
The following historical native/client invocations exited 0 for that checkpoint.
They do not establish final verification of the owner-review corrections:

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | passed |
| `cargo clippy --all-targets --all-features -- -D warnings` | passed |
| `cargo build --bins` | passed; both real supervisors built |
| `RUSTX_REQUIRE_PROVIDER_EMULATOR=1 cargo test --all-targets --all-features --no-fail-fast -- --test-threads=4` | **5463 passed, 0 failed, 16 ignored**, 20 targets; 04:40:49–04:58:36 UTC |
| Explicit `bounded_live_startup_timing -- --ignored --exact --nocapture` | 1 passed; all 24 current measurements recorded |
| `pnpm --dir protocol/app-server generate` | current v57 artifacts generated |
| `pnpm --dir protocol/app-server check` | passed after committing regenerated artifacts |
| `cargo run --all-features --example check_test_lanes` | complete Linux FAST/FULL test-lane coverage passed |
| `pnpm --dir protocol/app-server typecheck` | passed |
| `pnpm --dir tui typecheck` | passed |
| `RUSTX_REQUIRE_PROVIDER_EMULATOR=1 pnpm --dir tui test` | **1200 passed, 0 failed, 1 skipped**; 105 suites after the TUI fixture/CI repair |
| `pnpm --dir web-console typecheck` | passed |
| `RUSTX_REQUIRE_PROVIDER_EMULATOR=1 pnpm --dir web-console test` | **3234 passed, 0 failed, 4 skipped**; 211 files passed, 1 skipped |
| `pnpm --dir web-console check:i18n` | passed |
| `pnpm --dir web-console check:provenance` | passed; source records/notices verified |
| `pnpm --dir dev typecheck` / `pnpm --dir dev test` | passed; **41 launcher tests** |
| `uv run --frozen pytest -o addopts= -q` in `test-support/fake-provider` | **55 passed** |

The library accounts for 4754 passing tests; external real-process, provider,
subagent and Tools targets account for 67, 188, 47 and 135 respectively. Ignored
native cases are explicit measurements/fixture regeneration and credentialed live
provider tests; the startup measurement was run separately. The emulator is
mandatory and was not skipped. TUI's single skip is the native macOS ACL proof;
Web's four skips are native macOS-specific proofs on Linux.

The earlier 142-test focused checkpoint passed before final lint/format/comment
cleanup; its source digest is recorded separately in the receipts. The final
all-target invocation verified the historical 64e9 inputs above, not the later
owner-review corrections. Earlier
attempts exposed generated-schema/documentation drift and a publication deadlock
in the existing durability race; the source/schema/docs were repaired before the
successful complete rerun. A guard-across-await compilation error and Clippy/format
errors were likewise repaired; their failed invocations are not green evidence.

A parallel Web/TUI/Cargo invocation had one `converter_timeout` in unchanged real
Office conversion. With no code or timeout change, the isolated document boundary
passed all six tests, then the full isolated Web rerun passed as recorded above.
The initial failure is retained in task logs; this is not a skipped assertion.

Local Rust is the repository-pinned 1.98.1, Node is supported 24.19.0 (shared
Web CI inputs pin 24.22.0; the TUI LTS lane resolved 24.22.1 in run #1514), and pnpm
is 11.13.1. Frozen lockfile installs were used. Local Cargo runs
set `CARGO_INCREMENTAL=0` after a pinned-toolchain shared-target incremental
fingerprint ICE; the compiler version was not changed. Per-command environment
and source/fixture identities are preserved in the evidence manifest. macOS is not
run locally and requires the current FULL CI. The current workflow covers Linux
and macOS; Windows is unverified by both this local run and that workflow.

### TUI CI prerequisite and fixture repair

[FULL CI #1514](https://github.com/Caismis/rustX/actions/runs/40065780535)
exposed a clean-build prerequisite gap: the TUI job built only `rustx`, while its
new real stdio MCP case needs the sibling `interactive-supervisor`. The case
waited for a discovery receipt that never arrived; Node's watchdog marked the
case timed out, but the unobserved abort left its callback and fixture resources
open until the 25-minute job cancellation. This is a failed CI result, not green
evidence. The other selected Linux/client/browser lanes passed in that run.

The TUI lane now builds `cargo build --bins`. The integration case checks the
supervisor before allocating a provider, workspace or socket; races discovery
against early attachment completion/failure and the test abort signal; closes
held peer sockets before joining native shutdown; and tears down every fixture
on failed setup or cancellation. Three deterministic gate tests cover those
negative boundaries. No production Rust or production TypeScript changed.

An isolated executable bundle containing only `rustx` now fails immediately with
an actionable prerequisite error (expected exit 1). The same actual MCP case
passes with only `rustx` plus `interactive-supervisor`, retaining exactly one
provider request, one listing and the full tool schema assertions. The repaired
full TUI suite passed **1200/0**, with one macOS-only skip; typecheck, three gate
tests, CI-script tests and Linux lane coverage passed. [Repair receipts and the
expected-negative result](https://github.com/Caismis/rustX/blob/2c562944d49c0bd7a35b59200fbd000b96883b72/docs/issue-499/evidence/validation-tui-ci-repair.json) distinguish these
outcomes. The independent review receipt includes a source-pinned repair addendum.
A fresh FULL verdict is required on the follow-up head; #1514 cannot verify it.

### Browser and remote verification records

The actual `pnpm --dir web-console test:e2e` invocation uses the immutable pinned
Playwright 1.63.0 Linux container and mandatory provider emulator. Its current
result, local command/log receipt and exact final Git head/base/merge-test identity
are maintained in [PR #503's validation record](https://github.com/Caismis/rustX/pull/503).
The committed local receipts above do not stand in for browser acceptance or CI.
Remote CI necessarily runs after the commit is pushed; require **FULL** and the
current **Merge verification** verdict for that actual head, rather than an earlier
revision's green run. Keep `full-verification`, do not merge or enable auto-merge.

App Server **v57** and Runtime Client **v77** define the current mandatory
vocabulary; obsolete generated artifacts/readers are removed together. The
[configuration](../configuration.md), [architecture](../architecture.md),
[invariants](../invariants.md), [App Server protocol](../app-server-protocol.md)
and [TUI contract](../tui-app-server.md) document the shared native policy.

#504 owns WebUI Workspace selection, silent ephemeral prewarming, one-shot handoff
and switching cancellation. This PR adds no prewarm RPC, draft lease registry,
early Web durable Session, connection-transfer machinery, Workspace-selection UI,
service-wide warmup or prewarm labels/banners/spinners/progress/countdowns/
completion notifications. Shared live connection pools, persistent/distributed
caches, Codemode/tool search, new MCP feature families, per-model-step mutable
capabilities and unrelated UI/architecture work are also excluded.
