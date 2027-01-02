# Execution Protocol and Binding Arbitration

Status: accepted. The current implementation includes binding arbitration,
authenticated local and WebSocket bootstrap, bounded filesystem queries and
mutations, watches, supervised process execution, bounded same-instance
recovery, Client-owned storage and stdio MCP, and streamed Hosted reception.
See [the installation guide](installation.md) for
package contents and startup commands.

## Machine admission in v27

Revision 27 reserves 512 KiB before base64 encoding for one
`ReadBashOutputRange` reply. Only a physically settled text capture can
use this path. The runtime requests the next page after consuming its
predecessor. A 100 MiB log takes 200 exchanges. The 1 MiB frame limit,
control lane, live file reads and raw workflow stdout limits are unchanged.
Upgrade both endpoints together.

Revision 25 adds managed Workspace operations to the machine lane. Upgrade both sides together.

The Client limits template traversal to 4,096 entries and 48 directory
components. The snapshot allows 96 KiB of file paths and 32 MiB of content,
including at most 128 KiB of `rustx.toml`. Publication and deletion require
the expected directory identity and the `user.rustx.workspace` extended
attribute on the destination.

The paired Client authenticates as an execution environment. Its data Hello
reports the Client instance, environment, generation, capabilities, startup
cwd, HOME, browse roots, and User resource root. The private bootstrap names
the machine pair and carries its credentials. The WebSocket route is
`/execution/v11`. Both Unix handshake lanes explicitly reject older revisions.

Each `ReadDeliveryRange` request names either an ordinary file or a Bash
capture. For a live capture, the Client checks the operation key and owning
Conversation on every chunk. Present requires a consistent source revision
throughout the snapshot.

The Server opens a Session context on the pair using a Session ID, generation,
and physical Workspace path. Every production `OpenContext` supplies
`Some(identity)` from Workspace registration, and the Client verifies it.
`ResumeContext` carries no expected identity because it verifies the
identity retained by that original `OpenContext`. After the same Client instance
reconnects, the next dispatch resumes the retained context under its
original generation. Only a successful resume enables the new control
lane for that context. Resume uses the waiting request's remaining time.
The Server rechecks cancellation before dispatch and never replays the
failed exchange. A replacement Client instance requires a new Session
execution generation. Unknown and closed contexts are rejected.
Scoped requests carry the context ID. The context owns processes, stdin and output, mutation tickets, watches,
and MCP and Python state.
The same pair can host multiple contexts. Closing a context cancels and settles
its resources. The control lane continues to carry process, mutation, and
configuration-watch cancellation alongside configuration-watch wakeups
independently of data delivery.

`ListDirectory` and `CreateDirectory` take absolute paths in the authenticated
Client's filesystem and require only the machine pair. Listings contain up to
1,000 directories total. Sorted visible matches come first, and sorted hidden
matches fill the remaining slots. Listings include device and inode, HOME, breadcrumbs, the full
number of hidden matches, and a flag indicating whether the count or byte limit
shortened the result. Filtering runs across the full scan. Directory paths and
entry names use the protocol's UTF-8 JSON strings. Existing Session enrollment
opens its initial context during App Server admission. The Product Host management socket uses
`rustx.product-host.workspace-picker.v4`. The Server persists workspace
registrations by environment and resolves settings and catalog requests on a
shared Client context, including before Session creation. `rustx.toml`,
`AGENTS.md`, and `.agents` remain Client files. Workspace instruction
capture resolves contained links on the Client and watches their dependencies.
Machine enrollment, workspace registration, and Session admission are independent. See the [machine Client ADR](execution-client-machine-model.md).

Workspace Skill verification uses `CheckResourceRevisions` on the Session
data lane with `DirectoryMetadata` and `ReadRange`. Each batch carries at most
32 relative paths and covers at most 2 MiB of file prefixes. The Client checks
the regular file's revision and computes SHA-256 over the same number of raw
bytes read during discovery, including read-ahead. An absent leaf requires an
accessible parent and a missing name. The Client follows no links for either
check. It returns one boolean per path in order. Any unconfirmed path used by
discovery goes through ordinary Client resolution, including link dependencies.
The Server retires a connection that returns the wrong number of results.

Execution protocol revision 28 uses `MachineRequest::Workspace` on the
authenticated machine lane. `Inspect` returns the authored relative paths,
a SHA-256 digest covering the Python omission flag, paths, executable bits and bytes, and the Workspace
configuration for private native validation. The Product Host receives the
paths and digest, existing User source paths and setup warnings. Only plugin
manifests travel with a template. Managed Python tools stay behind.
`Stage` writes reviewed files into a private directory in the selected parent
or the default `workspaces` directory under the Client's User root. It checks
the selected parent's device and inode, the source identity, the review digest
and the staged files. Blank creation uses an empty digest and no source.
`Publish` rechecks the parent, template revision and staged identity before
atomically renaming the directory to its reserved UUIDv7 name
without replacement. A retry verifies the same published identity and digest.
`Delete` moves the selected directory to a private name and verifies its
identity again before recursive removal. A retry can finish that removal.
Session use and registration checks belong to the Server.

The Session upload carrier still uses 64 KiB chunks. The Server claims the
correlated allocation before asking the owning Client context to materialize
it. The `WriteUploadChunk` tree mutation creates a new file at offset zero
and accepts later chunks at the file's exact current length. The Client syncs
files and directory entries before the Server can publish ready receipts.
Forks publish Session-local receipts without any upload requests. After the
last owner leaves the catalog, the Server sends `RemoveUploadBatch` to the
recorded environment with the original Workspace path, directory identity and
canonical UUIDv4. The Client removes only that batch below `.agents/uploads`.
This cleanup can complete while registration removal is pending or
after the registration is gone. The Client syncs the nearest existing parent
before acknowledging completion when the recorded Workspace path is absent
or blocked by a non-directory, or when an upload ancestor is missing. If the
Workspace identity differs, the Client reports that it skipped cleanup. The
Server logs `upload cleanup skipped: workspace replaced` with the batch,
environment, and path, and proceeds with deletion. The
replacement and any moved original directory are left untouched. Transport
and filesystem failures still leave the cleanup pending.

This ADR grounds its decisions in the verified server/client separation
plan `rustx-server-client-development-plan-v1.3-2026-11-16.md`
(SHA-256 `563462bf8da10b626491316b57143e9baeae95d1c5f899d2326e38a4dd90c9bc`)
and in these issues:

- First implementation issue:
  <https://github.com/Caismis/rustX/issues/576>
- Live-instance recovery and re-admission proof:
  <https://github.com/Caismis/rustX/issues/577>
- Hosted, configuration and MCP integration:
  <https://github.com/Caismis/rustX/issues/578>
- Installed-product integration:
  <https://github.com/Caismis/rustX/issues/579>
