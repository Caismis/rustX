# Shared workspace uploads

A user upload is a mutable workspace file with durable per-Session receipts. ArtifactId
is neither its canonical identity nor its model access contract. Tool-generated
managed artifacts, text spill and background output retain their separate owners.

## Allocation and commit

The native `SessionController::upload` accepts an addressed Session/node and an
ordered vector of filename labels plus raw bytes. `upload_correlated` also takes
the required operation identity; native callers of `upload` receive one before
allocation. App Server routing proves
which admitted Session is addressed; attachment and runtime lifetimes do not own
files. Web, TUI and headless clients can all use the same Session API. A remote
client must transfer bytes, never assume its local path exists on the server.

Files live at:

```
<admitted-workspace>/.agents/uploads/<batch-id>/<committed-name>
```

The catalog records each random runtime-allocated batch, its admitted absolute
workspace, ordered names, opaque receipt tokens and readiness. Cwd changes do not
reinterpret old allocations. Canonical references contain only `batch_id` and
`name`; the owning Session resolves them through its registry after restart.

1. Retain Session allocation access to exclude deletion; serialize allocation
   preparation through the existing controller preparation owner.
2. Durably commit the allocation claim to the catalog before filesystem writes.
3. Open directories component by component through directory descriptors with
   `O_NOFOLLOW`, create the batch exclusively, record ownership durably, then create files with `O_EXCL`, write
   complete bytes and sync files and directory entries. Reopen and verify the
   batch identity before readiness.
4. Durably commit readiness. **This is the semantic upload commit point.** Only
   then return usable server receipts. Catalog rename is visibility; successful
   directory durability barriers are required before claiming success.

A failed write leaves owned, unready cleanup work. A directory creation collision grants no cleanup authority. Response loss after
commit is uncertain to the client. It does not revoke ownership and never permits
a blind mutation replay. Successful upload alone commits no conversational User
message. Failed turn admission requires no browser rollback or file deletion.

Rust takes the last component after either slash, removes ASCII controls and
replaces each Windows-invalid punctuation character with `_`. It trims whitespace,
drops trailing dots and spaces, and prefixes Windows device stems with `_`.
It keeps a complete Unicode prefix within 255 UTF-8 bytes, strips trailing dots
and spaces again, and uses `file` for an empty result. Native batches assign
`_2`, `_3` and so on before the final extension in input order, skipping occupied
names within the same byte budget. All workspaces use Unicode canonical caseless
matching for these collisions, so `Report.txt` and `report.txt` become `Report.txt`
and `report_2.txt` even on a case-sensitive volume. Only the comparison key is
folded. Catalog validation rejects noncanonical names and equivalent siblings.
The batch directory is a fresh lowercase, hyphenated UUIDv4. Upload roots cannot
nest inside another `.agents/uploads` tree. Directory uploads remain unsupported.

Uploads remain ordinary mutable files; edits after commit are intentional workspace
semantics. They may appear in VCS status. rustX never edits ignore files.

## Child conversations

Child inputs use the same Session-owned upload transfer and receipt validation.
`agent/sendMessage` accepts text plus receipts, or receipts without text. Native
routing validates Session ownership before passing canonical `UploadedFileRef`
values through active guidance or resumed admission. The child model resolver is
bound to the owning Session rather than assuming that its Conversation is a root
Session node. No duplicate child upload store or client-supplied path is used.

## Canonical metadata and model projection

Turn input contains user text plus completed server receipt references. The
Session validates ownership and readiness and creates `uploaded_file` canonical
facts. A client cannot serialize a canonical upload struct to grant itself trust.
Cross-Session receipt reuse fails. Transcript cards read typed metadata directly.

The shared `model::uploads` projection resolves files through the Session owner
and renders exactly one prefix per upload-bearing User message:

```xml
<user_uploaded_files>
  <file name="report.pdf" path="/project/.agents/uploads/550e8400-e29b-41d4-a716-446655440000/report.pdf" />
  <file name="data.csv" path="/project/.agents/uploads/550e8400-e29b-41d4-a716-446655440000/data.csv" />
</user_uploaded_files>

Please analyze these files.
```

Order is canonical upload order. Attributes are XML-escaped. After the two-newline
separator, user-authored text bytes are preserved. No-upload turns are unchanged.
Neither file bytes nor system-prompt changes enter this projection. Images use
this same filesystem contract without requiring provider-native image modality.
The model uses ordinary native filesystem tools with the absolute paths.

Local Runtime supplies the core-owned `UploadProjectionResolver` capability;
Context Engine and Tool runtime know no catalog path or persistence implementation.
Context estimates apply the same rendering before measuring input and retained
conversation budgets. Provider adapters contain no upload XML logic. Request
Snapshots freeze resolved paths separately from canonical identity so historical
request replay does not consult changing workspace state.

## Fork, branch and cleanup

