# Advanced document previews

This is the advanced-viewer companion to [file delivery](file-delivery.md).
The original two source owners, committed delivery identity, historical
Conversation mapping, descriptor-open policy and original downloads remain
normative there. A document suffix selects presentation; it never grants access.

## Capabilities

All views are read-only. No viewer calls a model or activates an Agent. No
plugin registry, persisted preview preferences or background conversion exists.
Page, zoom, sheet, viewer choice and HTML mode belong to the logical occurrence
in the bounded in-memory preview workspace. A shared inactive cache retains
versioned pages/complete bytes and converted PDF results; document runtimes unmount.

| Extensions | Sources | Presentation | Runtime | Passwords | Fidelity |
| --- | --- | --- | --- | --- | --- |
| `.pdf` | Artifact, Session file | PDF.js canvases and selectable text, pages rendered near the viewport | Browser module Worker | Rejected, original download retained | No scripting, XFA, interactive forms, annotations or embedded attachments; no OCR |
| `.docx`, `.pptx` | Artifact, Session file | Product Host converts a private authorized snapshot to PDF, then the same PDF viewer | Linux with Bubblewrap/systemd and system LibreOffice; macOS with Seatbelt and the bundled LibreOffice kit | Encrypted ZIP/OOXML rejected | Fonts, layout and pagination can differ from native Office |
| `.xlsx`, `.csv`, `.tsv` | Artifact, Session file, Workbench | Shared browser spreadsheet viewer and disposable parser Worker; XLSX uses admitted ExcelJS input | Browser | Encrypted packages rejected | Stored values, formulas, formatting and worksheet layout; no recalculation or editing; unsupported drawings produce a notice |
| `.html`, `.htm` | Artifact, Session file | Opaque-origin sandbox plus inert UTF-8 source inspection | Browser | Not applicable | External resources, active content, links and forms removed/blocked |
| `.glb`, `.stl`, `.step`, `.stp`, `.iges`, `.igs`, `.brep` | Artifact, Session file, Workbench | Shared read-only 3D viewer with fixed-copy semantics | Browser WebGL 2; disposable STL/CAD Workers, local OCCT WASM | Unsupported variants rejected | Static geometry, parts/colors and explicit units; see [geometry previews](geometry-previews.md) for format and resource limits |

Legacy `.doc`, `.ppt`, `.xls`, `.xlsm` and arbitrary archives have no new
viewer. Text, Markdown and code use line pages; raster viewers retain their decoded-pixel policy.
Spreadsheet parsing uses ExcelJS for XLSX and Papa Parse for CSV/TSV. The
unsupported legacy XLS adapter and its SheetJS/CDN install dependency are removed.
macOS uses the bundled LibreOffice kit inside the existing clean-environment Seatbelt process group. Neither platform has an unsandboxed conversion fallback.
Missing Linux sandbox/converter prerequisites fail closed. No runtime binary
download is performed. The operator installs and maintains LibreOffice, `python3-uno` and fonts. Python UNO runs from `/usr/bin/python3` inside the private sandbox.

Every Download remains the original authorized source bytes and original name,
including Unicode/spaces. A generated PDF or browser workbook model never replaces
that source. Conversion/parser failures preserve the original Download action,
which reauthorizes when invoked; read failures allocate no download URL. Authority retirement
retires every incompatible active occurrence lease, including its original URL.

## Exact budgets

