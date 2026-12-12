# Tool source policies and Code Mode

MCP definitions use their configured source IDs, such as `github`. Managed Python
packages use `python:<package>`, such as `python:data-analysis`. A policy selects
access to one source for one Agent. Use `[agent.tools.sources]` in Root
`rustx.toml` and `[tools.sources]` in a Named Agent file. `subagent` and Workflow
Agent overrides use the same policy shape. A supplied `tools` override replaces
the entire Tool dimension for that invocation.

```toml
description = "Review issues and data"
instructions = "Inspect the changes and check the indexed references."

[tools]
builtin = ["read", "grep"]

[tools.sources]
github = { exposure = "direct", selection = ["get_issue"] }
reference = { exposure = "code_mode", selection = "all" }
"python:data-analysis" = { exposure = "direct", selection = ["run_python", "inspect_dataframe"] }
unused = { exposure = "disabled", selection = "all" }
```

| `exposure` | Effect |
| --- | --- |
| `direct` | Advertise the selected Tools individually in the model's Tool definitions. |
| `code_mode` | Make the selected Tools available to scripts through the Agent's single `code_mode` Tool. |
| `disabled` | Grant no Tool or Resource access through this policy and contribute no preparation demand. |

Every entry requires both fields. Use `selection = "all"` for source-wide
access or a nonempty array of distinct raw Tool names for an exact selection.
Names are literal, including spaces, Unicode and punctuation. MCP source IDs
are nonempty and kept as authored. The `python:` prefix is reserved for Managed
Python packages, whose names use lowercase ASCII letters and digits separated
by single hyphens. Disabled policies can retain a valid selection for later use.
Bare selections and empty arrays are rejected. Native Tools use an explicit
`builtin` list.

A Workspace policy replaces the full User policy for that source. To turn off
inherited access, use a complete `disabled` policy. To restore inheritance,
remove the Workspace entry. An empty source map contributes no replacements.
Named profiles are complete files. A same-name Workspace profile shadows the
User file as a whole. See [Agent profiles](agent-profiles.md).

To select a Plugin Tool, address its registered source and use the original Tool
name. For example, under `[agent.tools.sources]`, use
`"plugin:cad:tools" = { exposure = "direct", selection = ["search"] }`. The
model-facing Direct name is `mcp__cad__tools__search`. The allocator sanitizes
unsupported characters and adds a deterministic suffix on collision or when the
name would exceed 64 ASCII bytes. Dispatch and permissions use the raw Tool name.

Rust-owned Extension Tools enter through native composition, while a Tool named
`todo` published by a source is an ordinary source Tool. The Todo Extension is
selected through `plugins.todo`. Final registry composition rejects a
model-facing name collision.

## Preparation and frozen access

Definition discovery is inert. First Send starts the native startup budget for
preparation already required by the Session. Direct MCP needs complete qualified
declarations before the first model request. It can reuse a qualified catalog
snapshot without a Session connection. A miss needs live discovery, and a
missing Exact name fails that source's admission. The startup deadline also
covers required Workflow and hook preparation. Merely browsing configuration,
creating a Session without submission, or attaching does not arm that deadline.
See [MCP startup policy](configuration.md#runtime-policies).

An MCP Code Mode policy on its own binds lazily on first search, schema lookup
or call. `sources()` lists admitted identities without connecting. When a source
binds, rustX checks every Exact name against the complete catalog and freezes
that catalog for the execution scope. Managed Python packages selected in either
mode use native package preparation. Unreferenced packages stay inert.

A Root Attempt pins its admitted capability generation. A Named Agent instance
freezes its effective profile, grants and source bindings at creation, and
reuses them across activations through `send_message`. Its Code Mode sources
bind their catalogs on first use and retain those catalogs across activations.
Profile edits and catalog refreshes can affect later admissions. An existing
instance uses its retained authority, and execution still checks the live
Tool contract before dispatch.

A Workflow Tool node and its direct Tool allowlist use exact selectors with
`origin: builtin` and `name`, or `origin: source` with `source_id` and the raw
`name`. Workflow Agent steps have their own admitted profile. Authorized MCP
hooks prepare and call their exact `server` and `tool` independently. Neither
Workflow Tool nor hook demand grants access to an Agent profile.

## MCP Resources

An admitted source with an enabled All policy grants access through the native
`list_mcp_resources`, `list_mcp_resource_templates`, and `read_mcp_resource`
helpers. One or more grants compose one helper set. Exact and disabled policies
grant no Resources. A helper negotiates the granted source if needed and checks
Resources support on its transport before dispatch. A source without support
reports `unsupported` and the frozen helper set stays available. Resource-only
peers can serve the helpers even with zero ordinary Tools. See [Root Agent
configuration](configuration.md#root-agent) for the helper arguments and paging.

## Code Mode script API

Call `code_mode` with `{"code":"..."}`, where `code` is an async JavaScript
function body executed in a supervised QuickJS worker. The worker has ordinary
JavaScript computation and the following host APIs.

| API | Result or effect |
| --- | --- |
| `await sources()` or `await sources({cursor})` | Lists admitted Code Mode sources with description and binding state. Returns a page with `items` and an optional continuation `cursor`. |
| `await api({source, query?, cursor?})` | Lists Tool names, descriptions and `{source, tool}` references for that source. `query` is a case-insensitive substring match on name or description. Continue with the same source and query. |
| `await api({source, tool})` | Returns the exact Tool declaration with `inputSchema` and `outputSchema` when the peer provides one. |
| `await tools.call({source, tool}, args)` | Calls a granted Tool with an arguments object. A typed result includes `status`, `settlement` and `projection`. A `complete` projection includes `content` and any `structuredContent`. Each call uses native validation, approval, scheduling, cancellation and observation. |
| `await tools.readResult({artifact_id, byte_offset?})` | Reads up to 64 KiB of UTF-8 JSON from an original returned during this script. Start at zero, append each page's `text`, and follow `next_byte_offset` until it is null. |
| `text(value)` or `return value` | Emits a selected JSON-compatible value to the Agent. An undefined return emits nothing. |
| `image({artifact_id, alt?})` | Emits a managed image from a Tool result produced in this script. |

```js
const reference = { source: 'reference', tool: 'lookup' };
const declaration = await api(reference);
const result = await tools.call(reference, { key: 'release-notes' });
return { name: declaration.name, status: result.status, data: result.structuredContent ?? result.content ?? null };
```

Catalog cursors are opaque and scoped to the issuing directory or query.
Catalog pages target 256 KiB within the 1 MiB bridge frame limit. A result
outside the inline window returns `projection: "referenced"`. Pass
`result.original.artifact_id` to `tools.readResult` for the ordered MCP response,
including `structuredContent` and every content block. An optional
`managedOutput` references the separately normalized text. Settled Tool failures
retain their typed status.
A bridge rejection carries a bounded error with `code` and `message`. Await
calls before returning. Use `Promise.all` for up to four pending Tool calls.
Each script is limited to 256
Tool calls, 64 pending bridge requests, 64 KiB of emitted output, a 64 MiB
JavaScript heap and a 512 KiB stack. Bridge values have a nesting limit of 64.
Use `BigInt` for integers outside JavaScript's safe integer range, within the
signed or unsigned 64-bit range.

The parent Code Mode call uses `tool_deadline_policy.hard_deadline_ms` from
executor start, with a default of 120,000 ms. Worker startup, lazy catalog
binding and all Tool calls share that deadline. Each child Tool call also has
its own configured execution limits and can use only the time remaining before
the parent deadline. The parent uses a hard deadline only. The worker provides
no filesystem, network or subprocess API.