Same-Session branches reuse the registry. An independent fork projects the
prepared Ledger cut and the selected User message restored into the editor.
Each distinct ready reference keeps its workspace identity, batch, name and
admitted size. The destination receives fresh tokens and no source operation ID.
An unreferenced sibling remains on disk without granting a destination receipt.
A fork needs no upload Client. A missing file fails when a tool reads it.
Edits through any owner are visible to all owners.

The catalog publishes the registry and Session together. A private preparation
claim reserves only the native Session ID. Failed publication and startup
recovery can discard the private seed without touching workspace files.

Deletion rechecks the preview and considers all owned batches, including failed
and unready writes. The catalog commit freezes only keys with no surviving
allocation in the same environment, absolute workspace and directory identity.
Archived Sessions count. A single remaining file reference keeps the whole batch.
The Client removes each frozen batch outside the catalog lock. Recovery retries
the same keys after interruption or disconnection. The upload root survives.

This cutover rejects old catalogs and cleanup records. There is no migration,
dual read or automatic removal of legacy Session directories.

## Protocol and schema boundaries

App Server v104 is mandatory (`rustx.app-server.v104`). The Session catalog retains
native upload operation correlation and known pre-ready failures alongside each
allocation, and carries the execution-ownership generation described in
[the App Server contract](app-server-protocol.md). The catalog remains versionless. The durable
store requires [Session format 4](durable-sessions.md).

### Control and data contract

`session/uploadPrepare { target, operation_id, files: [{ name, size }] }` admits
exactly one file per wire operation, ensuring its complete committed receipt stays
within the record budget and can be recovered after a lost acknowledgment. The
Composer queues multi-file selections as separate operations. Preparation validates
the exact writable attachment, safe metadata, native policy and transfer capacity
before receiving payload. `operation_id` is 32 lowercase hexadecimal characters,
created and retained by the client before dispatch. A random 256-bit capability
returns as a relative `/session-upload/<capability>` path, valid for 60 seconds and
single use. Transport API keys are never in this path. Remote clients resolve only
against their selected native WebSocket origin; an owned stdio child supplies an
explicit loopback port bound to that exact capability path. Neither Product Host paths nor Workspace association
confer upload authority.

The separate socket negotiates `rustx.session-upload.v1`. For each declared file,
the server sends `next` and accepts one nonempty binary message of at most 64 KiB,
never exceeding the remaining declared length. Files follow metadata order; empty
files consume no binary message. After the exact declared bytes, the server sends
`finish` and requires the client's `finish` terminal marker. Early termination,
extra bytes in place of that marker, oversized messages and nonbinary data chunks
fail before native allocation. Each requested frame has a 60-second inactivity deadline.
No HTTP request body or Content-Length parser is involved. The ordinary JSON
WebSocket still rejects binary messages and retains its 1 MiB bound.

The carrier hands anonymous, rewound file bodies to `SessionController`, which alone claims,
materializes, synchronizes, verifies and commits ready. The carrier's `settled` or
`check` message carries no receipt: clients read `session/uploadStatus` for the exact
operation. A prepared/active carrier is unresolved even before native allocation.
Native states distinguish absent, unresolved, known pre-ready failure and ready.
Ready returns the original receipt identities, including after response loss or
restart. A failed materialization retains native-owned cleanup residue. An
unresolved durable claim never authorizes Retry. A new explicit retry after absent
or failed evidence uses a new operation identity; old allocations are never reused.

### File policy and transport flow control

As in DSH, ordinary workspace file attachments have no product limit on file
count, individual size or aggregate bytes. The same file-count policy applies
to native child task/guidance admission; its independent text budget remains.
rustX treats all picked files,
including images, as workspace uploads; it does not send provider-native image
blocks, so DSH's separate image-message limits do not apply to this path.

The typed initialization capability `upload_policy` advertises transport flow
control only. Two prepared-or-active transfers (`max_concurrent_transfers`) each
allow 65,536-byte messages (`max_chunk_bytes`). The browser reads one chunk on
demand. The server spools each file to anonymous temporary storage, closes that
storage on rejection/truncation, and hands verified complete files to the native
allocation owner without retaining the batch in memory. The inactivity timeout
applies per received frame, not to the duration of a large active transfer.
There is no pending transfer admission
queue. Prepared descriptors retain permits; expiry releases unused preparations.
Consumption retains the permit through native settlement even if its reply is lost.

Native receive and materialization copy buffers remain independent of total
payload size: the binary lane admits one 64 KiB chunk at a time and native copy
uses `std::io::copy` from the anonymous file. Scratch disk usage follows the
in-flight selection and is released by descriptor lifetime on every exit.
Committed Session files and native partial residue remain under Session cleanup.
Browser sending has at most one 64 KiB slice in flight per transfer. TUI keeps its
explicit local-file read and acknowledgement flow; its byte/Blob copies are
client-owned memory. Native filesystem work runs on the blocking pool, leaving
cancellation, detach and status available on the control socket.

General multipart/resumable protocols and a new HTTP request-body parser were not
introduced. Explicit binary message framing reuses existing supported browser,
Node and tungstenite stacks. Archive-style native capability admission remains the
architectural pattern.