| Resource | Limit |
| --- | --- |
| Managed Artifact | 32 MiB browser preview, 50 MiB Office source, 64 KiB chunks for original downloads |
| Complete Session-file preview / Download | 32 MiB |
| Geometry source assembly | 200 MiB through existing bounded byte windows; complete-copy version checks, separate decoded/render budgets |
| Session-file text page / byte window | 2 MiB; text pages have at most 5,000 lines |
| Office source bytes | 50 MiB, read directly by the Host |
| Private Host reads / ordinary Artifact transfers | 2 private permits per Host authority / 2 public transfers per ArtifactResources owner; independent physical domains |
| Preview original URLs | 2 visible occurrence URLs plus 1 transient Download URL (3 aggregate) |
| Inline Conversation Artifact transfers / retained URLs | Existing separate 2 / 16 owner, unchanged |
| Active preview bodies / browser derivation demand | 2 visible bodies; 1 active Host derivation with at most 2 visible intents waiting during retirement |
| Active derived operations per Product Host | 1; browser serializes visible demand, no automatic retries |
| Shared inactive content cache, including converted PDF | 8 entries / 64 MiB, scoped to exact source and authority, LRU disposal |
| Active text prefix | 64 MiB UTF-16 estimate per owner |
| Host target observations / private native ownership observers | 32 / 32; physical teardown precedes slot reuse |
| Lookup edges per observed target | 128 path components, descriptor identity rechecked around installation |
| Workbench Markdown / opt-in HTML dependencies | 64 declarations, 1 serialized operation per body, related bytes plus complete HTML source 32 MiB; text prefixes keep their separate bound and shared 32-target observation capacity still applies |
| Original PDF / converted PDF input to viewer | 32 MiB / 100 MiB |
| PDF pages | 1,000 |
| Browser PDF workers / active renders | 2 workers; rendering serializes within each visible PDF-backed owner |
| Each page or scratch canvas | 4096 per side / 4,194,304 pixels; checked before allocation |
| PDF.js scratch canvases | At most 128 per document (256 aggregate), 16,777,216 pixels per document; bounded factory rejects before create/reset |
| PDF decoded image policy | 4,194,304 pixels; larger images are omitted by PDF.js |
| PDF text layer | 10,000 items, 100,000 characters, current page only |
| PDF load / selected-page cooperative watchdog | 15 seconds each; when the browser event loop dispatches expiry, retire the worker |
| Office ZIP entries / path bytes | 10,000 / 240 |
| Office ZIP individual / total expansion | 50 MiB / 250 MiB |
| ZIP declared expansion ratio | 200:1 |
| Node parser worker | 1, 15 seconds; V8 old/young heap 64/16 MiB, stack 2 MiB |
| Office XML depth / elements per part | 64 / 1,000,000 |
| Browser spreadsheet source / rectangular cell area / parser deadline | 16 MiB / 250,000 cells across worksheets / 15 seconds |
| Browser XLSX ZIP entries / path bytes | 10,000 / 240 |
| Browser XLSX ZIP individual / total expansion / declared ratio | 32 MiB / 64 MiB / 200:1 |
| Each active Office job / aggregate CPU rate | 60 seconds (renewed external systemd timer); one CPU quota, 100 ms per 100 ms period across the complete cgroup |
| Converter writable filesystem | One 256 MiB private tmpfs at `/tmp`, including `/dev/shm`; root and input read-only. Private Host snapshot ≤50 MiB plus fixed profile seed |
| Converter aggregate memory / swap / tasks | 512 MiB cgroup memory, zero swap, 64 tasks including threads and descendants; whole-cgroup OOM kill |
| Converter per-file / per-process FD limits | 100 MiB / 128 (supplementary; not aggregate limits) |
| Converter stdout accepted as PDF | 100 MiB, overflow kills the sandbox |

Complete original source buffers are retained by logical content owners within
the active/retained budgets. Text viewers retain loaded pages. Office viewers receive
only the converted PDF; the source snapshot remains Host-owned. Each derived PDF has one occurrence-owned byte buffer plus
its transferred worker copy. Two visible PDF-backed documents are valid, including
PDF + PDF or converted Office + PDF. Hidden tabs own zero workers, canvases,
original URLs or derivation demand. Hidden converted results share the inactive
cache budget. Only visible raster bodies and transient Downloads allocate
original Blob URLs; PDF/XLSX/HTML content does not allocate an unused original URL.
Delivered HTML has no related-resource URLs. Workbench related resources retain
their existing workspace authority and close with the visible body.
A transient Download reauthorizes original bytes
and revokes its separate URL exactly once after dispatching the browser download.

