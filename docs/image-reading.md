# Native image reading and Bash presentation

`read_image` reads a filesystem snapshot into a genuine managed Tool artifact.
It performs no OCR, model inference, network access, or upload. It can derive
an oriented, scaled PNG for the model while retaining the exact source file.
Session uploads remain mutable Session-owned files; reading one with this Tool
creates an independent immutable output under the conversation's `ArtifactStore`.

## Capability and admission

Effective capabilities are the intersection of the model declaration, protocol
adapter capabilities, and implemented runtime capabilities. Only Image input
changes; File and image output remain unsupported. The configured native Tool
intent must include `read_image`. Its policy is foreground, parallel, approval
never, like ordinary reading. The admitted registry is derived once from the
Attempt's frozen primary invocation and selected capability generation.
Execution receives that same invocation and refuses missing/text-only authority
before opening a path. Configuration changes cannot mutate this registry.

Selected model configuration and `attempt.model.primary` are separate native
projections. `capabilities.configured_tools` describes configured intent;
`capabilities.tools` applies the selected model's effective gate. Historical
request Tool definitions in Trace describe the exact admitted catalog. The
`attempt.execution_settings.read_image_active` fact is captured by the native
admission owner alongside the frozen model and resource revision.

## Image contract

Input is `{ "path": "screenshot.png" }`. Relative paths use the execution cwd;
absolute paths must stay within the Session's admitted Client workspace. The
physical bytes cross the Session's admitted Execution Client in 64 KiB
`ReadRange` chunks under one pinned source stamp. A Session without an
admitted Client answers `Session execution unavailable`. Static PNG, JPEG and
WebP inputs are identified by content. Any file extension must agree. A failed
conversion leaves the workspace file unchanged and returns no image block.

The tool admits two concurrent reads before fetching source bytes. Its source
read budget is 16 MiB per slot. The execution connection refuses larger files
from the first stamped range. Source dimensions must fit 16,384 pixels per
side and 16,777,216 pixels overall. These working limits allow a half-size
decode of a 4000×3000 JPEG and a quarter-size decode of a narrow panorama.
They apply to this conversion operation. Session file upload is independent.

- Sequential grayscale and RGB JPEGs use scaled IDCT before raster allocation.
  Progressive scans have an additional 32 MiB coefficient budget. Lossless
  and CMYK JPEGs are unsupported.
- Large non-interlaced PNGs are sampled by scanline. Interlaced PNG and WebP
  require a full frame within the normalized raster budget. Animated images
  are rejected. PNG decoder internals use a best-effort 32 MiB budget.
- The normalized raster fits 4096 pixels per side, 4,194,304 pixels overall
  and 16 MiB of decoded pixels. EXIF orientation is applied before encoding.
  The encoder reduces dimensions until the PNG fits the 256 KiB request
  carrier. Frozen snapshot validation still enforces all four limits.
- A suitable PNG needs only one artifact. For conversions, the Tool result's
  `artifacts` list owns the original file reference and its dimensions. The
  image block points at the derived PNG. Only that PNG is selected for visual
  input and measured for context. Retry reuses the frozen bytes.

The conversion worker holds its slot through physical settlement. There is no
second read of the source. The pinned stamp authorizes every
later chunk, a mid-fetch replacement conflicts, and a contradictory stamp
can never publish assembled bytes. Cancellation before dispatch writes no
request; a cancelled post-dispatch fetch is still awaited to wire settlement
before its output is discarded, and the durable artifact commit itself is
atomic with the cancellation grant.
Artifacts follow the existing monotonic reservation and Session deletion owner;
a failed allocation never publishes a successful ToolResult. Cancellation
observed after storage also publishes no successful reference; its reserved
artifact stays under the same conversation retention owner. A successful result
is independent of subsequent modification or deletion of the original path.

## Lineage ownership and request budgets

The Session owns the immutable bytes behind a canonical reference. A same-Session
Branch shares the originals. An independent fork copies each distinct managed
Image/File in its frozen canonical and projected history once. A temporary
SQLite index records the remapping and preserves lexical source-ID order.
Copying verifies each 64 KiB chunk and the complete seal before publication.
There is no cumulative artifact count or byte limit. Failed preparation
removes the private allocation and failed publication discards the candidate.
Independent destinations survive source Session deletion. Child Agents start independent canonical input rather than inheriting
the parent's image references.

The model's `capabilities.image_budget` table limits the images in one request.
For example, this TOML declares the defaults for an image-capable route.

```toml
[models."provider/model".capabilities.image_budget]
max_images = 50
max_base64_bytes = 20971520
max_pixels = 67108864
max_tokens = 327680
```

Each omitted setting uses its default. Resolution also caps image tokens at the
context window less the output allowance and automatic safety margin. Each
User or Tool occurrence consumes one slot, its padded base64 length, its PNG
pixel count and its estimated input tokens, even for repeated references.
The engine scans newest first and stops at the first occurrence that cannot
fit. It renders that occurrence and all older ones as text with the artifact ID
and limiting dimension. Text-only routes omit all images without reading them.

Projection runs after parallel reads settle. Canonical history retains every
reference. The snapshot freezes the effective budget, ordered projected input
and exact selected PNG bytes. Retries and reconstruction reuse that selection.
A new request can select an older artifact again.

Context accounting uses that same request projection. Each retained image adds
`1024 + ceil(width * height / 256)` input tokens to the normal neutral text and
structure estimate, per occurrence. Complete bounded validation attaches the
dimensions that determine the token charge to the immutable encoded PNG owner.
Projection, request freezing, context accounting and provider translation share
that owner. Durable reconstruction restores the encoded bytes and validates them
on first use. The decoded pixels are released after validation. This deliberately
conservative fit estimate is not provider billing. Text projections incur only
their text cost. Soft-limit, post-compaction fit and recent-history estimates use
the same estimator. Observed provider prefixes include projected content identity,
so evicting an older image or switching modalities invalidates an incompatible
measurement; unchanged prefixes retain the normal provider usage anchor.