Image decoding, image input through `read`, provider image counts/token budgets, managed Artifact
reads and Session-file previews keep their independent policies. Uploading an image
does not invoke image processing or create a provider-native image block.

## Artifact audit

- Obsolete user carrier: removed from App Server, runtime client, Web and TUI
  method vocabulary; its capacity/provider-modality tests are replaced.
- Canonical uploads: `UploadedFileRef`, no ArtifactId, provider ID or absolute path.
- `FileReference`/`ImageReference`: retained for genuine managed Tool outputs,
  including MCP images and background-result inbound notifications.
- `ArtifactStore`, managed output, executor and background owners: their existing
  allocation, spill, capacity and output semantics are retained.
- `artifact/read` and Web `ArtifactResources`: retained solely for managed Tool
  galleries; uploaded-file transcript cards never invoke them.
- Markdown parser `ImageReference`: unrelated Markdown syntax tree, unchanged.

### Execution admission, drain and receipt-set authority

Preparation reserves finite transport intent and native exclusion; it does not
admit semantic upload execution. The binary handshake consumes the capability
under the same host mutex as `begin_drain`. Drain revokes every unconsumed
preparation. Each preparation owns one tracked supervisor containing its expiry
future and optional loopback listener; normal settlement cancels expiry immediately.
The transfer permit remains held until that supervisor has physically exited. A handshake losing this
boundary cannot mutate native storage. A winning handshake owns a separate host
upload-operation guard through carrier/native settlement. Ordinary request capacity
is independent. Neither control disconnect nor data disconnect after native handoff
cancels the native obligation. Truncated receive settles without allocation.

Drain waits for upload guards and tracked supervisor termination as well as
protocol/runtime owners. `finish_drain` requires zero upload guards, an empty
transfer registry and zero tracked actors. Forced-shutdown diagnostics expose
active uploads and remaining actors without asserting settlement. Remote transport
joins admitted carrier work, and owned stdio listeners obey the same host admission.
Unused expiry closes the prepared listener and releases capacity after actor exit.
Permanent attachment detach/close promptly revokes only unconsumed preparations
through this same owner. An exact status read can then report native Absent; it
cannot remain Unresolved solely because a dead capability remains until expiry.
Consumed work survives detach and remains server-owned through native settlement.

`SessionController::uploaded_content` validates the entire receipt collection once
for both `turn/start` and `turn/steer`, before inbound admission. It checks Session ownership, ready status and checked arithmetic over native
`UploadEntry.admitted_bytes`.
This size is persisted with the original claim and retained across native copies;
later mutable-file metadata and client claims cannot redefine admission policy.
Catalog validation rejects empty allocations, unsafe names and aggregate
admitted-size arithmetic overflow. This
also applies on reopen and to copied subsets; current mutable bytes need not equal
the original admitted fact.
Canonical block order remains the submitted order. Multi-file native transfers
remain supported; Web and TUI ordinarily transfer one file at a time.

Materialization and final verification failures share durable Failed settlement,
retaining cleanup ownership. A ready publication proven NotCommitted also settles
Failed. Failure to persist that classification leaves uncertain evidence. A
post-rename ready durability diagnostic is never overwritten as Failed: the
catalog's visible ready record and original receipts remain the read-repair authority.

Browser intake owns File references until removal, successful admission/clear,
incompatible binding retirement or client disposal. There is one selected Composer
owner; same-binding remount/reconnect retains it. Only committed semantic
Composer activation retires an incompatible owner. Speculative or abandoned
React render never clears, rebinds or retires the committed draft. Native authority
replacement and client disposal explicitly retire applicable owners. First-submit sealing transfers File ownership to
FirstSubmissions synchronously; intake is empty before create starts. A known creation rejection returns files and local IDs to the still-live original
intake for editing; a retired origin cannot reclaim them. Otherwise the retained
first-submission owner keeps the intent until admission/discard.

### Client recovery evidence

Both immediate intake and retained first submission preserve typed upload evidence.
Ready captures the original receipt; Absent/Failed permits explicit Retry with a
fresh operation ID. Unresolved or an unrepairable transport loss permits only
Check status for the original operation, never byte replay. Before transport
dispatch, local refusal or loss of a queued prepare is a known no-side-effect
failure: Retry is legal with a fresh operation ID, with no status read or carrier.
Once mutation dispatch begins, response loss remains uncertain (including a send
exception without proof of non-dispatch). An explicit server prepare refusal
publishes no new intent; the client reads the exact operation to distinguish no
commit from a previously known operation. A captured receipt survives subsequent
local authority loss and pauses continuation without allocating again.

Queued files stopped before dispatch are locally known to have no side effect.
Rebinding makes them retryable, never uncertain, and never automatically dispatches
them. Only dispatched/fenced work needs reconciliation. Unavailable DataTransfer
file items and directories refuse the whole addition with a toast.
The existing draft remains intact, with no rejected placeholder cards.