V8 heap limits do not include external ArrayBuffers; ZIP expansion and source
buffers have independent byte bounds. PDF.js internal decoding allocations are
not a browser-enforceable process heap limit. The canvas, image, page, text and
owner-retention limits above must not be described as a hard cap on browser RSS.
PDF main-thread timers are cooperative watchdogs, not hard CPU/preemption
limits. Synchronous render/text work can delay their dispatch. Worker termination
retires worker execution once requested; it cannot preempt synchronous browser
main-thread work. This deliberately differs from the external Office service timer.
Once a page acquires the serial execution slot, its watchdog covers page parsing,
bitmap rendering and text work until physical settlement or document retirement.
Visibility cancellation ends the caller's wait but does not remove that deadline.
Queued pages can cancel immediately before acquiring the slot. Expiry retires the
document worker and surfaces a retryable preview error.
PDF fonts use the built-in glyph-path renderer (`disableFontFace`); previews do not register document FontFaces in application state. Text selection uses a fallback font layer and can differ in glyph appearance. Public PDF filter resources, selected-page buffers and owner references are released explicitly even when a failed worker cannot acknowledge PDF.js destruction.

The spreadsheet parser rejects a source or rectangular cell area above its budget;
it never returns a truncated Host projection. The legacy Host workbook parser and
100-row inspection UI are removed. The shared browser viewer preserves selected
worksheet metadata across remounts and releases its parser on lease cancellation.
Both delivered and workspace XLSX sources pass complete ZIP-directory admission
before any member is inflated. Central/local headers, names, payload coverage and
streaming descriptors must agree; ZIP64, encryption and Unicode path overrides
are rejected. Each DEFLATE member uses a fixed declared-size-plus-one output buffer
after admission, so actual overflow is detected without growing the allocation.
Exact output size and CRC must match. ExcelJS receives a new stored ZIP containing
only the admitted bytes with drawings omitted, never the original compressed source.
Before ExcelJS loading, a streaming XML pass checks every worksheet part the
loader recognizes. Workbook sheet IDs must be unique canonical positive integers
bounded by the lesser of the 10,000-entry and remaining cell budgets, before
ExcelJS can index its worksheet array. Actual cell coordinates, row/column extents, merges and data
validation ranges must fit the remaining aggregate 250,000-cell rectangular area;
declared dimensions and counts do not grant admission. Workbook named ranges also
consume the budget before ExcelJS expands their separate cell matrices. Repeated
row, cell, column, merge, validation and name records each have a count bound equal
to the remaining budget.
Named references admit at most one sheet separator outside a correctly quoted
worksheet name; the complete remaining cell/range reference is checked. Quoted
exclamation marks, commas and doubled apostrophes retain their ordinary meaning.
Ordinary merges retain their cached master value and read-only rendering.
These archive limits bound decompressed bytes, not browser process RSS or the
object overhead of parsing XML and constructing workbook models.
Office preflight rejects ZIP64, streaming data descriptors, explicit directory entries, unindexed ZIP payloads, split/encrypted archives, ambiguous/duplicate/path-conflicting names,
traversal, absolute paths and malformed headers. Only one level of XLSX under
`word/embeddings/` or `ppt/embeddings/` is admitted for chart data. The workbook
must pass XML and relationship checks and shares the outer entry and expansion budgets.
All central and local headers are checked before any inflation. Each inflate
also has an actual output cap, followed by size/CRC validation. No ZIP entry is
ever extracted as a filesystem path.

## Source and lifecycle ownership

`FilePreviewCoordinator` coordinates original reads and Host admission for one
compatible Session/runtime/authority/target scope. Each `FilePreviewLease` is
bound to one exact source and occurrence and owns its cancellation signal,
original URL. A separate logical content owner retains versioned results and
the physical read barrier; the workspace holds no live renderer or URL. The
coordinator admits at most two visible leases and one independent
transient Download. Private Host read admission stays at two with at most three
current intents waiting during settlement; no native transfer bound changes.
The one active derivation reserves one private read permit for its complete
lifetime for either source kind, because reauthorization uses the private
Host/native read budget. This leaves one private Session-file pane/Download
transfer while conversion runs. Ordinary Artifact originals use public
`artifact/read` with the independent ArtifactResources two-transfer limit. The browser sends only an attachment
target, a closed Artifact or committed-delivery coordinate, and an Office extension. It never uploads raw Office bytes or
supplies a Host pathname. The Host authenticates to the private native read seam
with its own secret; the browser cannot use that credential.

