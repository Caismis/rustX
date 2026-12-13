# Resource limits and recovery

This inventory is the policy audit for Issue #527. A KiB is 1,024 bytes and a MiB
is 1,048,576 bytes. The Workflow bound is exactly **16,777,216 bytes**, inclusive.
A package being accepted or a file being uploaded grants no extra preview,
extraction, execution-payload or model-context capacity.

| Owner and boundary | Value and unit | Purpose and enforcement | Overflow and recovery |
| --- | --- | --- | --- |
| Skill frontmatter / identity | At most 2 MiB of raw frontmatter with 4 KiB cancellable read-ahead. Body and asset size do not affect discovery. | Compare two normalized prefix reads and hash the parsed definition. The child receives frozen metadata and the live location. | Malformed, oversized or changing frontmatter produces a candidate diagnostic. Ordinary tools read the body and assets under their own policies. |
| Skill collection traversal | Directory visitors process entries incrementally. Collection depth is limited to 128 from the root. Ignore files are limited to 1 MiB each, 4 MiB and 8,192 patterns per collection. | Bound enumeration and ignore parsing before reading frontmatter. Follow file and directory symlinks, skip directory cycles, and stop at admitted package markers. | An exceeded traversal budget produces a source diagnostic. Reduce nesting or simplify ignore rules and rediscover. |
| Skill WebUI transport | 128 KiB of encoded descriptors per page and 64 KiB of diagnostics. Instruction and metadata reads return at most 64 KiB of raw data per chunk. | If an individual descriptor exceeds its page budget, shorten its description preview and omit shadowed locations as needed. Exact file and metadata reads use their own bounds. | A descriptor whose identity alone cannot fit is skipped with a diagnostic. Other entries remain available. |
| Managed Python source owner | No aggregate or per-file byte admission ceiling | Capture all regular bytes in one anonymous disk file using fixed buffers; retain paths/offsets/lengths/permissions and parsed requirements. Binary assets never require UTF-8. | Source/declaration/I/O failure rejects that package. Fix it and reload. Last snapshot ownership closes the anonymous descriptor; no named source scratch remains. |
| Managed Python traversal / declaration owner | 1,024 entries per directory; 4,096 package entries; depth 64; validated package/path and PEP 508 declarations | Enumerate through anchored directory handles. Parse only text declarations; the managed FastMCP pin remains native-owned. | Reject unsafe/symlink/non-regular entries, unsupported declarations or excessive traversal. Correct the package; no byte ceiling is substituted for semantic validation. |
| Python prepared store | Private staging; complete frozen-content verification before publication; cancellation checked each 64 KiB chunk | Existing build owner awaits physical copy/hash/process work. Python checks the staged source again after dependency setup; atomic rename publishes complete state. | Cancel/failure never publishes a usable partial package. Python store retains failed cleanup. |
| Resource-directory observation / accepted-domain owner | Raw observation 64 MiB logical bytes (two verified reads, at most 128 MiB plus one 64 KiB mutation-race chunk); 1,100,000 traversal entries; depth 68; at most 4,096 entries in one directory read | The raw observation work budget never authorizes equality by a size marker and is not a package admission ceiling. Oversized files are skipped before raw byte I/O; overflow invokes complete accepted-domain evidence without a byte admission ceiling. Skill collections use their own traversal and definition budgets. | Work-budget overflow or read/traversal failure returns an explicit `incomplete:` observation with fresh identity, never an equality certificate. Capture never compares that partial observation for equality. It may instead verify a complete bounded discovery-domain manifest of candidate membership and accepted content identities; unavailable evidence refuses capture. Unused malformed trees remain diagnosable without blocking valid sources. Fix the tree and rescan for a complete observation. |
| Workflow source owner | Serialized source ≤16 MiB | Bound the encoded regular-file read before parsing and the writer before growing encoded output. Settings, discovery, copy, CAS reread and publication use this owner-specific bound. | `source_size` / file diagnostics identify the source dimension. Oversized external files remain on disk; reduce them externally before editing through the bounded source owner. |
| Workflow document owner | Normalized compact JSON document ≤16 MiB; executable definition ≤16 MiB | Count serialized bytes without allocating a second complete document. Enforce separately from source bytes, including escaping and expansion. Canonical save must also fit source bytes and read back exactly. | Refuse the actual expanded-document or source dimension; no partial write. Simplify the document or source formatting. |
| Workflow YAML / JSON parser | Existing serde recursion/repetition guards; YAML expanded-representation preflight ≤32 MiB | Preflight expanded JSON scalars, collection delimiters and keys without retaining their copies, before typed alias expansion. The extra document share covers normalized/default/omitted-field differences; it does not increase either 16 MiB admission bound. JSON scratch is bounded before decode and uses buffered reads. | Decoder/structural failure identifies expansion or parse failure. Reduce aliases/nesting or repair syntax. Ordinary graphs, values and presentation limits still apply. |
| Workflow graph / execution / presentation owners | Default compile policy of 256 nodes and depth 8, default run policy of 4,096 steps, 1 MiB per compact JSON value and 4 MiB live locals | Freeze the trusted policy before execution. Charge retries and nested calls to the run and release local reservations after the last consumer. See `runtime/workflow.rs`, `workflow_file/editor.rs` and the Workflow language docs for per-node/model/run bounds. | Return the native graph, presentation, value or run diagnostic. Split or simplify that actual dimension. Source admission does not promise arbitrary child/process/model payloads. |
| Workflow document carrier | 64 KiB raw chunks; encoded JSON ≤32 MiB; 4 scratch documents per connection; 60-second idle lease | Native anonymous scratch validates declared length, SHA-256, completion and document before use. It reuses the exact-u64/duplicate-field/raw-number codec. The 32 MiB wire allowance accommodates exact-u64 string encoding without shrinking the independent 16 MiB normalized-document policy. Scope and connection bind references. Expired entries retire on the next operation; close retires the map while admitted work retains its descriptor until settlement. | Refuse incomplete/forged/stale/other-scope references, oversized chunks or full capacity. Release unused documents or reconnect. Source CAS is a separate atomic commit, never a series of chunk writes. |
| Workflow check-report carrier | 64 KiB raw chunks; shares the connection’s four scratch entries and 60-second idle lease | Serialize the complete native report, including output schemas and Explain, into anonymous storage with SHA-256 and length. Report references are read-only, scope/connection bound and distinct from candidate references. Derived reports do not inherit either source/document byte cap or the candidate’s 32 MiB wire allowance. | Read all chunks and release the report. Reject forged/wrong-kind/stale references, invalid ranges and full capacity. Ordinary control records retain their 1 MiB bound. |
| App Server / child IPC | 1 MiB UTF-8 JSON record / 1 MiB default child frame | Workflow output carries up to 1 MiB of serialized JSON plus its kind byte. Catalog messages reserve an additional 64 KiB envelope. Workflow source/document bytes use references and chunks; Skill/Python asset bytes stay on disk. | Explicit transport refusal; use the bounded content operation. Control metadata/path manifests still have to fit their independent frame. Do not raise a record limit to carry a file. |
| Product Host HTTP Workflow operation | Encoded wire document's 32 MiB plus 64 KiB envelope; other Host requests remain 64 KiB | Bound request accumulation before concatenation/JSON parsing. Host forwards Workflow bytes through the same native chunk carrier, inside the registered Workspace authority lane. | Refuse an oversized Host request; reduce its actual document/envelope. No partial native source publication. |
| Other authored configuration and instructions | 1 MiB per file | Default `bounded_file` / admitted source directory reads stop at limit+1; ordinary source writers keep the same bound. Workflow opts into its own policy explicitly. | Native configuration/input diagnostic; reduce or split that authored resource. Uncapped Skill bodies do not make TOML/Agent instructions unbounded. |
| Native Read text preview | 50 KiB and 2,000 complete lines | Select logical lines before applying the preview budget. | Continue with the reported offset. For a single overlong line use Bash to extract or reformat the source. |
| Tool results | Per-tool previews and the aggregate model response budget | Retain complete selected output on the bound Execution Client before clipping. Scripts can inspect typed business results. | Use the published Client path. A storage failure returns a diagnostic and any retained preview. |
| Code Mode worker | Physical capacity reserved before startup, distinct from tool execution permits | Keep the reservation through reclamation. Output defaults to 10,000 tokens. There is no implicit script deadline. | Capacity shortage rejects startup. An explicit deadline cancels only owned work. Transferred Jobs continue. |
| Structured-document extraction | 32 MiB source; existing format decoder safeguards | Read at most source limit+1 before xberg/format decode, off the async control executor; cancellation awaits decoder settlement. | Native Read reports the extraction dimension. Use another bounded representation or an external document application; the asset itself remains admitted. |
| MCP Resources | Peer pagination and transport budgets | Only the selected server handles a cursor. Preserve structured data for scripts and publish binary content through Client paths. | Pass `nextCursor` unchanged. Report unsupported peers or storage failures explicitly. |
| MCP transport/parser owners | Existing HTTP SSE event bound 16 MiB; SDK stdio / non-SSE JSON buffering unchanged | The pinned SDK owns protocol decoding. Resource checks receive typed peer content and protect subsequent decoded-blob/materialization allocations; they do not establish a general raw-response allocation limit. | Existing transport/peer failure behavior remains; a complete content allowance can intersect a smaller encoded transport allowance. This issue does not redesign generic MCP transport. |
| WebUI text / byte preview | 2 MiB pages, 5,000 lines, 32 MiB complete preview | Preview limits apply per viewer. | Read another window or download the committed snapshot in chunks. |
| Office / PDF preview | Office 50 MiB; PDF 32 MiB; converted PDF 100 MiB; parser watchdog 15 seconds | Check source before parsing, ZIP traversal/expansion and worker/OS resource limits before rendering. Existing Office ZIP: 10,000 entries, path 240 bytes, 50/250 MiB individual/total expansion, ratio 200:1. | Refuse conversion/preview with original file access preserved. Use an external application or a smaller document; no package/upload rejection follows. |
| Spreadsheet preview | Source 16 MiB; 250,000 rectangular cells; parser timeout 15 seconds | Bound source and cell area before workbook/render allocation. Existing XLSX ZIP 10,000 entries / path 240 bytes / 32 MiB entry / 64 MiB expansion / ratio 200:1. | Return a preview error; preserve original source. Reduce sheets/cell area or inspect externally. |
| Workspace change capture | 2 MiB whole-file comparison/capture | Read at most limit+1; report oversized file status truthfully without capturing a false complete diff. | File remains valid in the workspace. Inspect it independently; no fabricated empty/complete comparison. |
| Model image owner | Encoded PNG 256 KiB; side 4,096 pixels; 4,194,304 pixels; output decode 16 MiB; decoder internal best-effort 32 MiB; [per-model request limits](image-reading.md) on occurrence count, padded base64 bytes, pixels and tokens | Bound encoded snapshot, inspect dimensions before row/output allocation, retain decoder limits and exact PNG validation. | Return the actual encoded/dimension/decode failure. Resize/convert externally or inspect through another presentation; no general image-pipeline change. |
| Artifact owner | 64 KiB range or stream chunk, 256 KiB inline image buffer | Native storage owns sealed data and range reads. Model file tools use Client paths. | Report storage and integrity failures. Session deletion owns reclamation. |
| Agent prompt and report | Native transport and preview budgets | One `prompt` carries the complete task. Large reports can supply `result_path`. | Read the Client file when available. Missing output never authorizes reactivation. |
| Ordinary workspace upload owner | No ordinary count, individual-file or aggregate-byte product cap; 64 KiB chunks; 2 concurrent transfers | Streaming upload/commit ownership, regular path/trust rules, free disk and lifecycle cancellation remain authoritative. Chunks are flow control. | Report actual I/O/authorization/settlement failure. Retry according to the original upload receipt/status protocol; no package or preview cap is added. |