- Earlier Server/Client groundwork
  (<https://github.com/Caismis/rustX/issues/571>) is still open at this
  base; nothing here depends on it.

Fixed reference commits from the plan (frozen snapshots, not
"current HEAD" claims; only the plan hash above was re-verified): rustX
`d82d7f9b8d9dd4f5064dba8d377103c8c6049d28`, Codex
`ee344ca9458351a6ea102795fa73110ad3ede5dc`, Pi
`22fc026b872b4a7df22ffa94e8fa00b873128054`. EXEC-01 began on
`f0cd4f59d`. The stacked EXEC-03 branch starts at
`5ff54d8327917bca2cdbc9647d7da197afe8beed` on the EXEC-01 branch
after it incorporated EXEC-02.

## Agent Plugin packages (v12)

The `PluginPackages` capability authorizes plugin retain and transfer. User
packages stream from the Server. The bound Client captures Workspace packages
from its authorized collection. A cache hit retains the exact published
package. The Client validates the package reference and lease before launching
a stdio process or reading a retained descriptor.

The supervised stdio process starts in `PLUGIN_ROOT` by default. A `./`
command must resolve inside the package. A bare executable such as `python3`
and its dependencies must be available to the supervised Client environment.
The Client expands `${PLUGIN_ROOT}` and `${PLUGIN_DATA}` once in arguments,
environment values and `cwd`, and supplies both variables to the child.
`PLUGIN_DATA` is writable and stable per Client installation across releases.

Streamable HTTP connects from the Server using the configured URL and literal
headers. `localhost` refers to the Server. Workspace-origin entries use the
Workspace address and redirect policy, which excludes loopback and checks
resolved dial addresses. The endpoint must be reachable from the Server.

## Decision

### Crate and naming boundary

The execution boundary uses these workspace members.

- `rustx-execution-protocol` (`crates/execution-protocol`): the single
  wire definition — identity newtypes, `Hello`, `Admission`, `Reject`,
  `HelloReply`, `ClientRequest`/`ClientReply`, `ReadError`, `DecimalU64`,
  `Bootstrap`, the `Capability` vocabulary, the `transport` record
  framing, and the frozen resource bounds. Both sides serialize these
  exact DTOs; there is no duplicated contract type.
- `rustx-execution-transport` (`crates/execution-transport`): paired
  channel transport, TLS and frame deadlines, shared by both processes.
- `rustx-execution-server` (`crates/execution-server`): a library for
  binding arbitration and local acceptance owned by the Agent Server.
  It is not a new Agent, not a binary, and not a transport deployment.
  It deliberately does not depend on the confined-filesystem crate: the
  Server arbitrates and dispatches, it never touches the workspace.
- `rustx-confined-fs` (`crates/confined-fs`): the physical
  descriptor-relative filesystem primitives — the proven
  `PackageDirectory` and the bounded revision-checked range, metadata,
and directory-page readers —
  factored out of the Agent Server itself so both the runtime and the
  Client share exactly one implementation. No Agent, cancellation,
  store, or process dependency.
- `rustx-execution-client` (`crates/execution-client`): the physical
  Execution Client binary `rustx-execution-client`. Its runtime dependencies
  include the protocol and transport crates, descriptor-relative filesystem
  and document readers, and the physical process supervisor. The production
  dependency tree excludes the Agent Server, canonical store and model adapters.
- The main Agent Server remains the existing `rustx` package. Its
  `package_io` module uses `rustx-confined-fs` for Server-owned files.
  Physical queries on an admitted Workspace use the Client.

The implemented Client supports authenticated local and WebSocket binding,
bounded file queries and tree mutations, conditional writes and edits,
supervised processes, workspace observation, file watches, Workspace
Python, managed output, stdio MCP, Managed Python and bounded User Skill
synchronization. The authenticated Hello advertises the
individual services that this Client implements. The Server checks the
specific capability before dispatch.

### Identities

`SessionId`, `EnvironmentId`, `ClientInstanceId`, `ConnectionId`, and
`Generation` are distinct wire newtypes. A `ClientInstanceId` is one
physical Client process lifetime — it is an identity, never a credential.
A `ConnectionId` is one transport connection — it is never the execution
owner, and the Server generates it fresh per accept (16 bytes of OS
randomness), never taking it from the peer or the transport. `Generation`
is the binding generation: same-instance reconnects keep it, instance
replacement increments it. On the wire a generation is exactly one
canonical positive decimal string — no sign, no leading zero, no
padding, no `u64` overflow — and malformed numeric wire forms are
rejected, never coerced. `DecimalU64` — the wire type for byte offsets —
is the same canonical decimal grammar widened to admit `"0"`, and both
share one parser, so there is exactly one notion of a decimal number on
this wire.

### Record framing (implemented)

`rustx_execution_protocol::transport::{read_record, read_optional_record,
write_record}` is the single synchronous framing for `Read`/`Write`
streams: a 4-byte
big-endian length prefix followed by exactly one JSON DTO. The
`MAX_ENCODED_FRAME_BYTES` bound covers the whole frame, prefix included,
so payloads are limited to `MAX_RECORD_BYTES` (1 MiB − 4). Lengths of
zero or over the bound are rejected from the prefix alone, before any
allocation or body read. Serialization is split from emission:
`encode_record` serializes into a bounded sink that fails at the limit
— no oversized payload `Vec` is ever allocated — and returns an
`EncodedRecord` whose `write_to` emits the prefix and bytes;
`write_record` is the composition. Nothing reaches the wire until the
whole record fits, and a caller that encodes first can fail before
touching the stream at all. Parse and length
errors are static messages that never expose payload bytes.
`read_optional_record` additionally distinguishes the two ends of a
stream: an EOF before the first prefix byte is a clean idle close
(`Ok(None)`), while EOF anywhere inside a record — partial prefix or
partial body — is a truncation error, never a silent end.

### Negotiation (implemented)

The Client opens a pair with a revision 15 Hello. The negotiated identity
belongs to the machine pair. Managed Python and stdio launch carry their
Session context. Terminal process snapshots retain `physical_settlement_proven`,
and recovery after a transport loss requires the same Client instance.

```rust
pub struct Hello {
    pub version: u16,
    pub environment: EnvironmentId,
    pub instance: ClientInstanceId,
    pub generation: Generation,
    pub paths: MachinePaths,
    pub capabilities: BTreeSet<Capability>,
    pub credential: BindingCredential,
}
```

`Binding::reserve(reservation) -> io::Result<(Binding, BindingCredential)>`
fixes the expected environment, Client instance, machine generation and
required capabilities. The binding retains a SHA-256 verifier of the
random credential. The issuer delivers the credential through a trusted
channel.

Both lanes read the revision before decoding the current Hello shape and
return `UnsupportedVersion` for incompatible revisions. For that revision,
they check the credential first in constant time, then the environment,
instance and generation. Data admission validates the Client's reported
absolute paths and checks the capabilities required by the reservation. Recovery
requires the same paths and capabilities. Workspace examination happens
when the Server opens a Session context.

`Reject` carries machine-stable codes only. No reject, error, log, or
`Debug` output echoes a submitted credential or any secret-bearing field.
`BindingCredential` is exactly 32 random bytes as 64 lowercase hex
characters; it is non-`Debug` (redacted), has no `Display`, and malformed
wire forms — wrong length, uppercase, non-hex — are rejected without
echoing the submitted value.

### Paired lanes (implemented)

Admission is always a *pair* of independently authenticated physical
channels to the same binding — never a dispatch owner and a side door.
The first message on each channel is the tagged `PeerHello::{Data,
Control}`.

- **Data half first.** A validated `PeerHello::Data(Hello)` allocates a
  pending attempt: a fresh 256-bit `PairingNonce` challenge (redacted
  `Debug`, only its SHA-256 verifier retained), a unique attempt id, and
  the absolute pairing deadline — the same ~5-second budget the accept
  armed, covering every lane's wait. Issuing a challenge consumes
  nothing: `phase` stays `Reserved` and the attempt is not dispatchable.
- A second authenticated data `Hello` while the binding has a pending
  attempt receives `AlreadyConnected`. Each binding has at most one
  pending attempt and one watchdog.
- **Challenge then store.** The `DataAdmission{admission, challenge}`
  reply goes on the wire before the channel is stored into the attempt.
  A correct nonce can only be learned from that reply, yet scheduling
  lets a `ControlHello` legitimately arrive in the store window — a
  verified nonce with no channel yet *waits* on a per-attempt signal,
  bounded by the attempt's own deadline, never a refusal of the honest
  pair. A wrong nonce never waits and never burns the attempt.
- **The control half commits exactly once.** `PeerHello::Control
  (ControlHello{…identity…, connection_nonce})` re-runs the identical
  identity gate (capabilities excluded), verifies the nonce against the
  pending verifier, and rechecks the data peer's liveness at the commit
  itself — never relying on the watchdog having already won. The
  transition to `Live` happens exactly once under the mutex; the
  control lane's admission delivery is clamped to
  `min(data_deadline, control_deadline)` so a delayed second half can
  never stretch the budget, and a committed pair whose admission cannot
  be delivered is detached with both lanes shut — a binding never stays
  live on a pair the peer does not know it owns.
- **The pending half is disposable.** A watchdog (one bounded thread)
  polls the held lane for peer bytes or a close — either kills the
  attempt and the reservation stays `Reserved` — and exits immediately
  when the attempt settles by commit, discard, or fence (a cancel pipe
  wakes it; it never sleeps on past settlement).
- **`Pending` and `Rejected` are honest outcomes.** The data half's
  accept reports `ChannelAccept::Pending`; the control half commits to
  `Live` or rejects `InvalidPairing`/`AlreadyConnected`. A synthetic
  `Binding::connect` exists only behind `cfg(test)` for pure-arbitration
  tests — the product path never calls it.

### The control lane (implemented)

The control lane is an independently authenticated physical channel —
not tunneled over the data wire, and never a second dispatch owner. The
Client paces a continuous turn loop: each `ControlPoll{sequence,
receipt, health, ready_watches}` carries a fresh nonce, acknowledges the
previously delivered request, and optionally reports up to
`MAX_READY_CONFIG_WATCHES` (256) contexts with pending configuration-watch
events (`ready_watches` is omitted on the wire when empty); the Server's
`ControlTurn{sequence, health, request}` must echo both before its request
counts. Idle polls pace by a bounded period under per-frame deadlines without
busy-spinning. A configuration-watch event wakes the control worker immediately,
and a delivered command's receipt arrives on the very next poll.

- `ControlRequest::{Health{nonce}, CancelMutation{context, ticket},
  StopWatch{context, id}, CancelConfigWatch{context}, Revoke}` map to exact
  `ControlReply` receipts (`Healthy{nonce}`,
  `MutationCancelled{ticket, disposition}`, `WatchStopped{id, disposition}`,
  `ConfigWatchCancelled{context}`, `Revoked`), each verified for the exact
  echo by the `ControlHandle` caller.
- `CancelDisposition::{CancelledBeforeCommit, AlreadyCrossed, Unknown}`
  is the Client's own arbitration: `CancelledBeforeCommit` proves the
  publish never crossed; `AlreadyCrossed` that it had; `Unknown` that
  no live ticket matched — never claimed "cancelled with no effect",
  never retried.
- The command budget is four queued plus in-flight commands. Health
  probes receive `WouldBlock` immediately when full. Cancellation,
  StopWatch, CancelConfigWatch, and Revoke can wait for a slot within the
  original absolute command deadline. A delivered Revoke uses that same
  deadline for its physical settlement receipt. A lost lane leaves an
  admitted Client's settlement unconfirmed unless the binding recorded a
  valid receipt.
- The `ControlHandle` is cloneable and independent of the data
  connection's dispatch lock: health and cancel progress while a data
  write is physically blocked mid-send (proven on both transports with
  capped socket buffers and a real non-draining peer) and while every
  one of the 8 endpoint data permits is held by a live exchange.
- A lost control lane terminates the pair: the binding detaches or
  revokes, both lanes' physical shutdown handles are seized without
  touching the data lock, and no dispatch may start — never an implied
  release or replacement. The Client mirrors it: its control worker's
  RAII fence revokes local commit arbitration and interrupts the data
  channel on *any* exit — protocol violation, EOF, or orderly stop.

### Linearization and lifecycle (implemented)

One mutex is the binding arbitration point: Hello validation, pairing
commit, disconnect, and revocation all linearize under it. The phase
machine is `Reserved → Live → Detached`, plus terminal `Revoked` from
any phase, and `Live` always means a *committed pair* of lanes.

- A failed Hello consumes nothing: `Reserved` stays `Reserved`, `Live`
  stays `Live`.
- While `Live` — or while a pending attempt is negotiating — a second
  data Hello gets `AlreadyConnected`. An environment owns one active data
  lane paired with its control lane.
- `disconnect(connection)` moves `Live → Detached` only for the current
  live pair, seizing both lanes' shutdown handles. Losing either lane
  detaches the pair identically — a stale or foreign disconnect is
  ignored.
- A recoverable transport loss opens a 50-second Server admission window.
  Re-admission requires the memory-only credential derived from the first
  authenticated pairing challenge and launch credential. The new pair must
  match the original reservation and admitted capabilities and gets fresh
  lane identities. The launch bundle alone cannot reconnect. A revoked
  owner, protocol violation or expired window cannot re-admit work.
- The Client retains process records, output cursors, stdin receipts and
  published output across this exchange. Per-lane mutation arbitration,
  descriptor watcher registrations, and configuration-watch subscriptions are
  retired before reattachment; ticket numbers continue monotonically, and
  automatic Workspace configuration watches re-sync and rescan on the
  recovered lane. Old-lane watch hints cannot publish. An
  idempotent release can address an already admitted context on the recovered
  pair. The Client verifies the original context and directory identity before
  accepting cleanup.
- The Client begins physical cleanup after at most 80 seconds from its
  detection of the loss, or on earlier authenticated terminal refusal.
  This timer does not prove cleanup. Existing operation deadlines may
  finish work or shorten the period in which a caller can observe it.
- An idle control poll runs every 100 ms and an ordinary control frame
  expires after 2 seconds. Under bounded worker scheduling, one frame in
  flight and the next poll with its frame deadline give a 4.1-second
  detection-skew budget. Revoke continues to use its absolute command
  deadline. Neither delayed polling nor a failed handshake renews recovery.
- Logical Session deletion closes that Session context to new work. Host
  drain closes admission across the machine pair. A transport loss before
  Revoke or before its receipt keeps the same instance's cleanup admission
  under the fixed recovery window. Host drain accepts cleanup only until its overall
  shutdown deadline. Both pairing and the exact Revoke confirmation check
  that deadline under the binding lock, including receipts from commands
  already in flight when drain starts. The recovered Client returns its
  previously proved physical settlement or finishes the remaining cleanup. The Server
  acknowledges the final control poll before closing the pair.
- The Session recovery owner is written to a private staging file of at
  most 8 KiB, synced, published atomically without replacement and
  directory-synced before first admission. An interrupted publication
  leaves no partial owner for another Workspace to read.
- Workspace admission and removal scan `execution-pending` one entry at
  a time. Every 128 directory entries the blocking worker checks for
  cancellation and continues the same iterator. Non-JSON names count
  toward that checkpoint only. A matching owner blocks admission at once.
  Only an absent directory or successful end of directory proves absence.
  Cancellation, read errors and invalid owners block the operation and
  leave recovery evidence intact. Session checks still use the exact
  hashed name independently of the scan.
- A scan holds a shared lock on the opened directory through its final
  check. Marker publication and both settlement paths take the exclusive
  directory lock before linking or verifying and unlinking a marker.
  A concurrent publication therefore precedes the scan or follows its
  decision. Staging retains its separate publisher lock. Only exact
  binding settlement or a verified independent receipt permits removal.

### Independent Linux local settlement

The `interactive-supervisor client-domain` role owns a Bubblewrap PID
namespace for the local sibling Client. The same Client becomes PID 1.
Before it executes, the trusted init transfers its own pidfd over a private
socket. The host guardian retains that descriptor. Before the launch grant,
a companion watcher acknowledges its own copy of the same descriptor and
then monitors a private socket for guardian loss. The Server holds the only
writer of a separate lifetime pipe. EOF on that pipe lets the guardian
signal the pinned init. If the guardian dies, EOF on the private socket
lets the watcher signal the same init. The Client inherits neither lifetime
channel. Linux finishes teardown, including descendants in other process
groups or sessions, before the pidfd reports exit. The watcher has no
receipt authority. The per-operation supervisor and START and cancellation
gates still run inside the namespace.

While the local Client reconnects, Workspace requests wait up to the local
handshake deadline, including time spent waiting for other callers. At startup
the Server shares one handshake window across callers waiting for the
previous supervisor's receipt. Expiry leaves the fence in place.

The independent helper retains the original private scratch directory
descriptor. After namespace exit it removes that exact directory and
publishes a durable receipt. The receipt authenticates the persisted
reservation, including the Server incarnation, machine recovery key, Client
instance, and generation. The helper's exit, a kill request and signals
to a numeric PID cannot authorize replacement. The binding fence consumes
the proof once. Revoke accepted through the authenticated pair remains a
separate physical settlement path.

A local Client allocates its Managed Python and Workspace mutation staging
directories through the independent watcher. The watcher authenticates the
exact live namespace init and accepts an anchored parent descriptor. The
Client verifies the returned device and inode before using the private
directory. Python stages share the filesystem with the published Store.
Workspace stages share it with the destination's existing parent. A single
mutation stage serves synchronous data requests and is released after its
commit or refusal. Only the existing filesystem publish gate can make
Workspace bytes visible. A write that crosses the gate and loses its
cleanup receipt reports CommitUnknown. Authenticated Revoke closes staging
admission and confirms release once the physical workers settle. After
namespace exit the watcher reclaims the exact outstanding directories before
the guardian can publish settlement. Completed Workspace files and published
Python fingerprints survive that release.

A separately trusted remote deployment host can receive a one-time
settlement grant through `--execution-settlement-grant-out`. The Server
publishes the grant to a new owner-only file outside the Client bootstrap.
Its receipt is valid only for the previous Session, incarnation, Client
instance, generation and Workspace. The deployment owner must retain the
grant outside the Client and its descendants. It may publish the receipt
only after independently proving that its original physical domain and
outstanding writers are settled or isolated. A deployment with no such
owner remains fenced after unconfirmed death.

The grant contains the exact Server `receipt_path` and a 32-byte capability
encoded as `proof_base64`. The trusted host returns those bytes through an
authenticated private transfer. An operator publishes them atomically at
that path as an owner-only regular file. The Server validates the binding's
original persisted verifier and consumes the receipt before replacement
admission on restart. The grant never appears in protocol Hello, ordinary
management authentication or the Client's launch bundle.

The local App Server waits 1, 2 and 4 seconds before attempting successive
replacements. It permits at most three attempts in a rolling 60 seconds,
with backoff reset after five stable minutes. A failed replacement launch
ends that owner. A replacement keeps the Session identity and advances its
generation. A restarted Server establishes a fresh incarnation. Neither
path reissues previous business input or reconstructs a missing outcome.

A killed independent helper, a missing receipt or a scratch identity
mismatch leaves the durable admission fence in place. The independent
receipt covers the Linux process namespace and its private temporary output.
It does not authorize deletion of arbitrary Workspace names or published
Managed Python Store directories. Independently operated remote Clients and
macOS local Clients still require authenticated settlement from their original
owner. A remote provider cannot use a local domain receipt to clear its fence.

### Binding status and bootstrap

- `revoke()` is immediate and terminal; a revoked binding rejects every
  Hello and is never dispatchable again.
- `status()` is observation only. Nothing may dispatch on a snapshot —
  the phase may change before any use — so there is no `dispatchable()`
  predicate to race against.

### Local bootstrap (implemented)

`Binding::reserve_local(reservation, socket_path, bootstrap_path)` returns
the binding, Unix listener and proof of the published bootstrap bundle:

- Both paths must be normalized absolute direct children of an existing
  owner-only private directory (`0700`, owned by the process euid,
  verified without following symlinks). World-accessible or
  foreign-owned locations are refused, so an endpoint or credential can
  never be planted there.
- The socket is bound fresh: a preexisting filesystem entry is an error,
  never silently unlinked.
- The bootstrap file is written `create_new` — never overwriting — as
  exactly one framed `Bootstrap` record, and `fchmod`'d to `0600` so the
  process umask cannot weaken or strengthen it.
- Failed publication leaves nothing: a bound socket path is removed on
  bootstrap-write failure; a partially written bootstrap file is removed
  by the file that created it — a preexisting `bootstrap_path` is
  refused, not deleted.
- Publication retains the proof of what it created: the `create_new`
  file descriptor, the verified parent-directory descriptor, and the
  file name. Teardown — failure cleanup and endpoint `Drop` alike —
  removes the bundle only while `fstatat(AT_SYMLINK_NOFOLLOW)` through
  that descriptor still proves the same type, device, and inode; a
  replaced, symlinked, FIFO, or identical-bytes foreign file at the
  path is preserved untouched, and no pathname is ever reopened, so a
  FIFO replacement cannot block drain.
- The published `Bootstrap` carries the socket path, protocol version,
  environment, Client instance, machine generation, and credential. The
  Client advertises the capabilities its build implements during admission.

`Binding::accept_local(stream)` performs the handshake on one accepted
`UnixStream` under the shared `transport::DeadlineStream` wrapper:

- One absolute deadline is armed once at accept entry —
  `Instant::now() + LOCAL_HANDSHAKE_TIMEOUT`, the single shared 5 s
  constant owned by `rustx-execution-protocol::transport` — and covers
  the entire handshake: the Hello read and parse, arbitration, the
  admission write, and restoring blocking mode at `finish()`. It
  is an absolute deadline, not an inactivity timeout: `DeadlineStream`
  runs the stream nonblocking for the handshake's duration — every
  I/O is attempted directly and a `WouldBlock` waits in `poll` for
  at most the *remaining* budget, re-checking the deadline after each
  I/O and each wait, so a stalled or trickling peer consumes the same
  fixed budget and never re-arms it per byte or per record. Socket
  timeouts are deliberately not the mechanism: `poll` readiness alone
  never ends a record — `POLLHUP` is answered by a real `read`, so a
  peer that closes immediately after delivering the final frame still
  drains buffered bytes and then reports honest clean EOF, which a
  `setsockopt` on an already fully closed socket cannot express on
  every platform.
- The deadline is re-checked inside the binding mutex immediately
  before the `Reserved → Live` commit: a peer that lets it expire
  during arbitration gets `TimedOut` and the binding stays `Reserved`.
- The connection identity is generated fresh per accept from OS
  randomness.
- The reply is the typed `HelloReply` (`Result<Admission, Reject>`)
  written as one framed record.
- On success the committed connection returns as `LocalConnection`,
  an RAII guard whose drop disconnects the binding; if writing the
  admission or restoring blocking mode fails, the committed connection is
  disconnected and the stream shut down — a binding never stays live on
  a connection the peer does not know it owns, and never keeps a peer
  whose post-handshake blocking mode could not be restored. `finish()`
  restores blocking mode only on success; a failed handshake
  stream is shut down still nonblocking.
- `LocalConnection` exposes only typed, Server-initiated exchanges —
  `ping()` (`Ping`/`Pong`), `read_range(...)` (`ReadRange`/`Range`),
  `read_office_preview_range(...)` (`ReadOfficePreviewRange`/`Range`),
  `entry_metadata(...)` (`GetMetadata`/`Metadata`),
  `directory_page(...)` (`ReadDirectory`/`Directory`),
  `read_lines(...)` (`ReadLines`/`Lines`),
  `read_document(...)` (`ReadDocument`/`DocumentPage`), and
  `write_file(...)` (the `PrepareWrite`/`CommitWrite`/`AbortWrite`
  sequence), and
  `edit_file(...)` (`PrepareEdit` sharing the same ticketed
  commit/abort) — never a raw
  message path. Each first consults the capabilities the peer actually
  advertised in its Hello: a connection that never claimed `ReadRange`,
  `ReadOfficePreviewRange`, `DirectoryMetadata`, `TreeMutations`, `ConditionalWrite`, `ConditionalEdit`,
  `ReadLines`, or
  `DocumentPages` gets
  `io::ErrorKind::Unsupported` and
  no request is written. Every exchange serializes the request with
  `encode_record` *before* the gate, so an unencodable request fails
  without touching the binding or the wire, then re-acquires the binding
  mutex to prove this connection is still the live one before a byte is
  written: a revocation or detach that wins the mutex first denies the
  exchange outright, so no request can race past a revoke. Exactly one
  request is sent and exactly one reply consumed; a `Range` reply is
  trusted only after its base64 encoding fits the encoded-length bound
  before decoding and decodes within the requested bound, its offset
  echoes the request, its `next_offset` continues the delivered bytes
  exactly (which must then fill the bound) without overflow, and its
  stamp checks out: the revision is a 64-character lowercase-hex
  SHA-256 stamp matching any expected revision, the identity is a
  bounded `dev:ino` pair of two canonical decimals, and the stamped
  size agrees with the delivered range — offset and end may not pass
  it, `next_offset` is present exactly while the end stays short of
  it, and a continued reply must have filled the bound. A transport
  failure, truncation, unexpected reply type, malformed `Range`, or
  offset overflow retires the stream —
  `usable` is dropped, the binding is disconnected, and the socket is
  shut down; it is never reused with a reply accounting that cannot be
  trusted.

### WebSocket transport (implemented)

The shared `rustx-execution-transport` crate carries every record the
same typed way on both channel kinds: `RecordChannel::{Unix, WebSocket}`
sends exactly one bounded `EncodedRecord` per WebSocket binary message
and decodes it through the same `decode_record_body` JSON bound as the
Unix length-prefixed frame — identical `MAX_RECORD_BYTES`, identical
serde, identical application semantics. The WebSocket RFC 6455 framing
and TLS record layer are transport mechanics only; they carry no
protocol meaning and are not a substitute for the independent
control/backpressure work still tracked under T11 — RFC ping/pong does
not discharge it.

The Execution Client validates the bootstrap URL before any connect. It
requires `wss://`, a literal IPv4 or bracketed IPv6 address, and the
exact `/execution/v11` path. The directory-page entry limit has a distinct
wire error from a permission denial or revision conflict. A port may be
omitted to use 443. Userinfo,
queries, fragments, hostnames, and non-ASCII or overlong URLs are refused.
TLS verifies the certificate and IP SAN before the HTTP upgrade on both
lanes. The upgrade rejects a wrong path and browser `Origin` headers.

`Binding::reserve_websocket(reservation, listen, advertise, bootstrap_path,
public_url)` binds `listen` — any numeric IP, including a wildcard — and
publishes `wss://<advertise>:<bound port>/execution/v11`. `advertise` is
the address a Client dials and the IP SAN of the fresh certificate the
direct reservation generates; it defaults to the listen IP and is
required when the listener binds an unspecified address. Port `0`
selects an ephemeral port. The base64 DER certificate travels in the
owner-only bootstrap and is the Client's only trust anchor for the
reservation. With `--execution-public-url`, the Client validates the
operator's public ingress using WebPKI and, optionally, `--tls-ca-file`.
That listener is cleartext, so it must bind a loopback address; the
operator must secure the hop from that ingress to the listener. The Server authenticates the Client Hello and
ignores proxy headers. Restrict ingress access to provisioned Client
hosts and enforce per-source connection limits before forwarding,
including upgraded WebSockets. Initial pairing and same-instance
recovery share the Server's handshake slots, which are allocated
before Hello authentication. Unrestricted ingress can exhaust those
slots and delay recovery past its deadline. Both modes publish the
bundle through the same `create_new`, `0600` discipline as Unix.
An environment owns either a Unix or a WebSocket listener. A colliding
Session claim reuses its admitted context or is refused. The environment's
machine pair serves every Session it admits.

`admit_websocket_stream_deadline` runs the identical Hello/admission
arbitration on an accepted TCP stream: credential first, then protocol
version and identity, one absolute deadline from upgrade through
admission, and one live connection at most. The App Server's remote accept loop is bounded
(at most four concurrent upgrades) and keeps accepting after failed or
malformed upgrades until drain. Each accepted peer
carries the absolute deadline armed at accept time, so a flood of
queued upgrades cannot outlive it, and the loop settles in-flight
workers under a bounded wait. A reconnect uses the existing binding and
never creates a replacement Client instance.
Revocation shuts a duplicated raw `TcpStream` — independent of any
writer lock — which wakes a blocked WebSocket read exactly the way the
Unix `shutdown` does. Close semantics mirror the Unix contract:
`receive_optional` returns `Ok(None)` only for a genuine RFC 6455
Close frame (the analogue of clean TCP EOF between records); a
reset-without-close or a truncated frame mid-message is a transport
error, never a silent end — the same distinction
`read_optional_record` draws for the Unix stream.

Teardown fences before it closes: the binding is marked `Revoked` and
its duplicated shutdown handle seized in one atomic step under the
binding lock — new admissions die at the gate immediately — and no
registry, slot, or residency lock is ever held while network work
runs. An idle stored connection then earns the orderly close: the
Close frame is sent and flushed under a bounded teardown budget and
the transport is shut down, never waiting for the peer's answering
Close. A busy exchange, an in-flight handshake, or a committed stream
not yet stored is interrupted by the seized handle's raw shutdown
instead, so a stuck peer can never stall a fence or a drain;
revocation and protocol failure close abruptly by the same design.

`rustx app-server --execution-ws-listen IP:PORT --execution-bootstrap-out
/private/dir/bundle` publishes machine enrollment without a Session. The
operator can additionally supply `--execution-advertise-ip IP` or
`--execution-public-url wss://…/execution/v11`. The Server keeps serving
management while the listener waits. The operator provisions the bundle
and any TLS CA privately and starts `rustx-client --binding-file …` on the
execution machine. The installed `rustx web` entry point accepts the same
remote enrollment options. An optional `--execution-session SESSION` opens
an existing Session context on the admitted machine.

### Workspace confinement and range reads (implemented)

The physical filesystem discipline lives in `rustx-confined-fs`, factored
out of `rustx` — the same `PackageDirectory` the Agent Server's package
I/O was built on, not a parallel implementation. A root is opened once,
component by component from `/` with `O_NOFOLLOW | O_DIRECTORY`, and held
by descriptor; every retained ancestor identity is re-verified before
each operation so a replaced directory is detected, never silently
followed. `child` accepts exactly one normal component (or `.`), `names`
bounds listings, `contains` proves descent by identity, and `file`
resolves a path whose components are all normal, descriptor-relative
with no symlink traversal — there is no way to address `..`, an
absolute path, a non-normal component, or a special file.

`rustx_confined_fs::read_range` is the bounded revision-checked read the
Client serves: `max_bytes` must be within `1..=limit` (the Client's
limit is `MAX_RAW_CHUNK_BYTES`, 64 KiB; the root runtime keeps its own
`CHUNK_BYTES`), the file is opened through the caller's no-follow
opener, its `FileMetadata` revision is stamped, the read seeks to
`offset` and takes at most `max_bytes` — never a whole-file load — then
the descriptor metadata and a freshly re-opened path's metadata must
equal the pre-read stamp or the answer is a conflict, never unverified
bytes. A supplied `expected_revision` likewise conflicts instead of
serving a newer file. `FileMetadata`/`FileChunk` keep their established
serde names and `schemars` schemas; the root crate re-exports them
rather than duplicating the business types.

On the wire the operation is `ClientRequest::ReadRange { relative_path,
offset: DecimalU64, max_bytes: u32, expected_revision: Option<String>
}` answered by `ClientReply::Range { data_base64, offset, next_offset,
metadata }` or `ClientReply::Error { kind }` with the stable
`ReadError` codes `invalid`, `denied`, `not-found`, `conflict`,
`invalid-utf8`, `unsupported-document`, `document-too-large`,
`document-decode-failed`, `no-text-layer`, `unavailable` — no raw
paths, parser messages, or payload details cross
back. `metadata`
is a `FileStamp { size: DecimalU64, revision, identity,
modified_at_ms }`: the source descriptor of the file the bytes were
read from, projected from the same `FileChunk.metadata` the confined
read already verified — the Client performs no second stat for the
reply, and a nonregular result is denied rather than stamped. The wire
file type is implicitly regular; `Range` never describes another kind.
The Client validates `relative_path` to normal components only and
enforces `1..=64 KiB` before touching the filesystem.

`ReadOfficePreviewRange` requires its own capability. It names the original
DOCX or PPTX file using the same Client paths as tool reads. The Client checks
the source on each request and serves up to 704 KiB of its rendered PDF per
`Range` reply. Offsets, size and identity describe the PDF. The revision and
modification time describe the source. After the first chunk, the caller must
supply the source revision and check that the PDF identity and size stay
constant. A missing cached rendering on continuation returns `conflict`.

The two query operations share the same exchange discipline.
`ClientRequest::GetMetadata { relative_path }` is answered by
`ClientReply::Metadata { metadata: EntryStamp }` — an `EntryStamp`
pairs the `FileStamp` descriptor with an explicit `EntryKind`
(`regular-file`, `directory`, `symlink`, `other`), stamped by
`fstatat` with `AT_SYMLINK_NOFOLLOW` through the retained
`PackageDirectory` so a leaf symlink reports itself, never its target.
`ClientRequest::ReadDirectory { relative_path, offset: u32,
limit: u32, expected_revision, skip_hidden }` is answered by
`ClientReply::Directory { revision, entries, next_offset, skipped }`: at most `limit` (never more than
`MAX_DIRECTORY_PAGE_ENTRIES`, 128) `PageEntry` records carrying a
sorted name plus its own `EntryStamp`, a directory `FileStamp`
revision for the expected-revision check, and a continuation cursor
that is exactly `offset + entries.len() + skipped` while a full page is
consumed. Only Skill discovery may request hidden names be skipped. Those
names still count toward both the cursor and the page budget. An empty
`relative_path` names the workspace root. Every other path is validated to
normal components, intermediate symlinks are refused, and the Server
side applies the same name discipline on the reply: strictly
increasing single components of at most 255 bytes each — never `/`,
`.`, or `..`, while control characters remain ordinary literal name
data on both DTO sides, matching the established product listing
contract — plus valid stamps. The Client selects the requested range
in raw name order using bounded scans and checks the directory revision
across those scans. The page may end at `u32::MAX` only at EOF. If the
cursor cannot represent the range, the Client reports `directory-entry-limit`.
The Client reports `invalid` for any non-UTF-8 name it would have to emit.
Malformed replies — wrong cursor,
unordered or illegal names, bad stamps — retire the stream and detach
the binding exactly like a malformed `Range`.

`ResolveResourceEntry` is used by Workspace Skill discovery. The Client
resolves at most 32 links under the admitted directory using descriptor-relative
metadata and link reads. Broken, cyclic and external targets are treated as
missing. The reply carries the verified physical path relative to the
admitted Workspace, its entry stamp and whether resolution crossed a link.
Ordinary environment queries and file tools use their no-follow operations.

### Logical text pages (implemented)

`ClientRequest::ReadLines { relative_path, offset: DecimalU64,
limit: Option<DecimalU64>, expected_revision: Option<String> }` is
answered by `ClientReply::Lines { metadata: FileStamp, text,
total_lines: DecimalU64, shown_lines: u32, end: LineEnd }` or a typed
`Error` — the bounded logical-text page the native Read tool projects,
scanned physically by the Client under its workspace view. The file
must be a leaf — never the root — and the offset is 1-based with any
`limit` nonzero; both are refused `invalid` before touching the
filesystem.

One scanner owns the contract on both sides: `rustx_confined_fs`
`scan_text` streams the source in fixed blocks — the file never lands
in memory — with at most the three tail bytes of an incomplete UTF-8
sequence carried between blocks. It validates UTF-8 across the
*whole* source, including bytes after the requested page (a rejected
page never hides an invalid tail; the wire code is `invalid-utf8`,
a semantic refusal that never retires a healthy connection), counts
every byte and `'\n'`-element — the trailing empty line included — and
stages only the bounded output prefix and the current bounded line: a
giant line is counted, never allocated. `text` is the shown elements
joined by `'\n'` — at most `MAX_TEXT_BYTES` (50 KiB) — `total_lines`
is the whole source's `split('\n')` count, `shown_lines` the shown
element count (up to `MAX_TEXT_LINES`, 2000, counted elements plus
one when a complete page keeps the trailing empty), and `end` is the
`LineEnd` mirror of the scanner's stop reason: `complete`,
`requested-limit`, `line-limit`, `byte-limit`,
`first-line-too-large` (the first selected line's full byte length),
or `offset-past-end`. The wire `MAX_TEXT_BYTES`/`MAX_TEXT_LINES`
constants are the wire policy the Client hands the scanner — one
policy, no duplicate bound.

Like every physical read, the file is stamped before the scan and
proven unchanged after it — the retained descriptor plus a freshly
opened path — or the answer is `conflict`, never unverified text; a
supplied `expected_revision` conflicts instead of serving a changed
file. On the Server side the reply is verified before trust: the
stamp, the nonzero `total_lines`, `text` within the byte bound whose
`'\n'`-split reproduces exactly `shown_lines`, `end` consistent with
the request and the page's own accounting, and every count bounded
by the stamped source size. A malformed or untruthful `Lines` reply
retires the stream exactly like a malformed `Range`.

### Structured document pages (implemented)

`ClientRequest::ReadDocument { relative_path, offset: DecimalU64,
limit: Option<DecimalU64>, expected_revision: Option<String> }` is
answered by `ClientReply::DocumentPage { source: FileStamp,
logical_bytes: DecimalU64, text, total_lines: DecimalU64,
shown_lines: u32, end: LineEnd }` or a typed `Error` — the same
complete-line page contract as `Lines`, projected over the decoded
Markdown of a whitelisted structured document (`.pdf`, `.docx`,
`.xlsx`, `.pptx`). There is no caller-supplied MIME type or URI on the
wire: the Client chooses the decoder by extension against the one
rustX whitelist — the same `rustx-document-reader` classification,
`MAX_DOCUMENT_SOURCE_BYTES` acquisition bound, and parser policy the
native Read tool runs — and every other extension is the distinct
`unsupported-document` refusal, never conflated with a missing
capability or a parser failure.

The document is opened no-follow, stamped before acquisition, and
refused `document-too-large` when the stamped size exceeds the
32 MiB source bound — before a single byte is read or a parser step
runs. The bounded acquisition is capped at the stamped size (a file
that keeps appending can never stretch the decode) and must observe
exactly the stamped byte count; a shrink mid-read is `conflict`. The
decoded Markdown then pages under the same `PageLimits` the plain
text scan uses, and the retained descriptor plus a freshly opened
path must still name the decoded source or the answer is `conflict`
— an unstable or corrupt source never leaks a page. `source` stamps
the physical document; `logical_bytes` reports the decoded Markdown
length, independent of the compressed source's size. A parser
rejection is `document-decode-failed`; a document with no
extractable text layer is `no-text-layer` — OCR and image inference
never substitute, and parser messages never cross the wire.

The decoder's own policy constants live in `rustx-document-reader`
(which cannot depend on the protocol crate); the wire policy —
`MAX_DOCUMENT_SOURCE_BYTES` and `MAX_DOCUMENT_LOGICAL_BYTES` (64
MiB) — lives in this crate, and the Client proves the identity at
build time. On the Server side the reply is verified before trust:
the `source` stamp, the source and logical bounds, and the shared
complete-line accounting every `Lines` reply answers to — with
`logical_bytes` playing the source-size role. A malformed or
untruthful `DocumentPage` retires the stream exactly like a
malformed `Range`; a typed semantic refusal never does.

### Conditional writes (implemented)

There is no raw write request. `ClientRequest::PrepareWrite {
relative_path, expectation, data_base64 }` carries the strict
relative path, a typed `WriteExpectation` — `Current` retains whatever
the leaf currently is (the pre-authorization object an Agent holds
across its permission gate, never itself a permission to publish),
`Absent` is create-only, `Revision` requires the exact current stamp —
and the whole payload — base64, length checked before decode, decoded
bound `MAX_RAW_CHUNK_BYTES` — answered by `ClientReply::WritePrepared {
ticket, original }`. A payload over `MAX_RAW_CHUNK_BYTES` transfers as
`ClientRequest::BeginWrite { relative_path, expectation, total }`
followed by `WriteChunk { ticket, offset, data_base64 }` records at
deterministic absolute offsets — a foreign ticket, gap, or overrun is
`invalid`. `MAX_WRITE_BYTES` is 16 MiB per ticket. Chunking lets
large Workspace resource writes use bounded records while keeping the
complete planned payload in Client memory until the commit grant. The
Client issues `DecimalU64` tickets monotonically from `1` per context.
A context can hold eight preparations and reserve 16 MiB of payload
memory. An inline write reserves its declared size. An edit reserves one
64 KiB transfer buffer. All contexts on the machine pair share a 64 MiB
budget. A single context can consume at most one quarter of that budget.
A full map or budget returns `busy`. Commit, abort, context close and
lane reset release the reservations.
`ClientRequest::CommitWrite { ticket }` and `ClientRequest::AbortWrite
{ ticket }` act only on the exact live ticket — a zero, foreign,
stale, or repeated ticket is a stable `invalid` and leaves the live
preparation untouched. A commit
answers `ClientReply::Written { ticket, metadata }` carrying the
published descriptor's stamp, or `ClientReply::CommitUnknown { ticket
}` when publication may have crossed but the completion is unknowable;
an abort answers `ClientReply::WriteAborted { ticket }`. The Server
trusts a `Written` receipt only when its stamp is valid *and* its
`size` equals the exact submitted byte count — a receipt describing
different bytes cannot prove the publish, so it reports the unknown
outcome and retires like any other post-commit violation.

The Client implements the sequence on the shared
`rustx-confined-fs` kernel: `WriteTarget::prepare` retains the exact
target descriptor — plus, for a target below missing components, the
deepest existing ancestor and the missing interior names — and the
verified original stamp without mutating the named file. The ticket
holds inline write bytes in Client memory or an edit result in an
anonymous file. Neither creates a workspace name before authorization.
After the grant, `stage` writes
the payload into a private `O_EXCL` `0600` sibling
`.rustx-write-{uuid}` under the retained parent — or, for a missing
subtree, builds the interior directories and leaf under a private
owned sibling staging directory, then `renameat` publishes the whole
subtree into the first missing name — and `StagedWrite::publish`
re-verifies the chain and the leaf stamp at the retained descriptors
before `linkat`/`renameat` crosses — the check and the publish are
honest pre-commit verifications, never a claimed CAS; external
writers can still rename between them. The private staging mode is a
best-effort same-euid privacy measure, not a sandbox: it does not
protect against an arbitrary malicious process running as the same
uid. Abort and failure cleanup removes only the owned private stage —
a foreign replacement under the staging name is never deleted. The Server side keeps
the same `LocalConnection` locked across prepare, the caller's
`authorize` gate run on the verified prepared `original`, and the
commit or abort dispatch — the path is never reparsed or reopened.
Once the first commit byte is attempted, a transport failure,
malformed reply, or mismatched ticket retires the stream and returns
an `io::Error` wrapping `rustx_execution_server::WriteOutcomeUnknown`
— the published state is unknowable and the operation is never
retried; an explicit well-formed `CommitUnknown` for the live ticket
maps to the same error *and* retires the connection: the publish may
have crossed, the ticket is consumed, and no later accounting from
that peer can be trusted. The `WriteOutcomeUnknown` marker downcasts through
`error.get_ref()`. A binding revoked after the prepare but before the
commit is dispatched gates the commit frame out entirely — the revoke
shuts the retained duplicate stream down, the idle Client exits on
EOF, and its dropped write state cleans the unpublished stage.

Inside the Client, the crossing itself arbitrates against the control
lane: `StagedWrite::publish_with_gate` runs every pre-crossing
verification first, then hands the one `linkat`/`renameat` (or subtree
`NOREPLACE` rename) closure to the caller's gate, which runs it under
the per-ticket arbitration lock. `Crossed` is recorded iff the syscall
physically succeeded — a `CancelMutation` that parks on that lock mid-
crossing receives the true post-syscall answer, a cancel that reached
the cell first means the crossing never runs, and a failed crossing is
never `AlreadyCrossed`. Revocation is checked under the same lock, so
a reported `Revoked` linearizes against every in-flight gate; a commit
parked between grant and gate is fenced, not silently crossed. On the
Server side, `LocalExecutionEndpoint::commit_prepared` arms the
invocation's cancellation listener the moment the commit frame hits
the wire and forwards `CancelMutation` on the paired control lane —
an independent physical path the data exchange cannot jam — retaining
the watcher until physical settlement.

### Conditional edits (implemented)

`ClientRequest::PrepareEdit { relative_path, expectation,
replacements }` reuses the same ticketed publish kernel as a write —
it is a first phase only, never a second mutation path. The Client
retains the exact named target with `WriteTarget::prepare` (the
expectation is `Revision` or `Current`: an edit always names an
existing original, so `Absent` is malformed). `WriteTarget::with_original`
checks the retained descriptor, ancestor chain and named revision before
and after preparation. The Client scans the stamped length in 64 KiB
chunks, carrying partial UTF-8, CRLF and anchor suffixes across reads.
The Client matches every edit against one snapshot, trying exact text before
Unicode and whitespace normalization. It verifies uniqueness, disjoint ranges
and a changed result before writing once. Original BOM and untouched line endings
survive the write. The ticket owns the prepared output and reserves one transfer
buffer. Abort or owner loss drops the file. Commit checks the prepared
file stamp around the copy into the private publication stage and checks
the target revision again before the shared publish gate. The temporary
filesystem and destination must both have space for the result.

`ClientReply::EditPrepared { ticket, original, published_size }`
reports the verified source stamp and the exact planned byte count.
`ClientReply::EditRefused { reason }` carries only the stable typed
`EditRefusal`. The Client discards any temporary output on refusal.
For a large batch, `BeginEdit` reserves the same target and returns a
`WritePrepared` ticket. The Server sends the JSON array in sequential
`WriteChunk` frames. `FinishEdit` checks the UTF-8 byte count before the
Client plans the batch. Only `EditPrepared` allows a commit. Frame sizes
limit each transfer. The number and total size of replacements can exceed
a single frame. A failed match identifies the offending edit.

`LocalConnection::edit_file(relative_path, expected_revision,
replacements, authorize)` runs the identical shape as `write_file`
under `Capability::ConditionalEdit`: one absolute deadline armed once
covers the prepare exchange, the authorization window, and the commit
or abort — it is never rearmed. The `original` stamp must echo the
exact expected revision and `published_size` must be feasible even
allowing for CRLF expansion. A typed `EditRefused` projects to a `RefusedEdit`-downcastable
error while the connection stays live; a refusal whose indices or
shape contradict the request retires it. Commit and abort are the
shared `CommitWrite`/`AbortWrite` frames, and a correctly-ticketed
`CommitUnknown` or any malformed postcommit reply retires the
connection with `WriteOutcomeUnknown` — a possibly-crossed publish is
never an ordinary retryable denial.

The native Write and Edit tools route their physical operations
through this path: the Agent binds a `BoundMutationTarget` during
preflight — the logical interpreted path plus the ticketed
`PreparedMutation` — classifies permission against the *logical*
workspace path the Client proved, and the executor commits or aborts
the exact ticket. A denied or cancelled preflight aborts the ticket
explicitly; a dropped owner arranges bounded cleanup without blocking
async code. No Server-local physical mutation remains for these
tools.

`rustx-execution-client --binding-file PATH` is the
physical Client:

- The credential stays in the binding file. The Client captures its
  startup cwd, HOME and User resource root once before pairing.
- The Client rejects an unsupported bootstrap version before opening
  the socket.
- The bootstrap file is opened `O_NOFOLLOW | O_NONBLOCK`, then proven to
  be a regular file, singly linked, euid-owned, and exactly `0600`.
  The direct parents of both the binding file and the socket path must
  be non-symlink owner-only `0700` directories owned by this euid — a
  spoofed endpoint cannot be reached. The socket path itself must exist
  as a real socket, not a symlink.
- The file must contain exactly one framed record — trailing bytes are
  corruption — and all errors are static redacted messages.
- When the Server opens a Session context, the Client opens the workspace
  with `PackageDirectory::open`. The context retains the root descriptor
  for confined Session operations.
- Before the Hello — and therefore before the credential — is sent, the
  connected peer's euid must equal this process's euid (`SO_PEERCRED`
  on Linux, `getpeereid` on macOS): a socket planted by another user
  never sees the credential.
- The credential exchange runs under the same `transport::DeadlineStream`
  budget the Server enforces: one absolute deadline armed once on the
  established socket (`Instant::now() + LOCAL_HANDSHAKE_TIMEOUT`),
  covering the Hello write, the `HelloReply` read, admission
  verification, and `finish()` restoring blocking mode before the client
  enters its serving loop — never re-armed on a partial record.
- The Hello advertises `version: PROTOCOL_VERSION` and the capabilities
  implemented by this Client, including `BrowseDirectories`.
- The data and control replies confirm the same `MachineAdmission`.
  The Client checks the pair's version and identity before dispatching
  machine requests. Session operations use the context named by
  `MachineRequest::Session`.
- The client then serves only typed requests until a clean EOF before a
  record ends it: `Ping` → `Pong`, `ReadRange` answered through the
  retained `PackageDirectory` via `rustx_confined_fs::read_range`,
  `GetMetadata`/`ReadDirectory` answered through its
  `entry_metadata`/`directory_page`, `ReadLines` answered through the
  retained `PackageDirectory` and the shared `scan_text` scanner,
  `ReadDocument` answered through `rustx-document-reader` — the same
  whitelist, bounded acquisition, and parser policy as the native
  Read tool. `Search` uses [native search](#native-search) and
  `PrepareWrite`/`CommitWrite`/`AbortWrite` answered through the
  `WriteTarget`/`StagedWrite` kernel by the per-connection `Writes`
  owner. EOF
  after a successful handshake never permits the credential file to be
  replayed: the binding is `Detached` and the Server answers
  `RecoveryRequired`.

### Native search

The Execution Client owns traversal, pattern matching and output capture.
`SearchSpec` selects Find, Grep or Ls. The Server supplies the authorized root
and a positive result count. Neither path interpretation nor ignore rules depend
on a Server checkout or an installed shell command.

Find matches basenames recursively unless a slash selects root-relative paths.
It uses smart case. Find and Grep respect ignore rules and include nonignored
hidden entries. Grep takes matches and context from the same source read. Ls
returns one directory in case-insensitive order and marks directories with `/`.

`ClientReply::SearchPage` distinguishes the selected match count from the
preview. Only an observed extra match sets `hit_limit`. Context does not count
toward the match limit. `byte_limit` and `short_lines` describe display clipping.
The Client captures the complete selection before clipping and reports the
publication outcome in `full_output`. An interruption sets `incomplete`, even
with no verified matches. The model can narrow its query or raise its limit.
There is no model continuation cursor.

### Session-bound tree mutations

`TreeMutations` negotiates one `MutateTree` exchange for directory creation,
removal, and copy. The Server admits the caller and translates both copy
paths against the same exact Session Workspace. The Client refuses an
empty mutation target, interior dot components and no-follow traversal
violations. Recursive operations have a depth bound of 32 and a total
visit bound of 4,096 entries. Copies stream at most 256 MiB through the
confined-fs file publication kernel.

Every successful `mkdirat`, `unlinkat` and file publication crosses under
the Client's generation grant. Revocation fences later changes. Success
answers `TreeMutated`. An ordinary error means no named change crossed.
Partial changes or a failed post-publication check answer
`TreeOutcomeUnknown`. A lost or invalid receipt after admission also
returns `OutcomeUnknown` to the App Server caller and retires the pair.

### Session-bound file observers (UI `fs/watch`)

With `FileWatches`, `WatchRequest::Register` retains a file or directory
descriptor under the authenticated Session's confined Workspace for UI
`fs/watch` subscriptions. Registration has a Server-created incarnation and
checks the native source identity before and after attaching.
`WatchRequest::Poll` returns a coalesced, source-relative delta of at most
`MAX_WATCH_HINT_PATHS` (16) paths and `MAX_WATCH_HINT_BYTES` (16 KiB) of
escaped path bytes. Each Client binding holds at most `MAX_WATCHES` (32)
descriptor observers. An unavailable or changed identity starts retirement. A
poll that has yet to obtain native cleanup proof returns `Retiring` for the
exact watch identity. The Client retains its slot while native cleanup is
pending, and the final retired resync hint confirms slot release.

`StopWatch` uses the independent control lane. Its exact keyed receipt
distinguishes physical cleanup from an unknown result. A detached or
revoked Client stops its native observers before reporting clean exit.
The App Server retains connection-local notification ownership and fences
stale hints from a prior incarnation when a UI ID is reused.

### Event-driven configuration watches (v19)

Bound workspace configuration watching uses the separate `ConfigWatch`
contract rather than descriptor-pinned `WatchRequest` slots. `Machine` owns
one shared `ConfigWatcher` backed by a single native `notify` watcher. It
filters non-mutating events before acquiring registry locks, matches events
against both requested and canonical paths, falls back to the nearest existing
ancestor for missing roots with component promotion as directories appear, and
shares native registrations across eligible sessions by reference count keyed
on `(AuthorizationScope, actual_path)` and effective recursion mode.

- `ConfigWatchRequest::Sync { watches }` idempotently reconciles a Session
  context's watched `ConfigWatchSpec { path, recursive }` list up to
  `MAX_CONFIG_WATCH_SPECS` (256) workspace-relative entries. An empty list
  unsubscribes the context and releases its registrations. The Client replies
  with `ConfigWatchReply::Synced { complete }` or `ConfigWatchReply::Refused { kind }`.
- `ConfigWatchRequest::Drain` atomically drains the context's coalesced
  `ConfigWatchBatch { changed_paths, resync_required, coverage_lost }` (at most
  `MAX_CONFIG_WATCH_PATHS` (64) paths and `MAX_CONFIG_WATCH_BYTES` (16 KiB) of
  escaped path bytes) and rearms future control-lane wakeups. Overflow or
  backend rescan sets `resync_required = true`. Native watch rebind/downgrade
  failure or backend error sets `coverage_lost = true` (along with
  `resync_required = true`) so the Server invalidates `Complete` coverage and
  repairs the missing native watch via `ConfigWatchRequest::Sync`.
- `ControlPoll.ready_watches` delivers up to `MAX_READY_CONFIG_WATCHES` (256)
  context IDs per control poll to wake subscribed `SessionRuntimeManager`
  observers through `ControlHandle` without blocking the control lane.
- `ControlRequest::CancelConfigWatch { context }` tears down the context's
  configuration-watch subscription on the control lane and returns
  `ControlReply::ConfigWatchCancelled { context }`. Disconnect clears all
  active subscriptions.

### Authenticated connection is not readiness (frozen)

`Admission` proves authenticated connection ownership only. It does not
report workspace, configuration, MCP, Python, or resource-discovery
readiness, and it does not grant dispatch. Those are separate facts with
separate later reports; nothing may collapse them into one `Ready`.
Connected means connected — never "environment ready".

### Credential delivery (frozen contract)

Credentials are server-issued high-entropy secrets, distinct from ordinary
App Server management tokens. The local channel is the owner-only
bootstrap file above (0600 inside a 0700 owner-only directory). Remote
deployment wires equivalent secrecy and the Client verifies the Server's
TLS identity. Credential revocation and replacement retire the old
binding's dispatch rights — authentication is not a one-time handshake
grant, and the binding verifies on every connect rather than trusting a
past handshake. The launcher arguments and identity persistence fields
are fixed by the layer that ships the launcher; the owner-only
requirement is fixed now.

## Frozen resource bounds (PR1)

These values are the registered bounded-resource constants
(`rustx_execution_protocol::*`); implementations may not exceed them and
no second set may exist.

| Bound | Value |
| --- | --- |
| Encoded transport frame (envelope included) | `MAX_ENCODED_FRAME_BYTES` = 1 MiB |
| Generic raw content chunk before encoding | `MAX_RAW_CHUNK_BYTES` = 64 KiB |
| Sealed Bash text before encoding | `MAX_SEALED_BASH_PAGE_BYTES` = 512 KiB |
| User Skill transfer raw chunk before encoding | `skills::MAX_SKILL_CHUNK_BYTES` = 512 KiB (User Skill transfer only) |
| User Skill `Entries` batch | `skills::MAX_BATCH_ENTRIES` = 128 entries, `skills::MAX_BATCH_PATH_BYTES` = 32 KiB of path names, `skills::MAX_BATCH_BYTES` = 512 KiB of decoded file payload |
| Data records per connection | `MAX_DATA_RECORDS_PER_CONNECTION` = 8 |
| Control records per connection | `MAX_CONTROL_RECORDS_PER_CONNECTION` = 4 |
| Optional Server → Client save absolute deadline | `OPTIONAL_SAVE_DEADLINE` = 5 s |
| Find pattern or Grep file-filter glob | `MAX_SEARCH_GLOB_BYTES` = 8 KiB |
| Grep searcher working buffer | `MAX_SEARCH_BUFFER_BYTES` = 8 MiB |
| Edit source and result | Streamed in 64 KiB chunks with request-bounded lookbehind |
| Edit request | Chunked transfer. Commit covers all replacements together |
| Configuration watch specs per Session sync | `watch::MAX_CONFIG_WATCH_SPECS` = 256 |
| Configuration watch changed paths per drained batch | `watch::MAX_CONFIG_WATCH_PATHS` = 64 |
| Configuration watch escaped path bytes per drained batch | `watch::MAX_CONFIG_WATCH_BYTES` = 16 KiB |
| Ready configuration-watch contexts per `ControlPoll` | `watch::MAX_READY_CONFIG_WATCHES` = 256 |

The encoded-frame bound is enforced on the final serialized bytes —
envelope, metadata, and escape expansion included — at the read/parse
boundary before allocation; raw chunk size never relaxes it. Data and
control records travel on separate bounded queues so cancellation, health,
and control progress are guaranteed even when data records saturate the
connection. The 5-second save deadline is an independent finite budget for
one optional save; it never extends the calling operation's remaining
deadline and never re-arms on slow writes.

## Operation and publication contracts

The Server and Client implement the following contracts on the negotiated
execution binding.

### START: pre-execution atomic registration

The Server assigns `OperationId`s — foreground and background alike —
fixed before first dispatch under the same Server incarnation, Session,
Client instance, and generation. The Client atomically registers the
identity, normalized parameter fingerprint, and cancel/start state before
any business spawn; only the first-creation owner reaches the local START
gate. Concurrent or late same-identity same-parameter requests attach to
the original record (`Starting`, running, cancelled, failed, settled);
same-identity different-parameter requests are explicitly rejected, never
overwrite. A query is observation, not a launch permit: a miss proves
nothing about an in-flight START. Retried identities keep minimal
tombstones until the generation stops accepting their retries. Each Session
context owns a private temporary SQLite index shared across reattachments.
Its admission supplies the incarnation, Session, instance and generation.
Separate Process and MCP tables use the operation UUID within that scope.
The Client reserves an entry before admitting a launch. Completed identities
have no cumulative count limit. A storage fault fences fresh launches and
reports `IdentityStorageUnavailable` on admission. Existing physical work
and cleanup obligations remain owned until settlement. A new instance
answers `Unknown` to old identities.

Control cancellation signals a live operation immediately. For a cold key
the Client fences the UUID in memory and returns `Pending` while a counted
worker looks up the index. The Server repeats the same request within its
original deadline. The worker preserves an existing terminal outcome or
commits a cancelled-before-registration record. The first matching Register
binds its fingerprint without granting START. A failed lookup or write
cannot attest cancellation. Only completed control receipts can leave the
bounded pending map. Losing a receipt cannot erase the indexed outcome.
Background Bash additionally keeps prepare-then-accept: `Prepare`
registers the owner and allocates the unique managed file without
starting the process; `START` verifies acceptance evidence at the same
registration.

### Server → Client optional save

The Server sends contiguous chunks through the Session's live `ManagedOutput`
binding. The Client verifies length and digest before publication. Only a
confirmed save can yield a usable absolute Client path. A saved contiguous
prefix carries a partial-output diagnostic. A failed save leaves the available
preview and an explicit error. Neither case retries the originating call.
Admitted `read`, `present`, and Bash can use the published path. Internal
references and offsets remain transport details.

### Bound Session resource policy

Revision 10 carries the Client's normalized absolute User root in the data
Hello. The Client resolves its locally configured home and product-root aliases
to a physical spelling. The Python Store still uses the Client's own data home.
Recovery pins the reported root to the admitted Client instance. A local sibling,
remote Client and short-lived container each report the root in their own
filesystem namespace. The Server publishes bound Skill locations under
the Client-visible collection and Managed Python User locations under
`<client-user-root>/.agents/tools`. It reads authoritative User Skill
metadata from its own standing tree. Bound User Skill addresses retain a
collection-relative name until projection, so a non-UTF-8 Host ancestor cannot
invalidate a representable Client address.

Read, Write, Edit, Grep, Find and Ls accept Client absolute paths and
Workspace-relative paths. The Client retains directory descriptors, rejects
links and escaping relative components, and denies file-tool writes inside
the official User Skill tree. Bash continues to use the Workspace as its
working directory and home. Bash may write to a shared standing root.
Ordinary management file APIs retain their Workspace scope.

A Workspace-authored HTTP MCP connection uses the Server's direct transport.
Its resolver checks each candidate socket address, including mapped IPv4,
and only supplies allowed candidates to the dialer. Literal IPs and redirect
destinations undergo the same policy. Loopback, unspecified, link-local and
metadata destinations are rejected. Private network addresses can be valid.
The metadata exclusions include the documented [EC2 IPv6 endpoint](https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/instancedata-data-retrieval.html)
and [Alibaba ECS endpoint](https://www.alibabacloud.com/help/en/ecs/user-guide/view-instance-metadata/).
Requests carrying service headers, credentials, session IDs or SSE continuation
IDs remain within their granted origin across redirects. When an anonymous
legacy Initialize request crosses origins before establishing a session,
subsequent requests and cleanup start at the endpoint that issued the session ID.
Shadowing a User service selects the Workspace service's credentials.

The automatic installed Web/TUI sibling uses a minimal environment and supports
Workspace HTTP services with literal headers. Services requiring a scoped
credential use a separately operator-started Client, its operator-provided
environment, and `--mcp-env SERVICE ORIGIN NAME` for each authorized name.
The Client returns only the names requested by the selected source and granted
for its exact service and destination origin; other names, services and origins
are refused. These grants do not use the Host credential snapshot, and the
automatic sibling does not forward ambient Host credentials. Native absolute
file reads run as the Client user, and Bash retains the broader filesystem
access described above; this credential boundary does not add a file-tool jail.

Workspace stdio resolves path operands against the configuration directory
and checks the executable, cwd and path arguments on the Client before launch.
Use an absolute path or a relative path starting with `./` or `../` for
generic file arguments, including values written as `--option=PATH`.
Interpreter scripts must be explicitly path-qualified, and their files must
exist. Unqualified operands in known script positions are rejected before
launch; bare operands following an unknown option remain opaque. Generic option
values such as `--config=production` remain literal. Use an explicit spelling
such as `--config=./server-options.toml` to declare an input file that must exist.
Supported launcher contracts such as `env --chdir` and Bash `--rcfile` also
accept bare paths. Other bare arguments, Node loader specifiers, URLs, literal
option values and inline interpreter programs are passed unchanged.
Path-qualified Node preloads also allow CommonJS file extension lookup. The
Client checks the directory passed to `env --chdir` before launch.
A generic output operand may name a new leaf under an existing writable
Client directory. A relative Host configuration path without a Client
Workspace base fails admission.

Release packaging checks both the Workspace MCP environment contract and the
official User Skill sync contract before building a versioned archive. The
two changes share this gate on the execution-boundary integration branch.

### Client-owned stdio MCP

The Server admits the configured source and freezes its credential resolution.
Each Client stdio service owns a supervised process group. Transport detachment
cancels the group and its descendants, including during the recovery window.
An `Open` names one operation and its canonical source identity on the
exact authenticated Session binding, then supplies the selected Client
program, Workspace-relative cwd, explicit environment and allowed protocol
versions. The parent validates the exact frozen SourceId grant of a
delegated Open and uses that grant for tools, resources and replay checks. The Client validates the cwd in
its Workspace, supervises the physical process and negotiates the physical MCP
session. The control directory for both supervision sockets is private to the
Client. Cancellation and the business START frame share the process gate.
The Server receives the negotiated peer metadata and next unused request ID,
then uses the existing ToolCall, Tasks and interaction owners. A process close
is acknowledged only after supervision proves physical settlement. A transport
failure after dispatch leaves the effect unknown and does not replay the call.
A Receive that was refused before dispatch retains its existing sequence and
offset. A delegated relay has a separate bounded reply budget to report such
refusals after the physical dispatch budget expires.

One effective capability generation admits up to eight Client-owned stdio
sources, including Managed Python. A binding retains at most sixteen physical
sessions. This fits a complete candidate alongside
its predecessor and lets admitted old leases finish before physical close.
Retiring sessions and other callers still consume physical slots. A candidate
that exceeds remaining physical capacity cannot displace a last-good source.
Close or lane loss abandons the stream. Only physical settlement and a
successful index write free that slot. A subsequent request can finish this
transition if the original Close returned `Closing` or its receipt was lost.
Replaying Open checks the source and launch fingerprint and returns the
retained terminal classification. Close preceding Open records an unavailable
session and prevents a later spawn. A delegated relay retains its logical to
physical mapping and outstanding cleanup duties in its own temporary index.
A session has four queued outbound records of at most 512 KiB, one send in flight
and a five-second physical send bound. The Client limits each inbound JSON
record to 16 MiB before parsing. It retains one incoming queue entry, one
pending record and one paged record. The Server assembles at most one 16 MiB
record per receiving task, with a single item in the SDK input queue. Each
execution page carries at most 64 KiB with checked sequence and offset. The
wire encoding, parse allocations and transient serialization add to these
payload budgets. Negotiation has a 20-second physical deadline and admission
metadata is capped at 64 KiB. Startup failures can carry up to 64 KiB of
complete UTF-8 stderr from the correlated process after physical settlement.
Incomplete captures carry an explicit marker and no preview bytes. The
Server redacts the complete text with the frozen source credentials before
trimming or applying the final diagnostic bound. An absent binding provides
no stdio capability.
HTTP requests, their credentials and their network connection remain on the
Server.

Complete HTTP MCP and winning Host results may be saved into a
Client-owned unpublished staging object under the owning namespace —
never a Server/Host-chosen path. Chunks carry deterministic offsets;
identical re-delivered chunks dedupe by object/offset/content, and
conflicts, gaps, or reordering reject. Sealing verifies accumulated
length, continuity, and the end digest. Only the winning, domain-valid
result with real save evidence may be published. `Complete` means fully
sealed with a confirmed published locator — allocation receipts, sent
bytes, a received `End`, or a won claim are not enough. `Partial`
publishes only evidenced contiguous prefix and says so; `Unavailable`
says the full text was not saved or cannot be retrieved. Business
completeness and save completeness settle separately: a save failure
after a complete result keeps the business verdict with a bounded
preview and diagnosis — the business is never redone and arbitration
never reopens.

### Host chunked results

App Server v110 includes `uploadScope` on each delivered `item/tool/call`.
A Host combines that scope with the callback request ID, thread, turn, tool
call and its own `UploadId` to address a candidate. Scope is specific to the
receiving connection and subscription. Resubscription produces a new scope
and invalidates the old one.

`Begin` fixes `success`, `count` and the decimal string `total` of raw bytes.
Send `item/tool/result/descriptors` with the same `candidate`, a zero-based
item `offset` and 1 to 1,024 `items`. Send all body chunks for that page before
the next page. Empty items have no chunks. Pages must be consecutive. A gap
or a repeated page leaves the cursor unchanged. `Chunk` validates and appends bounded
metadata, a digest and text preview. Identical replay of the last accepted
chunk returns `duplicate: true` and leaves both counters and deadlines
unchanged. `Abort` discards that receiver state. Each request gets a
correlated `host_upload_accepted` acknowledgement or a typed
`host_upload_rejected` error. Acknowledging a frame does not commit a
canonical ToolResult.

`End` verifies continuity, UTF-8, immutable descriptors, byte counts and
digest before competing with ordinary JSON-RPC replies and errors at the
original callback claim. The first eligible complete response wins. The
normal tool runtime still validates and commits the result. A complete
response that fails business validation keeps its original claim. As with
ordinary replies, multiple Hosts may already have performed external work.

The broker allows 32 live receive or handoff buffers, four active candidates
per Host connection and eight per conversation and per Session. Each pending callback has
up to eight recipient slots, including retired candidates. A new UploadId
cannot reopen a slot under the same subscription. Admission stops at the
first capacity limit. The receiver deadline is the earlier of 60 seconds
from Begin and the invocation's fixed hard deadline. The idle budget is
10 seconds from the last accepted new page or chunk. A frame for an expired
candidate retires it. New Begin admission reaps expired candidates before
checking active capacity. Detach, cancellation and callback resolution
release their receiver state. The native invocation continues to own its own
deadline and cancellation.

The model receives at most 16 KiB of text. The preview keeps native newlines
between items, including empty items. The digest and original-byte count use
the unchanged wire items.

Above the preview threshold the Server selects the Session's live
`ManagedOutput` binding once. Four queued fragments per writer and a
process-wide limit of sixteen writers bound the save transport. The save
deadline is the earlier of five seconds from binding selection and the
invocation hard deadline. It covers the prefix, continuation chunks, seal and
publish. A full
writer window abandons saving while the Host continues to send and verify
its result. The native cancellation signal can cut both timelines earlier.
Only the winner requests publication. A confirmed reply exposes the stored
Client path. An unconfirmed save reports an unavailable continuation.
For results beyond the preview window, the receiver spools accepted bytes
and item lengths separately. Each stream keeps up to 64 KiB in memory before
using a temporary file. Only the verified winner can publish the original
Session artifact.

### Canonical byte layout and metadata

Chunk offsets are absolute byte offsets within the serialized content
stream of their item; the declared total is the sum of item bytes. The
result digest covers a canonical little-endian layout so escaping or
message splitting can never change content identity:

```text
content_item  := type_tag u16le | byte_length u64le | content bytes
digest_input  := item_count u32le | content_item* | declared_total u64le
result_digest := SHA-256(digest_input)    (32 bytes; lowercase hex on the wire)
```

`type_tag` assigns one code point per result content kind at schema
freeze. Implemented contract values: `0x0001` is `inputText` (UTF-8
text, the only defined tag); `0x0000` is reserved and refused; every other
tag is refused as unknown. Item order is significant and preserved; a
zero-length item carries a header and no bytes. A preview shows up to 1,024
individual items. Larger responses use a combined preview and preserve every
item in the original. Uploads accept at most 64 KiB raw per chunk and 16 MiB
raw per result. The 1 MiB fully encoded message limit applies to every frame,
including each descriptor page. `End` repeats `success`, `count` and `total`
and supplies the result `digest`. The verifier hashes every accepted header
and body in item order, independent of page boundaries.

## Production routing and settlement

- The authenticated WebSocket and Unix socket transports use the same
  Session, operation and recovery contracts. An independent control lane
  carries health, process and mutation cancellation, and Revoke. The
  Linux UI-detach test holds a data reply, occupies all four control slots
  and verifies Client settlement and exact output release. The Client
  file-publication test verifies the physical mutation cancellation cut.
  The Hosted saturation test holds a Save reply while receiving Host
  chunks and completing Client Health.
- `Binding::status()` observes the connection. Dispatch depends on the
  individual negotiated capability and the readiness of the named service.
  App Server's `command/exec` registers one
  operation per UI `processId` on the Session's admitted endpoint,
  drives it through the typed exchanges on the data lane, and cancels
  it on the control lane; there is no Server-local spawn, PTY, or
  drain path behind it. Process identity is the full
  `ProcessOperationKey` — server incarnation, Session, Client
  instance, generation, and operation — echoed on every reply
  including `Unknown`; `Running` is published only after the
  physical START witness inside the Client (the outer supervisor
  helper's own spawn is not business START), exit only after the
  real `ShellExited` event. A `Settled` snapshot finalizes the driver
  outcome and output accounting. Its `physical_settlement_proven` field
  attests that the operation never started or that its physical
  containment and reap are confirmed. An unconfirmed snapshot carries
  `Unknown` with no exit code. A physically settled operation can also
  have an `Unknown` business outcome. The Server projects the outcome,
  byte totals and truncation flags into `ExecResult`. Output is an ordered
  interleaved journal addressed by a global byte-boundary cursor with
  validated per-stream offsets and capped retained prefixes;
  `ReleaseOutput` at the exact final cursor frees the bulky buffers
  while a minimal tombstone retains identity and physical settlement
  evidence. Delegated cleanup requires that evidence even after a prior
  output release, or a confirmed binding-wide Revoke from the terminal
  owner. The parent owns the execution relay and uses its settlement
  before publishing a delegated child's quiescence and removing its
  runtime root. A child can attest its local drain directly if it seals
  its relay-side dispatch boundary before any request that might leave
  retained work crosses it. This preserves recovery after a parent
  crash during an unused child's preparation. The parent's data relay
  takes responsibility before sending a registration, mutation preparation,
  or commit. Validated receipts attach that responsibility to the operation
  or ticket, discharge it, or leave it unresolved. A lost or invalid
  receipt and `CommitUnknown` leave the relay dependent on confirmed
  binding settlement even if it never received a ticket. Input controls are
  admitted as `InputAccepted` and their physical outcome — `Pending`,
  `Applied`, `Failed`, `Rejected`, or `Unknown` — is correlated by
  `InputReceipt`. A pending poll keeps the receipt and a terminal poll
  takes it. The Server can explicitly abandon a pending receipt without
  withdrawing its already-admitted physical input. At most eight receipts
  may be outstanding per operation. The Client refuses admission before
  assigning the next sequence when that capacity is full. `ReleaseOutput`
  frees the journal while any unclaimed input receipts remain with the
  same operation. The Server owns each accepted receipt through a terminal
  claim, acknowledged abandonment, or binding teardown. If the final
  exchange fails, the receipt owner fences an Open binding. An existing
  terminal owner keeps the control lane to receive `Revoked`.
  A process exchange whose request may have reached the Client without a
  verified reply retires the binding. Public input reports `outcome_unknown`
  if this happens while waiting for `InputAccepted`, if the final receipt
  is unavailable, or if it reports `Failed`. Pre-dispatch refusals keep
  their original result. A collected `Failed` receipt releases its slot
  and may describe an already-applied prefix.
  The Client retains a fingerprint for each outstanding input receipt.
  Retransmitting the same operation and sequence with identical bytes and
  flags attaches to that receipt without enqueuing input. Conflicting
  content or an old sequence whose evidence was released is refused. The
  Client holds at most four live or unreleased operations per Session.
  Releasing the journal of an unconfirmed operation keeps its slot until
  physical settlement is proved. A failed retirement write keeps the journal
  and its owner. Independently retained Bash captures keep their own slots.
  Lifecycle hook commands use `InspectHookCommand` to obtain the Client's
  executable and directory identities without registering an operation. The
  Server freezes those identities with the authored argv and environment. A
  subsequent `Register` uses `HookArgv` on the same admitted binding. The
  Client rechecks the target before launch and clears the environment before
  applying explicit bindings. The existing ordered stdin, output page and
  settlement exchanges carry the hook event and reply.
  Native Agent Bash uses a separate `RegisterAgentBash` message and
  negotiates `AgentBash` on the same authenticated binding. Ordinary
  `Register` refuses a shell spec. The shell spec freezes the command,
  cwd, configured environment, `timeout_seconds`, Conversation owner, live
  capture choice, and raw stdout budget as one fingerprint. Timeout zero
  permits an adopted Bash job to keep its lifecycle; argv commands
  require a positive physical timeout of at most 3600 seconds. Both
  `timeout_seconds` and the delegation budget `remaining_seconds` accept
  fractional seconds with millisecond precision.
- Agent Bash registers its Client-owned capture before accepting a
  background job. A promoted invocation keeps the same operation and
  locator. Direct foreground capture allocates on the first combined
  preview overflow. Both allocation paths perform filesystem calls
  outside the operation registry lock, so cancellation and health
  can proceed during creation. Background preparation reserves the
  operation identity before allocating. Matching replays share its
  result and START is unavailable until registration commits. If
  cancellation or revocation wins, the counted allocation owner
  rolls back the file and retains any unconfirmed removal for cleanup.
  Capture produces separate 16 KiB stdout, stderr
  and combined previews. Each stream is decoded incrementally before
  multiplexing. Complete native captures have a 64 MiB file bound
  and at most 32 live/published files occupy a binding at once, so the
  per-binding disk data ceiling is 2 GiB. Storage failures distinguish
  a readable prefix from unavailable output. Releasing the process
  journal retains published capture until disposal or binding shutdown.
  Background acceptance marks the live locator as published before
  releasing the runner. Cancellation of an accepted Job first settles
  its preparation, including when the executor has not been constructed
  or its operation has not been polled. The START gate still refuses
  dispatch after cancellation. Client settlement reports complete empty
  output only after verifying the retained file. Unaccepted preparations
  can explicitly discard their capture. After the journal is released,
  the Server discards a capture that the Client reports as unavailable.
  A private capture also stays with the Server's cleanup owner when a
  failed query yields an unavailable result without a locator.
  A promotable capture stays readable until ownership is decided. If the
  execution finishes in the foreground, its registry uses the driver's
  capture owner to discard it. Both paths share one disposal claim,
  which is taken before requesting data admission. One claimant receives
  the discard receipt or transfers cleanup to binding teardown. Discard
  confirms that the retained descriptor has no directory links. If
  unlinking is needed, it first checks the named object's identity.
  A renamed capture retains its owner and quota. A replacement file is
  left alone even when the original capture can already be released.
- The absolute Bash continuation identifier is scoped to the owning
  Conversation and Client binding. Native Read and Grep send a typed
  query to that Client, and the Client opens its own retained capture.
  The locator does not authorize a workspace write or disclose the
  Client's physical scratch path. UI job-output tails are bounded by the
  same preview limit. This capture capability is independent of the
  optional `Save` contract.
- An authenticated connection has no implied configuration, MCP, or
  interpreter readiness. `WorkspacePythonStatus` reports only the Client's
  interpreter readiness under the separate `WorkspacePython` capability.
- Independent replacement after Client death or Server restart requires
  physical-domain evidence beyond same-instance proof. An unresolved old
  binding continues to exclude replacement admission.
- The App Server uses one machine pair for its execution environment. With
  local execution it launches the trusted sibling over Unix and opens Session
  contexts on demand. Session deletion closes that Session's context. App
  Server shutdown revokes the pair and reaps its owned local Client. The
  binding fence can interrupt a busy data exchange.
- `--local-session-root` registers or reuses the explicitly selected directory on each launch.
  A stdio owner can pass `--session-workspace` to defer registration until a
  `thread/start` request selects that directory. The local TUI uses this for
  its launch cwd so opening the Session catalog leaves Workspaces untouched.
  `--local-execution-workspace` explicitly registers a Workspace and enrolls
  a Session. Add `--local-execution-session` to open an existing Session at
  its recorded Workspace. `--execution-ws-listen` and
  `--execution-bootstrap-out` publish a remote machine reservation. A
  wildcard listener also needs `--execution-advertise-ip` unless it has a
  public URL. `--execution-workspace` registers a Workspace and enrolls a
  Session when the remote Client connects. `--execution-session` opens an
  existing Session at its recorded Workspace after connection. The Client
  resolves and verifies Workspace paths during registration.
- App Server file operations use the admitted context for the exact `sessionId`.
  Authorized browsing works when Workspace configuration fails and Agent
  runtime attach is unavailable. A missing context reports
  `ExecutionUnavailable`.
- Session-authored inputs are optional `session_config` and
  `session_resources` fields on `thread/start`. `session/inputsWrite`
  uses the current Session settings revision to validate and persist either
  or both fields as one candidate. Omitted fields retain their values.
  Clearing a field reveals its lower sources. Activation follows the safe
  configuration application boundary. Session-authored Workflows require
  an explicit Session grant even when a lower definition had permission.
  The settings read projection discloses presence only. Each field can
  reference the saved input of an existing Session at its exact settings
  revision in the same Workspace. Creation and editing resolve those
  references as part of candidate capture, then validate the copied input
  against the target Session.

- Fresh App Server configuration capture for a reserved Session reads
  `rustx.toml` and Workspace `AGENTS.md` through the authenticated
  Client. The Server uses the proven
  root identity, a one-MiB whole-document limit, a five-second wire budget
  per capture, and the same stamped `ReadRange` chunks as other files. It
  verifies the document again before admission. The initial read alone
  can report absence. A disappearance mid-read is a conflict. Binding
  authority supplies the Workspace path without a Server-side Workspace
  probe for either document. Capture waits for data admission within the
  same wire budget and runs outside the configuration publication lock.
  Publication rechecks the current binding and source generations.
  The Server parses and authorizes the document, combines it with User
  policy, and applies native units. Bound runtime capture reads Workspace
  MCP declarations, Agent TOML, Workflow YAML, and Skill discovery inputs
  through that same Client. Agent and Workflow collections use stamped
  directory pages and bounded file reads. The Server rechecks each
  collection before publication and retains the adopted generation when a
  definition changes during capture. Cold loading and explicit Workspace
  reconciliation can succeed with no corresponding directory on the Server.
  After Server restart, the durable physical claim still controls Workspace
  authority. While it awaits settlement, cold attach and Session input
  validation report the source unavailable. Standalone submission applies
  the same physical fence before composing a live runtime. Cold history
  and settings reads continue to use Server-owned records.
  The Server still owns its User sources and the path-keyed Session-creation
  catalog. Bound Workspace observation uses v19 event-driven
  `ConfigWatchRequest::{Sync, Drain}` (up to `MAX_CONFIG_WATCH_SPECS` = 256
  specs per Session) with control-lane `ControlPoll.ready_watches` wakeups and
  `ControlRequest::CancelConfigWatch` teardown. The observed paths come from
  the configuration layout and Skill discovery. Drained batches and incomplete
  coverage cause a fresh capture fenced by the endpoint and application ticket,
  while complete native coverage requires no periodic polling timer.
- Agent tools resolve the binding through a non-owning
  `SessionExecutionScope`. The physical side performs bounded line,
  search and document work and returns the verified projection. Artifact
  validation and commit stay on the Server. Model paths name Client files.
  Data exchanges share the endpoint's finite permits and absolute deadline.
  Malformed or lost replies retire the pair when framing or ownership
  becomes uncertain.

### Managed Python sources and stdio

Execution revision 4 adds a typed `PythonSource` data exchange and an
optional exact source key on the existing stdio MCP launch. Revision 3
peers are rejected before paired admission or business dispatch. The
Server can list logical names, capture an authored package, observe and
prepare its frozen identity, and release that capture. Package contents,
interpreter paths, uv output and the Store stay on Client. The capture
reply returns only a content digest and bounded authorization TOML. Missing
collections, observed invalid shapes and transport failures remain distinct.

Execution revision 5 adds `ReadSavedOutputRange`. It checks the same
Conversation and published locator as the line and Grep requests. Reusing
the verified range reply bounds each fetch. The model reads the published
Client path with a logical line offset and count.
Revision 4 peers are refused before either lane admits business work.

Execution revision 6 returns the contained symlink paths verified during
resource resolution. Each reply carries at most 32 hops of up to 4,096
UTF-8 bytes each. An unresolved resource can also name the first absent or
obstructed component beneath a verified Workspace directory. Configuration
watches cover these paths, the intermediate links, and the resolved ignore-file
target.

Execution revision 7 adds source IDs to stdio MCP Open, typed watch
retirement, and bounded directory dependencies to Python capture receipts.
Client package coverage includes the package root and all observed nested
directories up to 128 paths and 16 KiB of escaped path bytes. If full
coverage cannot be registered, the configuration observer periodically
recaptures.

Execution revision 8 adds typed startup stderr evidence to stdio MCP.
Both lanes reject revision 7 before dispatch.

Each capture key includes the original Session binding identity. The Client
allows at most 128 names per authored scope, 256 retained capture identities,
four capture workers and four preparation workers per binding. A capture is
limited to 512 MiB and the binding to 1 GiB of frozen inputs. A stdio launch
can name a prepared identity and its negotiation versions. An exact managed
launch supplies no caller program, cwd, environment or argv. The Client runs
FastMCP in the bound Workspace cwd with its own prepared venv and sealed
source path. The same stdio connection and cleanup protocol handles the
process. A delegated child receives a source key for the parent's frozen
launch and its authorized tool names. The parent relay owns the physical
stdio session and validates the child launch bytes.

The Client environment Store is under its trusted `XDG_DATA_HOME` or
`HOME/.local/share` and disjoint from the Workspace and Client scratch. Its
fingerprint includes package identity, selected relative paths and exact
bytes, Client Python and uv path/version, pinned FastMCP and OS/architecture.
Permissions stay attached to the current candidate and outside the fingerprint.
The Store verifies the manifest, source bytes and launch interpreter before
reuse. Within one Client, overlapping builds of one fingerprint attach to
a stable coordinator. Independent Clients share only the on-disk result and
publish with an exclusive rename under the cancellation grant. Losing
staging directories are owned by the preparing Client. Published environments
outlive Session deletion. Revocation waits for the actual physical workers,
source cleanup and stdio settlement before confirming the binding.

Workflow tool catalogs can name the exact admitted Session for physical
listing. A Workspace catalog checks its authored target against that Session's
authorized logical Workspace before reading declarations or listing tools.
The authoring catalog can still show inert names without a binding.

### Root, Subagent and Workflow dispatch

The Root carries a non-owning `SessionExecutionScope` for the exact
Session. Native Workflow calls reuse the Root's scope. A separately staged
Subagent receives data and control Unix descriptors over its private startup
IPC, along with the exact Client admission and connection identity. The
parent retains the authenticated Client lanes and never provisions a second
binding or sends a binding credential to the child.

The parent checks the child's frozen native capabilities, Conversation and
operation identities and prepared mutation tickets before forwarding. Data
shares the Session's existing bounded admission and writer. The independent
control lane carries keyed cancellation even when data stalls. The
physical binding owner validates the mutation ticket, stamp and committed
byte count before relaying a successful write. Retirement waits within
one deadline for shared data capacity, then aborts child preparations and
settles or releases child process records before reporting cleanup. A lost physical commit or cleanup receipt retains
its unknown disposition and fences the binding. The Server still owns
canonical results and the order in which calls commit.

### Completion and drain

The Client's active process guard keeps physical settlement separate from
the command's outcome. Once a supervisor is spawned, the guard needs both
terminal containment and successful reap of that supervisor. If the worker
ends without that proof, the unresolved count survives the worker and any
output release. Revoke and clean shutdown require the count to reach zero.
This evidence is local to the running Client.

Discarded mutation preparations retain their ticket until a bounded
Abort can wait for the same data and writer admission as other Agent
requests. Abort is idempotent for an issued ticket whose preparation
has already settled. A mutation cancel waits for queue capacity in
the same absolute deadline as its keyed control receipt. If the
receipt is unknown and commit is still unresolved, the Server fences
the pair and preserves the authoritative data outcome. Neither path
reissues the commit. A pending data lane must pass an immediate socket
readiness check during pair commit, independently of the watchdog.

Application Server drain closes Host and Session dispatch admission in a
synchronous step that stores the settlement plan. Async drain takes that
plan. One absolute shutdown deadline starts before admission closes.
Independent Client pairs revoke concurrently outside the Host lock. At
pair commit the binding starts tracking physical settlement. A valid
Revoke receipt resolves it even if the transport subsequently detaches.
A reservation that never paired has no Client work to settle. Detachment
without a receipt leaves settlement unconfirmed. After sending Revoke,
the control worker waits for its receipt until the original command
deadline. Session deletion closes admission under the registry lock and
settles the binding outside that lock. It shares the outcome with Host
drain. An unconfirmed result prevents durable deletion and stays in the
process inventory. Streamed pipe stdin reports a close as applied
only once the physical input connection has been shut down. The argv
contract accepts empty positional arguments and rejects empty program
names and embedded NULs. An authoritative Register refusal ends cleanup
ownership. A terminal START receipt drives the output and release state,
including a cancelled operation with an empty journal. A failed cancel
checks the most recent terminal evidence before fencing. When terminal
settlement already owns a binding, a failed mutation cancel leaves the
control lane available for Revoke. The original commit receipt still
determines the mutation outcome. Private Bash
capture discard waits for bounded data admission and retries an explicit
unlink conflict once within the original deadline. If release is still
unconfirmed, the open binding is retired. Once terminal settlement closes
ordinary data admission, queued capture discard and prepared-ticket
cleanup transfer to it. A child relay with unfinished cleanup waits for
the same physical settlement result. The Client counts capture owners
from START admission through worker exit, including blocking allocation,
and from Discard admission through file release. It tries every idle
capture during teardown even if a different process lacks settlement
proof or a different capture could not be removed. Unconfirmed physical
work or capture removal still prevents a Revoke confirmation. Non-EOF
PTY read errors preserve output loss in the
terminal disposition.

### Workspace Python readiness

`PrepareWorkspacePython` schedules one Client-owned preparation. The
independent `WorkspacePythonStatus` reports `Unscheduled`, `Preparing`,
`Ready`, or `Unavailable`. Configuration and management do not wait for
preparation. The Client verifies the opened Workspace identity, resolves
`.python-version`, `pyproject.toml` and `.venv` in its own view, and runs uv
and interpreter probes with its process supervisor. Agent Shell START
applies the verified interpreter or the guarded unready environment. An
authorized Shell START may schedule preparation when the runtime loaded
before admission. Session revocation drains the physical worker. The
process-private uv discovery and fallback guard directories are created
with mode 0700. The Client removes them during orderly exit. The
local composer waits for and reaps that Client. UI argv commands have
an independent environment contract. Managed Python remains
under [#577](https://github.com/Caismis/rustX/issues/577).

### WorkspaceChanges observation

The Server associates a Workspace observation with one canonical Attempt. It
uses an independent operation ID with the same authenticated Session,
incarnation, instance and generation as the other Agent tool exchanges. The
Client advertises `WorkspaceChanges` and owns the physical observation.
`Begin` schedules the baseline while the model is running. The Server waits
for `BaselineReady` before dispatching tools and sends `Capture` with a
Workspace-relative file path before an approved native Write/Edit commit.

Git runs under the same process supervisor on the Client. It uses a private
index and object directory, literal path scopes for nested workspaces and a
restricted copy of the repository configuration. Each candidate stages
its Git objects and index privately. The binding retains up to 512 MiB
and 65,536 unique loose objects. Exceeding either limit discards the
candidate and preserves the previous index and existing observations.
A completed Finish owns its first Summary delivery. A completed Compare
owns its indexed Comparison delivery. The pending delivery protects the
record until a matching poll claims it or 60 seconds pass after completion.
A duplicate Compare for the same index joins its pending or ready result
within this window. It does not start another worker or renew the deadline.
A new Begin at capacity may reclaim delivered or expired history.
The quota covers retained data. A single serialized Git attempt may
temporarily use additional scratch before the quota check. A rename that crosses the
Workspace edge is observed only through its in-scope endpoint. Files outside
Git coverage use private, descriptor-relative captures. Summary and indexed
comparison requests are bounded by 500 returned paths and 896 KiB of encoded
reply content. There is one in-flight comparison per record and at most 32
records per Client binding. Completed or failed records can be retired to
make room for new observations. A retired record with an outstanding
physical worker keeps its slot until that worker settles.

`Finish` initiates the final physical snapshot. The Server checks the reply
and publishes the normalized summary under the active Attempt's cancellation
gate. The card is independent of canonical ToolResults and is excluded from
model input. A dropped or evicted Server record sends `Release` to cancel
remaining observation work and drop its comparison captures. If the
Server cannot confirm that Release on the same binding, it fences the
pair. Revocation waits for in-progress physical captures before it can
acknowledge settlement. Connection shutdown cancels the workers and
disposes of the binding's private Git index and objects.

## Test ownership (T01–T73) and optional O-SUM

Each contract below maps to its primary owning PR(s) per the plan's
deterministic test matrix. The evidence already landed is marked in
§ Verification; everything else is pending evidence in its owning layer,
not skipped.

| Test | Contract | PR |
| --- | --- | --- |
| T01 | Client-less model loop, internal tools, HTTP MCP, eligible Host callbacks work | 1/3 |
| T02 | Read/write/bash with a truly separate filesystem view | 1 |
| T03 | Two Clients/connections on one Session: one dispatchable | 1/2 |
| T04 | Session/Root/Subagent/Workflow routing correctness | 1/3 |
| T05 | Cancellation before dispatch or model request: zero execution | 1/2 |
| T06 | Parallel results in call order; terminal state unique and last | 1/3 |
| T07 | Same-instance recovery reruns nothing, no duplicate output | 2 |
| T08 | Stdin safe retransmission without duplicate input | 2 |
| T09 | One Client failure kills no other Session or Server-only work | 2 |
| T10 | Stale results/watch/cleanup never pollute a new instance | 2 |
| T11 | Output/spill backpressure never starves control/cancel/health | 1/2 |
| T12 | UI detach vs Host disconnect vs Execution disconnect distinguished | 2/4 |
| T13 | Three-layer config, default/explicit paths, missing vs empty | 3 |
| T14 | Explicit config path does not move the `.agents` resource root | 3 |
| T15 | Workflow permission independent of YAML definition | 3 |
| T16 | Model/Profile selection consistent across entries | 3 |
| T17 | Session inject/restore, candidate failure, safe activation | 3 |
| T18 | Bootstrap has no circular dependency; unknown config never fakes empty | 1/3 |
| T19 | MCP declaration cache isolated by identity and invalidated | 3 |
| T20 | Direct MCP requires complete declarations before inference. Optional sources follow their own admission rules | 3 |
| T21 | MCP versions, MRTR/Tasks, resources, interaction, cancel intact | 2/3 |
| T22 | Skills stay plain read/bash with real reachable assets | 3 |
| T23 | Committed history/previews/artifacts readable without Client | 4 |
| T24 | Server/Client independent builds and permission boundary | 1/4 |
| T25 | Three distribution entry points, installed Web machine lifecycle, and clean exit | 4 |
| T26 | Revocation before local file-commit/START: zero side effects | 1 |
| T27 | After Server restart, unfinished old resources bar new env work | 2 |
| T28 | Binding auth never reusable across Sessions or old instances | 1/2 |
| T29 | UI-direct commands are not Agent attempts; disconnect cleans up | 1/2 |
| T30 | MCP/Host/Python foreground; Bash background contract kept | 2/3 |
| T31 | No Client: oversized Server results honestly truncated | 1/3 |
| T32 | Oversized Server results imported whole to Client, readable | 1/3 |
| T33 | Save interruption/disk-full/timeout never redoes won business | 2/3 |
| T34 | Save selection point vs late/replaced Client correct | 1/2 |
| T35 | Write-ack vs canonical commit race: exactly one result | 2 |
| T36 | Host broadcast/first-complete/domain-validation order kept | 1/3 |
| T37 | Frame/result/concurrency/memory/model/save budgets enforced separately | 1/3 |
| T38 | HTTP fixed on Server; no Client-side localhost proxying | 3 |
| T39 | Spill ownership stable across fork, restart and deletion | 2 |
| T40 | Watch overflow/reconnect repairs instead of faking history | 2/3 |
| T41 | Local two-process and remote protocol env semantics identical | 1/4 |
| T42 | Large file/spill read/grep never full-loads or full-pulls | 1/4 |
| T43 | One-way faults and detection skew meet recovery budgets | 2 |
| T44 | Authenticated machine browse, mkdir, registration and settings before any Session | 1/4 |
| T45 | Delivered artifacts vs temporary Spill stay separate | 3/4 |
| T46 | Host streaming receive never aggregates full text on Server | 3/4 |
| T47 | Skill narrow discovery and resource-snapshot invalidation | 3 |
| T48 | Foreground/background share idempotent START; unique accept | 2 |
| T49 | Session delete offline cleanup neither over-claims nor revives | 2/4 |
| T50 | Host Begin never preempts; first complete valid result claims | 3 |
| T51 | Host complete upload vs Client save failure settle separately | 2/3 |
| T52 | Over-1-MiB bounded complete results received without a Client | 3/4 |
| T53 | Incomplete/corrupt uploads never take business response rights | 3 |
| T54 | Duplicate/late/cross-candidate chunks never splice or republish | 1/3 |
| T55 | Message size judged on encoded bytes, not raw text | 1/3 |
| T56 | Host candidate resources bounded; cleanup before quota release | 2/3 |
| T57 | Client generation change mid-upload keeps business integrity | 2/3 |
| T58 | Concurrent duplicate STARTs (fg/bg) produce one execution | 2 |
| T59 | Query miss with in-flight START still never double-starts | 2 |
| T60 | Terminal/cancel/failed retries never revive; tombstones kept | 2 |
| T61 | Old Operation on a new instance reports Unknown only | 2 |
| T62 | Client killed around spawn: cleanup/admission windows proven | 2 |
| T63 | Death-pipe FD leak/supervisor death never cause false takeover | 2 |
| T64 | Descendant escape and PID/PGID reuse never fake cleanup | 2 |
| T65 | Server-control disconnect vs Client death stay distinct | 2/4 |
| T66 | Managed Python fingerprint inputs unchanged on Client | 2 |
| T67 | Same Store/fingerprint concurrency: one physical prepare owner | 2 |
| T68 | Corruption never repaired in place; per-call permission bind | 2 |
| T69 | Private env lifetime distinct from Session/Spill/process | 2/4 |
| T70 | Store reuse domain and racing publish proven exactly | 2 |
| T71 | Credential activation keeps legal old leases; new admission uses new generation | 3 |
| T72 | Ordinary rotation never hides cancel/expiry/remote refusal nor replays | 3 |
| T73 | Source save, candidate failure, activation, stale discovery distinct | 3 |

Optional O-SUM (only if explicitly selected; not a release gate):

| Test | Contract | Status |
| --- | --- | --- |
| O01 | Bounded locator reaches summary input under long-body pressure | optional |
| O02 | No fabricated paths/integrity facts; states stay distinct | optional |
| O03 | Summary-input quality only; no persistent Spill mechanism | optional |

## Verification

Workspace verification commands from the repository root. Prepare matching
native test artifacts as described in the [test guide](../tests/README.md).
The native preparation wrapper takes a single Cargo package per invocation.

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --all-features --locked
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo test --workspace --all-features --doc --locked
cargo build --workspace --bins --release --locked
pnpm --dir protocol/app-server check
pnpm --dir protocol/app-server typecheck
```

The independent builds use `cargo build -p rustx --bin rustx --release
--locked` and `cargo build -p rustx-execution-client --bin
rustx-execution-client --release --locked`. Compare their production
dependencies with `cargo tree -p rustx --edges normal --locked` and
`cargo tree -p rustx-execution-client --edges normal --locked`.
The repository's [test guide](../tests/README.md) describes the actual
FULL jobs and Merge verification.

The opt-in Linux mount script requires Bubblewrap. It runs the standalone
Client proof and the App Server composition, including native Read,
Write, Bash, Managed Python, stdio MCP, configuration and child routing.

```sh
test-support/prove_execution_mount_view.sh
```

Initial EXEC-01 evidence: canonical generation parsing; exact credential wire
form with redaction and no echo in errors; workspace normalization; the
credential verifier checked before any field probe; literal `OsStr`
workspace comparison rejecting `/work//root`; wrong-field rejection
without reservation consumption; a barrier-synchronized two-Hello race
committing exactly one live connection; immediate terminal revocation;
stale-EOF tolerance; `RecoveryRequired` on any re-admission after EOF —
including replay of the same static credential — so no credential file
grants a second session; `reserve_local` private-directory enforcement
and leftover-free publication; `accept_local` handshake with a fresh
server-generated `ConnectionId` and RAII disconnect; and real
two-process tests over a Unix socket that drive the built
`rustx-execution-client` binary through handshake, `Ping`/`Pong`, clean
shutdown, post-EOF replay rejection, `0644` file/`0755` directory and
hardlink denial, no retry or artifacts on reject, caller-controlled
reaping without orphans, and — for this layer — exact bounded bytes at
a sparse-file marker near EOF with correct offset/`next_offset` and a
full source-descriptor stamp (size, revision, `dev:ino` identity,
mtime) verified against independently opened metadata — plus an
exact-EOF read returning empty bytes under the same stamp and a fully
consumed empty file — stale-revision conflict,
symlink/`..`/absolute-path denial,
unbound-workspace refusal before connect, foreign bootstrap-version
refusal before connect, revoke-before-read denial, tampered-bundle
capability refusal, admitted-capability gating (a `Connection`-only peer
gets `Unsupported` without a request), stream retirement on protocol
violations, and clean-EOF versus truncated-record exit status. On Linux
the opt-in `filesystem_operations_use_the_private_mount_view` proof reads the
marker through a writable `bwrap` private bind mount of the reserved
Workspace. It then creates, copies, and removes entries in that view.
The Server's Workspace path remains empty. Its product-entrance
counterpart, `explicit_composition_reads_from_client_mount_namespace`
in the `process` target, composes the real App Server pair with a
test-only sibling launcher that wraps the staged Client in the same
`bwrap` layout (a fixture artifact only — production resolves the
sibling executable directly and has no override): the product
`fs/readFile`, `fs/getMetadata`, and `fs/readDirectory` calls then
serve the marker bytes and the source stamp from the Client's mount
view, the listing shows the marker and never the Server-side decoy,
the decoy read is `EnvironmentResourceNotFound` with no Server-local
fallback, and the Server's own view keeps the marker `NotFound` and
the decoy intact before and after. The same proof also runs a bound
foreground `command/exec` (`/bin/bash -c 'cat marker; printf client >
process-marker'`) through the Client's view: it exits `0`, its stdout is
the rewritten marker, the result file exists only in the physical
directory, and the Server's view keeps it absent. An unbound Session's
command is `ExecutionUnavailable`. The launcher gives the Client a
private `tmpfs` TMPDIR and `--dev /dev` (a plain `--ro-bind / /` leaves
`/dev` `nodev`, so the supervisor's `/dev/null` open fails), with the
staged `bash-supervisor` beside it. This proves the App Server's argv
`command/exec` path. The same script also runs the Agent tool-plane
fixture `background_live_output_is_readable_while_running_and_reused_at_settlement`
with an independent Linux mount view. The fixture uses the native tools
and the real Client to prove the file write, read, running Bash
continuation, and its complete terminal read.
The process layer adds its own evidence inside the Client crate
(`process::tests`, real spawns through the staged `bash-supervisor`
sibling): foreign-key refusal before lookup, `/bin/pwd` observed in a
non-root workspace subdirectory, authorized environment with the
runtime baseline winning, duplicate-register attach plus a second
`Start` producing exactly one marker, cancel-before-START writing
nothing, the barrier-gated START-hold race where a cancel parked
inside the runner's own transaction is classified by the real
crossing flag, streamed stdin delivered in order with conflicting
sequences refused, PTY write/resize/EOT, four-slot capacity refusing
a fifth until release, forged or early `ReleaseOutput` rejected, an
exact-cursor release answering later replays with the real settled
snapshot, five sequential released operations never exhausting
capacity, and generation revoke fencing a pending start. On the
product side, the App Server environment scenarios drive the same
operations through a real staged Client: PTY and piped commands,
stdin bytes and close, resize, cap/timeout, output-before-final
ordering, UI detach cancelling only the issuing connection's
operation, host drain cancelling commands before waiting for request
settlement, and `revocation_before_native_start` — the Server-side
dispatch hold plus the business process's own marker and PID proving
zero business spawn when revocation wins and exactly one when START
does. This is a T05 fragment (cancel before dispatch → zero
execution) and the first T29 implementation evidence (UI-direct
commands create no Attempt; disconnect cleans only the issuing
connection's operations). The process kernel's independent build and the
supervisor-helper staging are a further T24 fragment. The Server retains
canonical Bash settlement and projection.
These cases establish initial T03/T24/T28 connection-singularity,
dependency-boundary and cross-instance rejection proofs, and T42
bounded-read evidence. The process-owned Session claim tests cover concurrent
preparation and cancellation. The machine contract tests cover shared
pair admission and independent Session context settlement. The evidence ledgers
record the product execution and recovery proofs and their verification.