Private carrier v5 distinguishes an Artifact ID from a delivery coordinate.
Artifacts still use the original `artifact_read` owner. Session files still use
the original descriptor-open, root and historical mapping owner. Ordinary App
Server schemas remain unchanged; older private payloads are not accepted.

Workspace Office opens first read one byte through the authorized descriptor walk.
An unchanged device, inode, size, mtime and ctime (nanosecond timestamps) plus
extension can reuse the cached PDF. On a miss, the Host reads the full file once,
checks the probe version, and looks up its SHA-256. A new conversion requires matching
authorized one-byte probes immediately before rendering and before publication.

For Session files and Artifacts the Host reserves its operation before reading, copies the first authorized
source into a private snapshot and computes its SHA-256. A cache hit returns synchronously from
that authorized snapshot. A miss parses the snapshot, then
reauthorizes and compares the version and exact digest before rendering and again before publication. The delivery identity must also remain equal.
There is no path-keyed cache and no result that can bypass a fresh authorization.
An operation consumes an immutable private snapshot while the original Session
file retains mutable-reopen semantics. The in-memory result cache additionally
requires exact Host authority, native source identity and current source version;
reactivation reauthorizes before exposing cached bytes. Host replacement purges it.

Tab selection, hide/collapse and unmount retire the active body before stale
completion can publish. Attachment/authority retirement purges incompatible
retained results synchronously. The lease
checks client generation, Session, authority revision, exact target, source and
its own active identity. Close/reopen creates another occurrence and lease; source
equality does not revive retired work. Abort fences stale successes, failures and
loading completion.
Host retirement aborts parser/converter work. Its slot is held until the worker
terminates and the process pipes close and temporary directory cleanup completes.
There are no automatic retries or unknown-outcome conversion joins.
After initial workspace registration the Host starts its single converter in
the background. Startup can overlap browser loading and request-owned OOXML
preflight. A failed warmup leaves the console available. After its parser has terminated, a cancelled request stops waiting
for startup and releases document admission immediately. The same warming slot
remains available to the next request; Host close still retires and awaits it.
Once a request starts rendering, cancellation retains admission until the
converter's physical retirement and private-file cleanup finish.

Physical settlement failures preserve the owner whose obligation is unknown:

| Private failure kind | Physical fact | Browser admission made unavailable |
| --- | --- | --- |
| `converter_settlement_unknown` | Office cgroup/converter cleanup did not prove retirement; preceding native reads settled | Document conversion only |
| `file_settlement_unknown` | A native/raw read did not prove retirement, including a document reauthorization read | Private Host reads; also the enclosing document demand when raised during derivation |
| `document_settlement_unknown` | The document HTTP carrier lost its terminal witness; either a nested raw read or converter may remain | Both private Host reads and document conversion |

`LocalWorkspaceHost` maps `OfficeSettlementError` to converter-only uncertainty
and preserves a nested `file_settlement_unknown` unchanged. The document path
reads the source, settles its parser, runs Office for DOCX/PPTX,
then reauthorizes; those sequential owners must not be conflated. The
browser HTTP adapter preserves every typed settlement failure even after caller
cancellation. Unknown document transport cannot be narrowed to converter-only
uncertainty because the missing response could conceal a native read.

Each finite demand domain supplies its own settlement-failure predicate.
`PreviewDemand` itself knows no Host error taxonomy. Converter-only failure
releases the composed private read reservation, so Session-file reads and original
Download remain usable, including in another Session under the same Host authority.
Unknown private read ownership keeps private admission unavailable across coordinator
replacement; an enclosing derivation also remains unavailable. A new Host
authority creates fresh domains and old coordinators remain obsolete. Ordinary
cancellation with proven physical settlement releases capacity normally and
never poisons a domain merely because publication was retired.

Source identity does not define the admission domain; the operation path does.
Public `artifact/read` in `connection.rs` reads through the Artifact authority
without acquiring `file_reads()`. Private `ReadSource::Artifact` in
`product_host.rs` acquires that same private permit as Session-file rereads.
Consequently every document derivation enters `documents` and `privateReads`,
but ordinary managed Artifact preview/Download enters only ArtifactResources.
None of the three private settlement failures poisons public Artifact transfers.