## Cost and authority assumptions

Full content identity costs linear I/O. Each file inspection reads the complete
file twice with one reusable 64 KiB buffer, comparing SHA-256 rather than trusting
metadata timestamps. Package identities frame each path, length and verified
file digest, and staged publication verifies the resulting package again. A source capture's before/after directory
verification and package inspection can read unchanged selected bytes more than
once; these are related authorization scans, not a timestamp cache. Body size
never grows the retained Skill catalog. Python retains one anonymous captured
copy per owned snapshot and one installed source copy per prepared fingerprint,
plus the existing uv environment/cache. Snapshot clones share disk ownership;
prepared environments keep the existing store retention policy. Parsed metadata
and declarations can consume memory according to their semantic content; they
are not subject to a substituted whole-file byte ceiling.

Skill opening delimiters are recognized incrementally, so an impossible first
line is rejected without buffering the remaining malformed file. Python scans
requirements UTF-8, comments and whitespace with bounded state over the owned
capture, then reads only effective declaration spans. Raw comment/blank-line
length does not become retained declaration memory; capture read failures remain
storage failures. Missing Python entrypoint/requirements membership is rejected
immediately after name collection, before opening anonymous capture or streaming
any asset, including discovery and incomplete-observation evidence fallback.

Workflow clients serialize complete scratch operations per native client, before
encoding and through release, across request wrappers. Analysis admission checks
its generation/query owner again before encoding, after hashing and before native
analysis. Superseded queued operations consume no scratch; started transfers still
settle and release their owner. Workspace operations use the same browser-client
queue before Host HTTP encoding/dispatch. Native scratch work and Python Tool
catalog queries retain request/admission ownership through physical settlement
after connection close. Catalog queries also retain their listing permit through
cached source verification and inherit Host resource cancellation. Host drain
waits for these owners.

Model-choice paging reads only the admitted TOML documents and uses the same
strict native overlay and reread fence. Status/control requests do not hash a
package merely to expose its stored state. Blocking byte I/O runs under native
blocking owners. Cancellation is cooperative between chunks; in-progress OS I/O
and decoder/process settlement are awaited, not declared complete by dropping a
waiter. External source files remain mutable, and no atomic multi-file snapshot
is claimed. Verified frozen copies and Python anonymous capture determine the
bytes that may actually be used after authorization.

See [document preview budgets](document-previews.md),
[image reading](image-reading.md), [workspace uploads](session-uploads.md),
[Workflow authoring](workflow-authoring.md), and
[archived Issue #527 validation](https://github.com/Caismis/rustX/blob/archive/pre-pstack-cleanup-2026-12-11/docs/issue-527/validation.md) for focused contracts and evidence.