Web Tools & Permissions and named-Agent editors include `read_image` in their
built-in selection inventory. Its fixed policy is not configurable in the policy
list. Native generated configuration remains authoritative.

## Provider support

| Protocol | Effective Image input | Placements | Formats |
| --- | --- | --- | --- |
| Anthropic Messages | Yes, when declared | User image blocks and image blocks inside Tool results | Static PNG only |
| OpenAI Chat Completions | Yes, when declared | User image parts and multimodal Tool messages | Static PNG only |
| OpenAI Responses | Yes, when declared | User input images and function-call output images | Static PNG only |

Assistant image output, canonical File references, unresolved images, invalid
PNG data and unsupported protocol placements fail before network I/O. Direct
adapter calls remain fail-closed for text-only effective invocations.

The runtime resolves opaque artifact identities through a finite read boundary.
`ModelRequest.images` is ephemeral provider-neutral encoded data and is excluded
from serialization. Canonical ToolCall, ToolResult, Ledger, Request Snapshot and
Trace retain references, never base64 or provider image objects. Each adapter owns
base64 encoding and wire placement. Anthropic uses `image/source` within User or
`tool_result` content with `tool_use_id`. Chat uses `image_url` data URLs within
User or Tool content with `tool_call_id`. Responses uses `input_image` data URLs
within User input or native `function_call_output.output` parts with `call_id`.
All preserve text/image ordering. No canonical User turn is fabricated.

rustX does not model User-image and ToolResult-image capability separately.
Effective Image capability covers canonical image input in all supported input
placements. All three adapters advertise Image; the explicit model declaration
remains the per-model gate. No existing declaration is automatically expanded.

Chat Completions image transport follows the extended OpenAI-compatible/vLLM-style
multimodal Tool message contract. When a model is configured with Image input
capability, rustX assumes that Tool-result image content is supported by that
endpoint. Remote incompatibility surfaces as a normal provider/protocol error.
There are no provider/model/hostname checks, capability downgrades, synthetic User
fallbacks, or retries that strip images.

When switching to text-only input, request projection replaces images with a
short artifact-reference sentence. It preserves message identities, Tool calls,
Tool-result correlation and all other content. The durable Ledger is unchanged.
Returning to an image-capable invocation resolves the original managed artifact.
Request reconstruction repeats this policy from the frozen invocation. Summary
requests already use the bounded text transcript with image artifact identities;
they do not accidentally inherit primary image payloads. Child Attempts apply
the gate to their own frozen primary model.

Wire references: [Anthropic Tool result types](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/types/tool_result_block_param.py),
[base64 image source](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/types/base64_image_source_param.py),
and [png 0.18.1 decoder](https://docs.rs/png/0.18.1/png/struct.Decoder.html).
The Anthropic adapter uses rustX's existing reqwest/JSON wire implementation;
external SDK types do not cross into the kernel.

## Bash description

Bash accepts optional `description`: 1–160 Unicode scalar values, with
whitespace-only values rejected. Omission is intentional: a command alone is a
complete execution request. The generated schema and executor enforce bounds.
It is model-authored intent, not evidence that a command succeeded or did what
its description claimed. Canonical arguments retain it; typed Job projections carry description and
command together. Trace retains bounded canonical arguments and its existing
authoritative shell-source projection, without duplicating unbounded commands.

The description is never passed to the process runner, used to choose Tool
identity or execution options, or treated as an authorization decision. Existing
command, timeout, environment, cwd, approval and settlement owners are unchanged.
There is no `justification`, `sandbox_permissions`, or escalation contract.
Any future approval justification must be a separate authority-bearing contract,
never an interpretation of this descriptive text.

TUI and Web cards may show description collapsed and always retain command in
expanded details. Missing descriptions use command-based presentation. TUI
presentation replaces control characters; Web renders text through React without
interpreting markup. Actual state and exit codes come only from execution facts.
The image Tool has a dedicated presentation; Web uses existing server-authorized
managed-artifact galleries, while the TUI shows the opaque reference (its current
Tool rendering surface has no raster preview transport).

## Reference comparison

DeepSeek Harness was inspected read-only at
`477b4f420553e8a52c2fbccc464d7561b239c443`:

- `packages/fs/tool-fs/src/read-image.ts` and `src/index.ts`: conditional service
  registration, exact routed modality refusal before read, image output blocks.
- `packages/attachment/attachment-local/src/request-image.ts`: request image
  materialization and variants. rustX deliberately adds no variant/conversion or
  attachment store and uses its existing managed ArtifactId owner.
- `packages/llm/llm-pi-ai/src/adapter.ts` and `src/context.ts`: actual route gate
  and image-bearing context translation. rustX freezes authority at admission
  instead of re-resolving a mutable route during execution.
- `packages/shell/tool-bash/src/index.ts`: description separate from escalation
  justification and command. rustX makes description optional and bounded.
- `packages/terminal/tool-terminal/src/render.ts`: bounded terminal output and
  actual running/exited status stay separate from descriptive intent.
- `packages/client/ui-tool/src/client/tool/components/ToolRow.tsx`: disclosure,
  terminal detail and session-authorized image loader separation. rustX reuses
  its existing Harness-derived disclosure and managed-artifact components.

Current-information retrieval, including web search and fetch, remains owned by
MCP Tool Sources. No native web search or fetch is added.