There is no cross-owner two-transfer aggregate contract: the former shared gate
conflated unrelated capacities. The presentation bounds are two active bodies,
one independent Download and three original URLs. Each concrete transport keeps
its own finite limit, including retired unsettled operations. No additional
presentation queue or physical-settlement mode is introduced.

A small browser admission primitive coordinates the two visible derivation
intents. A waiting occurrence leaves immediately on abort. An active operation
keeps admission until Host settlement, including after Session replacement. The
HTTP carrier acknowledges an exact ephemeral operation token in response headers
before accepting cancellation. Cancellation sends that token and its exact Host
scope on a separate request; the original terminal response stays open until
physical cleanup completes. Thus aborting a browser fetch is never mistaken for
Host settlement. The Host retains only its single active cancellation handle, no
tab registry, queue, document cache or persisted operation. Unknown settlement
fails closed for that Host authority; it never starts a competing conversion.
The private native file-read socket also waits for its admitted read to retire
before acknowledging a clean close. This repairs an existing cancellation gap:
dropping the transport's receiver left its detached native descriptor read and
permit alive. The Node Host waits for that exact close acknowledgement or a
terminal read response; an abnormal close leaves admission unavailable. Office
source-read uncertainty also retains its document slot. Browser-only coordination
cannot prove retirement of that native permit. No public App Server Method,
schema, authority or filesystem policy changes.

## Office boundary

The Host preflights OOXML in a Node worker before submitting document bytes to
LibreOffice; its Host-owned converter may warm concurrently. VBA,
ActiveX, other embeddings, external resources and DTDs are rejected. Ordinary HTTP, HTTPS and mailto hyperlinks are allowed. Only
DOCX and PPTX are submitted to the converter. A fresh private profile sets macro
security to level 3. This setting alone is not the sandbox boundary.

`office-sandbox.ts` starts one transient **user** systemd service, without a
persistent rustX worker or a new daemon. Its unique unit owns Bubblewrap and every
descendant in one cgroup v2 domain before document-controlled execution begins.
MemoryMax=512 MiB, MemorySwapMax=0, TasksMax=64 and CPUQuota=100% apply to the
whole tree. OOMPolicy=kill sets memory.oom.group=1. These are not UID-scoped
RLIMIT_NPROC or per-child RLIMIT_AS limits. Before releasing the trusted stdin admission gate, the Host reads the
actual service cgroup's memory.max, memory.swap.max, pids.max, cpu.max and
memory.oom.group and requires the exact values before accepting a stdin permit.
Missing controllers, unsupported properties or an unavailable manager fail closed
as `converter_unavailable`; no conversion payload is admitted.

The operator must provide `/usr/bin/systemd-run`, a reachable
systemd user manager and delegated cgroup v2 CPU/memory/pids controllers. The Host
uses only XDG_RUNTIME_DIR/DBUS_SESSION_BUS_ADDRESS to contact that manager.
These are client control-plane inputs, not payload variables. The already-running
user manager can independently supply its own imported environment to the
transient service; that inheritance is not trusted for secret isolation.

After the existing cgroup admission permit, the trusted shell execs
`/usr/bin/env -i /usr/bin/bwrap`. The external exec constructs an **empty initial
Bubblewrap environment**, replacing the admission shell's address space before
Bubblewrap starts. Neither the shell nor env remains as an ancestor inside the
sandbox PID namespace. `/usr/bin/env` is a required local runtime prerequisite;
there is no alternate path when it is missing.

