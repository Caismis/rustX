# Ordinary Tool source selection

MCP configuration and canonical Managed Python packages define two concrete kinds
of `ToolSourceId`: a configured MCP identity such as `github`, and a Managed
Python identity such as `python:data-analysis`. Namespace parsing happens at the
strict authoring boundary. Resolution and materialization dispatch use typed
identities, never display names or prefix matching.

Agents and `subagent` invocation overrides share one selection document:

```toml
[tools]
builtin = ["read", "grep"]

[tools.sources]
github = "all"
"python:data-analysis" = ["run_python", "inspect_dataframe"]
```

Root uses `[agent.tools]` and `[agent.tools.sources]`; named files use the
same profile directly. See [Agent Profiles](agent-profiles.md) for shared
resolution, defaults, diagnostics and delegation authority. Catalog discovery
never grants caller exposure; `agent.agents` and `agent.workflows` select the
root's delegation and Workflow capabilities.

`All` selects every eligible ordinary Tool published by that
exact source in the admitted resource generation. `Exact` selects only the source-qualified names in the array. Arrays reject malformed and
duplicate names. There are no wildcard, exclusion, inheritance, or alternate
Python selectors. Native Tools remain an explicit list. Agent Plugin packages
generate MCP registrations such as `plugin:cad:tools`. Select the raw tool
with `"plugin:cad:tools" = ["search"]` under `[agent.tools.sources]`. The model
sees `mcp__cad__tools__search`. The allocator sanitizes unsupported characters
and adds a deterministic suffix on collision or when a name would exceed 64
ASCII bytes. MCP dispatch and permissions use the original raw tool name.

Tools supplied by Rust-owned Extensions belong to native composition. Extension ownership is
provenance, not a globally reserved Tool-name namespace. `builtin = ["todo"]`
cannot select the Todo Plugin, but a source-owned Tool named `todo` is an
ordinary source Tool: both All and Exact can select it. If an enabled Plugin
and a selected source Tool have the same model-facing name, final ToolRegistry
composition rejects that collision explicitly; selection neither hides nor
renames either Tool.

All and Exact address the same canonical Tool identity universe. Configured MCP
source identities are non-empty strings, preserved exactly, except that the
`python:` prefix belongs exclusively to Managed Python. Its package suffix is
validated by the existing Python package identity owner: lowercase ASCII
letters and digits separated by single hyphens, without leading/trailing hyphens. Canonical source Tool
names are non-empty strings, also preserved exactly. Exact arrays reject empty
names and duplicates; spaces, Unicode and punctuation are literal characters,
not wildcard or pattern syntax. TOML quoting/escaping represents these strings;
there is no separate selector-only identity language.

`SourceToolSelection::All | Exact` owns Agent capability selection in the shared
`ToolSelectionDocument`, lowered to typed `AgentToolSelection` requests for
admission and immutable generation projection.

A Workflow Tool node uses `ExactToolSelector`: either `origin: builtin` with
`name`, or `origin: source` with `source_id` and `name`. Both MCP and Managed
Python use that same source-qualified shape. This type also owns the Workflow's
direct Tool allowlist. Neither the Rust type, deserialization nor the generated
schema can represent source-wide `All` at these exact executable locations.

## Demand and ownership

Source definition/discovery is distinct from selection, materialization, frozen
admission, and invocation approval. Selecting a source cannot define it or bypass
global invocation policy. There is no MCP activation switch or Workspace trust gate.

Root composition collects finite demand from Root selection and its admitted
Workflow references. Named-Agent-only demand begins at child admission. A sorted set coalesces
multiple references to one semantic source. The existing capability coordinator
prepares one off-side candidate:

- Selected MCP definitions are connected only when demanded, by the
  existing MCP connection and generation owner.
- `.agents/tools/<package>` discovery records inert identities and paths.
  Only demanded discovered packages enter the existing `PythonToolStore`
  preparation owner. Unreferenced package code and dependencies are not parsed;
  no environment, uv operation, credentials, import, or process is requested.
  Discovery captures bounded inert bytes for generation freezing.
- Python's prepared execution binding may use MCP internally. Its published
  ordinary Tool provenance remains Managed Python. This does not create a
  generic plugin runtime or a second connection manager.

Materialization alone does not expose Tools to main. Each Agent/Workflow resolves
its own source selection against the committed available catalog. Same-name
Tools from different sources never substitute for each other. Unused invalid sources produce bounded diagnostics. Failure preparing a required
source rejects the complete candidate and preserves the published generation.

## Frozen generations and children

The existing resource publication owner commits capability and resource state
atomically. Selection uses only the immutable generation admitted to that
attempt or Workflow. R1 publishing `{a,b}` freezes `All` to `{a,b}`. R2 publishing
`{a,b,c}` lets a future `All` admission select `{a,b,c}` while R1 stays unchanged.
`Exact([a])` stays `{a}` in both generations.

Child plans contain the finite selected source Tools and their canonical
cross-process identities. They do not contain an instruction to expand `All`
again. Child materialization connects only the frozen bindings and verifies each
expected identity before constructing an executor. Missing or changed definitions
fail preparation; a later same-name Tool cannot replace a parent-authorized one.

## Resolution facts and policy

`resolve_source` returns typed facts: undefined source; unprepared source; materialization unavailable
with a bounded reason; or a ready source with selected definitions and missing
Exact names. Offline checks retain unprepared facts and never invent online Tool
metadata. The shared Agent Profile resolver records typed diagnostics. Selected invalid
requirements fail admission instead of producing a silently narrowed executable.
Workflow whole-program validation remains a separate static admission concern.