Bubblewrap's `--clearenv` remains defense in depth only. It is not relied upon to
erase inherited strings from kernel-visible `/proc/PID/environ`: this deliberately
avoids depending on upstream [issue #725](https://github.com/containers/bubblewrap/issues/725)
or its proposed [fix #800](https://github.com/containers/bubblewrap/pull/800).
The Host supplies exactly `PATH=/usr/bin`, `HOME=/tmp/home`, `LANG=C.UTF-8`,
`SAL_USE_VCLPLUGIN=svp`, and `TMPDIR=/tmp` through explicit Bubblewrap `--setenv`
arguments. Bubblewrap's `--chdir /tmp` additionally generates `PWD=/tmp`.
The fixed conversion shell may maintain its own shell bookkeeping; no Host or
manager variables are forwarded. There is no configurable environment passthrough.

A real Linux regression sets a unique synthetic secret through
`systemctl --user set-environment` and first proves a separate user service
inherits it despite a restricted systemd-run client environment. The production
sandbox must then expose an empty `/proc/1/environ`, and precisely the six values
above in `/proc/self/environ` and the effective payload environment. It also
inspects every visible process environment. Assertions run inside the probe so
failure diagnostics never print inherited secrets. Finally, awaited
`unset-environment` and a fresh service prove removal of the test's unique key.
A separate harmless probe records whether the installed Bubblewrap retains a
synthetic initial secret with `--clearenv` alone; production assertions do not
depend on whether an upstream release has fixed that behavior.

The Host never changes global cgroup policy or starts a privileged conversion service.
CI provisions the runner's user manager with loginctl enable-linger and verifies
the actual production admission path before tests. macOS uses the bundled LibreOffice kit in a clean-environment Seatbelt process group; the Host retains one converter instance until retirement.

Bubblewrap unshares user, network, PID, IPC and UTS namespaces, disables further
user namespaces, drops capabilities, creates a new session and uses die-with-parent.
The root filesystem and procfs are remounted read-only. `/usr` and the private
input/profile seed are read-only. The only writable filesystem is the size-limited
`/tmp`; `/dev/shm` is a symlink into it. `/dev` itself is on the read-only root;
only null, zero, random and urandom devices are individually bound, with no extra
dev tmpfs or devpts mount. Tmpfs data is bounded to 256 MiB and its memory/metadata
is also charged to the operation cgroup. No home, Workspace, runtime store, socket
directory or credentials are mounted. Payload environment is cleared and explicitly
supplied, with no proxy/token/desktop variables. The network namespace has no Host
connection. prlimit supplies only supplementary file-size/FD/core-dump limits.
The exact fixed boundary lives in `web-console/host/documents/office-sandbox.ts`.

The sandbox mounts the system LibreOffice registry (`/etc/libreoffice/registry`),
font configuration (`/etc/fonts`) and font cache (`/var/cache/fontconfig`) read-only
when present. Debian/Ubuntu's `/usr` package symlinks require
this registry; distributions storing it under `/usr` need no extra mount.
No other Host `/etc` configuration is exposed. This does not relax namespace,
macro, temporary-disk, process or network restrictions.

On Ubuntu 26.04, the
[`apparmor` package](https://packages.ubuntu.com/resolute/all/apparmor/filelist)
supplies the Bubblewrap profile at
`/etc/apparmor.d/bwrap-userns-restrict`. The operator loads it with
`apparmor_parser -r`. This grants namespace-setup capabilities to
`/usr/bin/bwrap` and denies capabilities to its executed children. CI pins its
Linux jobs to Ubuntu 26.04, installs that package, loads the profile, asserts that
`kernel.apparmor_restrict_unprivileged_userns` equals `1`, and checks actual
Bubblewrap namespace admission before running real conversion. rustX does
not change AppArmor policy, run conversion as root, share the Host network or
fall back to an unsandboxed converter if the prerequisite is unavailable.

Conversion writes only into the private tmpfs. Its PDF is streamed over stdout,
bounded, and checked for a PDF signature before the PDF viewer validates it.
Before permitting payload execution, the Host opens the actual cgroup.kill and
watches cgroup.events outside the sandbox. Cancellation/oversize uses cgroup.kill
to SIGKILL the complete tree. No process can migrate out because the sandbox has
no cgroup mount or inherited control descriptor.
The reusable service has no idle runtime expiry. A separate transient systemd timer is armed before startup admission and renewed before each active document, enforcing 60 seconds even if the Node event loop is blocked. It is disarmed after a settled document; the Node timer is an additional cooperative watchdog.
KillMode=control-group, KillSignal=SIGKILL and ExitType=cgroup prevent a main-process
exit from hiding surviving descendants. A late-starting service cannot receive
its stdin permit after cancellation. The systemd-run wait client is never killed
to simulate settlement: --wait waits for service/cgroup retirement, and its close
also waits for forwarded pipe closure. The Host also kills and awaits kernel populated=0 (or removal of the empty
cgroup) before closing its control handles. Thus even an unexpectedly failed wait
client cannot hide surviving descendants. If retirement cannot be established, the
Host retains its admission slot and reports converter_unavailable; it does not
admit another operation on an unknown outcome.
A healthy job closes its UNO document and removes the private output before sending a settlement trailer. The Host then removes the staged source and disarms its deadline before releasing the derivation seat. The private UNO Desktop, process tree, profile and converter slot remain for the next document. Cancellation after rendering admission, timeout, malformed output or an idle crash retires the whole tree and removes the private directory before replacement. Unknown retirement poisons the slot. Host close retires the converter and clears the bounded PDF cache. Failed/oversized output never publishes; stderr is discarded.

The Linux worker uses a private UNO named pipe with no Host socket mount or network listener. Hidden, read-only loading disables macro execution and linked-content updates. macOS retains one kit `createConverter` in its worker, matching Harness's converter-instance ownership. The kit's internal helper lifecycle is library-owned. Linux process reuse is covered by a real four-document test, independently of the successful-PDF cache. The first engine bootstrap remains a one-time cost.

## Document contract ownership

`web-console/shared/documents.ts` owns environment-neutral source/request/result
DTOs and the explicit shared derived-PDF carrier byte bound. Browser canvas/page/
text limits and independent load/render watchdog values live in
`src/client/pdf-limits.ts`. Host workbook/parser/converter limits live in
`host/documents/limits.ts`; OOXML admission limits remain with the Host archive
owner. Host code does not import document policies from the browser client.
`shared/session-file-identity.ts` compares each typed Session-file identity field
including the original scope, path/name/MIME and normalized optional description.
This is only stale-source detection; equality never grants read authorization.

## HTML and spreadsheet semantics

HTML source is rendered as React text. Rendered HTML passes through DOMPurify
with active/navigation-bearing elements and URL attributes removed, then enters
an iframe with `sandbox=""` and `referrerpolicy="no-referrer"`. Neither scripts
nor same-origin permission is granted. A first-head CSP uses `default-src 'none'`,
`script-src 'none'`, `style-src 'none'`, `connect-src 'none'`,
`frame-src 'none'`, `form-action 'none'`, `base-uri 'none'`, and `object-src 'none'`.
User styles and all resource-bearing attributes are removed. Only a finite list of static structural elements is retained.
Sanitization is defense in depth; sandbox origin isolation and CSP remain required.

XLSX formulas are inert strings. A formula and its cached `<v>` are separate
fields and UI columns. Missing cache stays missing. Shared/array formulas are
shown as stored; formulas are never expanded, executed or recalculated. External
relationships are rejected, not fetched. Number/date format interpretation is
not performed: inspection shows the stored representation.

## Dependencies and reference provenance

| Dependency | Exact version / license | Placement and behavior |
| --- | --- | --- |
| `pdfjs-dist` | 6.4.299 / Apache-2.0 | Lazy browser renderer and explicitly owned Vite-emitted local worker; no CDN, XFA or PDF scripting. WASM decoders disabled. Selected upstream text-layer CSS is scoped locally. |
| `dompurify` | 3.4.16 / Apache-2.0 OR MPL-2.0 | Browser HTML defense in depth; does not grant iframe authority |
| `saxes` | 6.0.0 / ISC | Node worker, strict XML events; no DTD/entity/network loader or execution engine |
| Node `zlib` | Node 24 runtime | Host-only bounded raw inflate and CRC; no archive-path extraction |
| LibreOffice | Tested 26.2.6.3; MPL-2.0/LGPL-3.0 with bundled-component licenses | Operator-installed Linux converter; expands admitted OOXML inside the sandbox; macros disabled/rejected; network namespace isolated |
| systemd | Tested 259.9 locally; requires ExitType=cgroup support and cgroup v2 delegation; LGPL-2.1-or-later core | Transient service cgroup ownership, aggregate controls, external runtime deadline and settlement; no document parsing |
| Bubblewrap | Tested 0.12.0; LGPL-2.1-or-later | Operator-installed Linux namespace/process/filesystem boundary; no document parsing |
| util-linux `prlimit` | Tested 2.41.5; GPL-2.0 family (system package includes BSD/public-domain components) | Operator-installed process resource limiter; no document parsing |

The production install notices include the exact dependency closure. Saxes' npm
package omits its license file; `licenses/saxes-6.0.0.txt` reproduces the license
from its upstream v6.0.0 tag and the notice generator checks that exact version.

The Harness checkout was clean at `477b4f420553e8a52c2fbccc464d7561b239c443` and
was inspected read-only using `git show` at approved pin
`639ed015397290b3745d163aafe02ffee4aa3f84`. Exact inspected paths and hashes are in
`web-console/source-inventory.json`. Adapted ideas are document lifetimes, lazy
PDF page cleanup, authorized bounded conversion and isolated HTML. The initial implementation used inspected patterns; subsequent presentation ports are individually licensed and inventoried in `web-console/source-inventory.json`. Cordis, slots, registries, background
work and broad legacy-format/HTML authority were excluded. The current business
alignment uses the fixed `687f282e8625c6b8d11ff58211a90524be2e4317` implementation;
its [behavior comparison](dsh-preview-behavior-alignment.md) documents bounded
content retention, targeted observation, shared spreadsheet presentation,
existing sandboxed conversion, and the remaining authority/fidelity boundaries.

The exact `pdfjs-dist@6.4.299` release-age exception is intentional: the
[upstream release](https://github.com/mozilla/pdf.js/releases/tag/v6.4.299) includes
a CPU-denial-of-service fix in text-field sizing. The exception admits only this
locked version, not a package wildcard. Reviewed local Linux prerequisites were
LibreOffice 26.2.6.3, Bubblewrap 0.12.0 and util-linux 2.41.5. Real DOCX/PPTX
conversion is also exercised with Ubuntu 24.04's LibreOffice 24.2.7 and
Bubblewrap 0.9.0 package layout, including its external system registry.

## Contract regressions

- `test/document-archive.test.ts` and `test/document-security.test.ts` exercise
  real OOXML bytes, synthetic bombs, malformed metadata, macro/active content,
  external relationships and the real parser-worker rejection before conversion.
- `test/document-operation-lifetime.test.ts` and
  `test/document-converter.test.ts` gate physical termination/pipe close and
  use controlled timers, proving settlement, cleanup and admission ordering.
- `test/document-integration.test.ts` runs the real sandbox and real DOCX/PPTX
  bytes, including different-file process reuse, on supported platforms. Native macOS integration is skipped on Linux; process-group lifecycle has separate controlled tests.
- `test/document-http-lifetime.test.ts` gates real HTTP header acknowledgement,
  exact cancellation and physical settlement; cancellation-before-ACK and wrong
  scope/token cannot race Host capacity.
- `test/pdf-document.test.ts`, `test/document-view-lifetime.test.tsx` and
  `test/session-files.test.tsx` cover worker/render limits, backing-store cleanup,
  obsolete results/errors and existing source/attachment/authority fences.
- `test/e2e/documents.spec.ts` exercises the actual native/Host/browser path,
  original download bytes, PDF selection/navigation/zoom and worker recovery,
  XLSX cached formulas, hostile HTML effects, localized/narrow/theme views and
  stable reading during a gated live response. Existing basic file-delivery,
  geometry, native root/leaf replacement and historical ownership suites remain
  part of the full validation lane.

The aggregate boundary regressions execute controlled Python helpers in the actual
production sandbox: writes outside `/tmp` fail, `/dev/shm` shares its quota,
concurrent descendants hit pids.max and memory.max, and cancellation, external
runtime expiry (with the Node watchdog clock held), and wait-client failure retire
all cgroup tasks. Gated Host tests keep capacity occupied through process and input
cleanup, reject unknown retirement, and admit the next operation only after success.
The native Artifact browser seam seeds a real DOCX through ArtifactStore using a
fixture-only Cargo example, then exercises the actual HTTP Host, private v5 socket,
native Artifact read owner, digest/reauthorization, converted PDF publication and original
download. Held publication is rejected after native attachment replacement; no
model request is made. No product Artifact write API is introduced.
