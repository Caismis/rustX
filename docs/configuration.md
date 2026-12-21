# CFG3 configuration

## Machine workspaces

The workspace picker starts at the connected Execution Client's HOME. It can
register any directory the Client can access, including an empty directory.
Workspace settings use that directory's `rustx.toml`, and workspace resources
use its `.agents` directory. Reading and writing these sources works before a
Session exists and uses the Client's filesystem, including for remote Clients.
A missing `rustx.toml` inherits the existing User defaults.

The User `[app_server].environment_roots` setting controls Server-owned plugin
imports. Workspace registration, configuration, browsing, and Session execution
use the Client and do not require these roots. See the [machine-level Client ADR](execution-client-machine-model.md).

`rustx.toml` owns authored configuration. `.agents` owns resource definitions.
Defining a resource does not grant the Root Agent permission to use it. Rust
parses, validates, overlays and resolves these sources; clients present native
facts and keep unsaved drafts.

### Create an independent Workspace

In the Web Console, open **Add Workspace** from the sidebar or the Workspace
selector in a new conversation. Choose **Blank Workspace** to start empty,
**Existing folder** to register a project in place, or **From template** to
reuse another Workspace's resources. Choose a source in the same execution
environment, inspect its files, and review the contents before confirming.
For example, check that a Skill script contains no private project data.
The preview lists paths. It cannot establish that free-form text is safe.

A template is a registered Workspace. User folders are eligible by default.
To offer a managed instance as a template, open the Workspace view options,
choose **Manage Workspaces**, select the instance, and **Publish as template**.
The **Workspace templates** tab lists eligible sources. Stopping publication,
editing the source, or removing its registration leaves existing copies intact.

Each managed instance has its own directory under the Client's User resource
root in `workspaces/<id>`. The Client copies authored `rustx.toml`, root
`AGENTS.md`, `.agents/mcp.toml`, complete reviewed Skill bundles, Agent,
Workflow and Hook definitions, and plugin declarations. It excludes project
files, Git state, `.agents/tools/`, caches, history, User and Session overrides
and grants. Install dependencies and authorize tools in the destination.
A plugin declaration alone does not install the plugin.

The destination filesystem must support user extended attributes. The Client
checks the directory identity and its `user.rustx.workspace` marker before
deletion. If you unregister a directory and add it again, it gets a new
User Workspace ID. You retain control of its files.

Keep the creation ID if the reply is lost. Look up that ID before retrying
the same request. **Unregister** retains files. **Delete folder** permanently
removes a managed directory. Only choose it for an unused instance.

## Filesystem and process bindings

```text
~/rustx/
├── rustx.toml
├── .agents/
│   ├── mcp.toml
│   ├── plugins/<binding>/plugin.json
│   ├── skills/<name>/SKILL.md
│   ├── tools/<package>/server.py
│   │                  /requirements.txt
│   ├── agents/<name>.toml
│   ├── hooks/<rule-id>.toml
│   └── workflows/<name>.yaml
├── credentials/
│   └── mcp-auth.json
└── runtime/
    └── sessions/
        ├── catalog.json
        └── ses_<uuid-v7>/
            └── conversations/
                └── conv_<uuid-v7>/
                    ├── conversation.sqlite
                    ├── output-namespaces.json
                    └── output-namespaces.lock

<std::env::temp_dir()>/
├── .rx-retired-<16 hex>/            shared private retirement arena (0700)
│   └── .owner                      product ownership proof, retained
└── rx-<16 hex>/                     private Conversation namespace (0700)
    ├── .owner                      ownership validation (0600)
    ├── r-<16 hex>.txt               lazy foreground spill (0600)
    └── e-<16 hex>.output            pre-acceptance background output (0600)

<workspace>/
├── rustx.toml
└── .agents/
    ├── mcp.toml
    ├── plugins/<binding>/plugin.json
    ├── skills/<name>/SKILL.md
    ├── tools/<package>/...
    ├── agents/<name>.toml
    ├── hooks/<rule-id>.toml
    └── workflows/<name>.yaml
```

There are exactly two ordinary scopes: User and Workspace. The Workspace is the
selected directory. Runtime files can also contain ownership locks, SQLite
sidecars and physical execution scratch beneath their native owner directories.

`--config /absolute/file.toml` replaces the User document binding for this
process (`rustx app-server` and the offline configuration commands). Any file
name works except those rustX reserves for writer metadata beside a source:
`.rustx-locks` and names starting with `.rustx-stage-`, including case variants
on **every filesystem**, even a case-sensitive one. For this conservative
comparison only, rustX maps the basename to Unicode uppercase then lowercase;
this also reserves forms such as `.RUSTX-LOCKS`, `.RuStX-LoCkS`,
`.rustx-locKs` (Kelvin sign), `.ruſtx-locks` (long s), and case-mapped stage
prefixes. Actual file paths and revision identities retain their exact bytes.
For an existing document, a read-only device/inode check also rejects any other
filesystem alias of the sibling `.rustx-locks` path. No OS-name or default-volume
assumption determines this check.

Selection resolves symlinks first: an ordinary alias to a reserved canonical
document is refused; a reserved-spelling alias in a different directory to an
ordinary canonical document is allowed. Rejection names the source and asks
the user to rename it, before repair, metadata or runtime storage creation, or
protocol service. The selected file remains untouched. User resources stay at
`~/rustx/.agents`; the Workspace document stays
at `<workspace>/rustx.toml`. `--runtime-root /absolute/directory` replaces only
the process runtime storage root. Both are fixed process bindings.
Workspace identity never determines the default runtime storage root.

```sh
rustx app-server --config /absolute/user.toml --runtime-root /absolute/runtime --listen stdio
rustx app-server --listen ws://127.0.0.1:7777 --token-file /absolute/server-token
rustx config check --workspace /absolute/project
rustx config show --sources --workspace /absolute/project
```

App Server WebSocket transport requires its dedicated token file. Listen
transport, authentication, process budgets and storage bindings live for the
process lifetime. Session creation supplies its Workspace independently.
`--model` and `/model` select deliberate Session model intent; they never write
Root defaults. `config check` and `config show --sources` describe prospective
composition from current files, not the published configuration of a loaded
runtime. They do not connect MCP or prepare Python. `doctor --probe` discloses
a finite probe plan; only selected demand is eligible for effects, and Python
preparation additionally requires `--prepare`.

## Typed document reference

The authoritative structural reference is
[`rustx.schema.json`](../schemas/rustx.schema.json), generated from
`local_runtime::authoring::RuntimeLayer`. Unknown fields are rejected by the
parser; the App Server deletes them from a source at its native boundaries
before parsing, together with a few other exactly recognizable constructs. The
obsolete `[context]` table requires manual removal and is never repaired silently
(see [Automatic source repair](#automatic-source-repair-464)). TOML tables and arrays
preserve authored omission versus explicit empty values. The document carries no
format version field.

| Top-level field | Owner and meaning |
| --- | --- |
| `hooks` | Ordered lifecycle rules for a root Conversation |
| `phase_budget_seconds` | Per-occurrence wait budgets keyed by phase |
| `hook_grants` | User authorizations for scoped Workspace rules and Workspace-owned MCP transports |
| `providers` | Independently named Provider definitions |
| `models` | Independently named Model definitions |
| `agent` | Root capability profile and model default |
| `agent_id` | Root runtime Agent identity label |
| `approval_mode` | Global `plan`, `automatic`, or `full_access` execution approval mode |
| `model_timeout_policy` | Response-start and stream-idle deadlines |
| `tool_deadline_policy` | Tool hard deadline and optional idle-liveness window |
| `environment` | Literal Tool environment, keyed by variable; projections carry the identities only |
| `subagents` | Runtime-global child capacity |
| `app_server` | User-only process policy; changes require restart |

### Providers and Models

Provider names, Model names and Profile names are lookup identities. They do not
infer protocol, credentials, limits, endpoint, compatibility
or any provider-native parameter. A Model can be replaced without replacing its
Provider.

Ownership is layered, and each layer owns only its own facts:

| Owner | Owns |
| --- | --- |
| Provider | `protocol`, `base_url` and the credential source |
| Model | provider binding, provider-native `id`, `context_window`, the hard maximum `max_output_tokens`, declared `capabilities`, `compat`, and either native `request_params` or named `profiles` |
| Model Profile | one complete, independent invocation preset: an optional default `max_output_tokens` and its own native `request_params` |
| Model selection | the chosen `model`, optional `profile`, explicit `request_params` overrides and an optional output limit |
| Provider adapter | protocol structure, the output-token field spelling, and final protected-key validation |

```toml
[providers.service]
protocol = "openai_chat_completions"
base_url = "https://api.example.invalid/v1"
api_key = "$SERVICE_API_KEY"

# A Model without profiles: its request_params are the native default object.
[models.fast]
provider = "service"
id = "provider-wire-model-id"
context_window = 128000
max_output_tokens = 4096
request_params = '{"temperature":0.2,"vendor":{"nested_option":true,"unset":null}}'

[models.fast.capabilities]
input_modalities = ["text"]
output_modalities = ["text"]

# A Model with profiles: each profile is a complete preset; the Model itself
# declares no request_params.
[models.thinker]
provider = "service"
id = "provider-reasoning-model"
context_window = 128000
max_output_tokens = 8192
default_profile = "balanced"
reasoning_profile_order = ["fast", "balanced", "precise"]

[models.thinker.capabilities]
input_modalities = ["text"]
output_modalities = ["text"]

[models.thinker.profiles.fast]
max_output_tokens = 2048
request_params = '{"reasoning_effort":"low"}'

[models.thinker.profiles.balanced]
request_params = '''
{"reasoning_effort": "medium", "metadata": {"tier": null}}
'''

[models.thinker.profiles.precise]
request_params = '{"temperature":0.1,"top_p":0.5,"stop":["\n\n"]}'

[agent.model]
model = "thinker"
profile = "fast"
request_params = '{"seed":7}'
```

Each Provider requires `protocol`, `base_url` and `api_key`. Its API protocol is
shared by all Models that name it. Credentials are literal values
or explicit `$ENV_VAR` references. The environment is resolved by the credential
owner after admitted demand. Projections never return resolved secret values.
A Workspace Provider must supply its own complete definition, including its
credential source; no member is recovered from the shadowed User Provider.

Each Model requires `provider`, provider-native `id`,
`context_window`, `max_output_tokens`, and the complete `capabilities` object.
A Model inherits its Provider’s protocol and cannot override it. Supported
protocols and modality values are enumerated by the generated schema.
rustX treats every configured model as supporting tool calls; there is no per-model capability switch.
Agent tool selection and runtime permissions determine which tools are available.
The obsolete `capabilities.tool_calls` field and `rustx init --tool-calls` flag are
not accepted; remove them from existing configuration and launch commands.
No `compat` declaration is required, including with `rustx init`. Like ZCode's
site rules, built-in defaults match the actual protocol and endpoint, not the
user's provider name. DeepSeek, GLM, Kimi and DashScope Chat endpoints use
`max_tokens`; other Chat endpoints default to `max_completion_tokens`,
`stream_options.include_usage = true`, native `tool_calls`, and replay of exposed
assistant thinking through `reasoning_content`. The Chat response parser accepts
either `reasoning_content` or `reasoning`; replay concatenates plaintext thinking blocks
in order and skips opaque blocks that have no Chat representation. These rules
do not enable thinking or synthesize reasoning request parameters. Profiles
continue to own the exact provider parameters that control generation.
Explicit compat overrides take precedence and all effective defaults are frozen
with the invocation. Unknown or self-hosted endpoints keep protocol defaults.

Chat assistant text and tool results use string content. Tool-result images
are projected into user messages after the complete consecutive tool-result
group, keeping the original image order. Responses function tools explicitly
use `strict: false` so the provider cannot silently change optional parameters
or open objects in the authored schema.
Provider adapters project flat tool schemas. The runtime removes root
`elevation_reason` metadata before validating the original business schema.
Nested fields and business fields named `arguments` retain their meaning.

Anthropic endpoints accept either an API root or a root ending in `/v1`, and
send both `x-api-key` and Bearer authentication for compatible services. Native
thinking units retain their exact empty, absent, or nonempty signature; streaming
signature fragments are concatenated. Missing native replay state remains an
error. DeepSeek Responses endpoints default to stateless continuation, preserving
their original plaintext reasoning items alongside the rest of the output.
For any Responses endpoint, a provider response reporting `store: false` takes
precedence over requested retention: subsequent requests replay the validated
native output and full input history instead of using a nonexistent stored id.

Switching from Chat Completions back to Responses keeps the conversation's
answers and tool calls/results. Readable reasoning without a native Responses
replay unit is sent as ordinary assistant history (`output_text`), following
pi's cross-model conversion. Foreign opaque state and inactive stored-response
pointers are not sent. Complete stateless Responses output, including encrypted
or plaintext reasoning, remains a validated native replay unit. These wire conversions
never rewrite the saved conversation.

History can switch in either direction among Chat Completions, Responses and
Anthropic Messages. Native reasoning is scoped to the producing provider
binding (provider identity and endpoint), protocol and wire model. Profiles
do not change that identity. Other models receive the readable reasoning as
ordinary assistant history; opaque foreign thinking is not sent. Anthropic
receives historical refusals as text. All protocols use bounded, valid tool
IDs with the same ID on the matching result; Responses native bundles keep
their original IDs. Stateless continuation resends the entire input history
and each native output bundle once. Canonical tool IDs and reasoning stay
unchanged. The replay owner is frozen with each actual request and retained
on accepted reasoning, so retries, reconstruction and later model switches
make the same translation decision.

The bounded endpoint/model rules in `src/model/compat.rs` use `max_tokens` for
the OpenCode Go API models listed there, following ZCode's built-in catalog.
Rules are resolved before freezing an invocation, so replay and subprocess
execution retain the same effective request policy. Unknown endpoints/models
use the general defaults; there is no speculative retry after an API rejection.


The single `json_schema_output` capability defaults to `false`. Set it to `true`
only after verifying native API-enforced JSON Schema output for this exact Model,
Provider endpoint and protocol, including the Profile settings that can be selected.
The effective capability is the
intersection of the Model declaration, adapter and runtime; it is retained in the
frozen invocation and read projections. A Workspace Model replaces the full User
Model, including this declaration. Web Settings exposes **Native JSON Schema output**
as an advanced model capability checkbox.

This declaration alone changes no Agent, Title or Summary request. Only a structured
Auxiliary Call supplies a response schema. Auxiliary freezes native schema enforcement
when the effective claim is true, otherwise trusted prompt guidance; both paths apply
the same local schema validation before accepting output. A native-format failure
is an explicit failure and never triggers an extra prompt-mode request.

Optional `compat` declares the adapter behavior: `chat_max_tokens_field`,
`chat_stream_usage`, `chat_reasoning_replay`, `chat_tool_protocol`, and
`responses_storage` (Responses defaults to `stored`, with `stateless` for
official DeepSeek endpoints). Explicit overrides win
over built-in rules. The Provider editor exposes its shared API format. The
Model dialog exposes limits, capabilities, profiles and request parameters;
compatibility overrides belong to source configuration. When changing a
Provider's protocol, remove incompatible model `compat` members and request
parameters in the source first. Native validation rejects foreign members.

#### Provider-native request parameters

Every `request_params` field in source TOML is a **JSON-encoded string** whose
JSON value must be one object. Nested objects, arrays, strings, numbers, booleans
and explicit `null` are preserved exactly; there is no provider-key catalogue.
Malformed JSON, a non-object root and a repeated key at any depth are rejected,
and a TOML table is never accepted. Diagnostics name the field (for example
`models.thinker.profiles.fast.request_params`), the error category and the line
and column of the JSON text — never an authored value or key, since a key may
itself hold a secret. The string is parsed once at the source boundary; App
Server and client JSON carry the parsed structured object. Native writes
re-encode it as compact JSON; formatting and key order are never semantics.

Numbers are held to the domain every hop reads alike — rustX, binary64 JSON
clients such as the browser, and the provider (the I-JSON rule of RFC 7493
§2.2): a number is accepted only when its value is exactly what its IEEE 754
binary64 reading prints back. `9007199254740993`, `2^60` and a decimal with more
significant digits than binary64 carries are rejected with a located diagnostic
instead of being silently rounded by a later hop, whether authored in TOML or
sent as a structured App Server value; the native writer can never emit one.
App Server requests are judged on their raw text: a JSON decoder rounds a
literal before any decoded value exists, so the server reads each literal
inside a declared `request_params`/`requestParams` member of the request schema
before decoding, and refuses a lossy one as Invalid params naming neither key
nor value.
`9007199254740992`, `0.1`, `1e300` and every other binary64-exact value
round-trip unchanged. A value that needs more precision belongs in a JSON
string if the provider accepts one.

#### Model Profiles

- A Model with `profiles` declares a nonempty collection and a `default_profile`
  naming one of them, and must not declare model-level `request_params` — not
  even `'{}'`.
- A Model without profiles must not declare `default_profile`; selecting any
  profile for it fails.
- Models and profiles do not declare a reasoning capability or enabled flag.
  Provider-native `request_params` control reasoning. Returned thinking blocks
  determine the reasoning content shown for each response; absence of a block
  does not classify the model.
- A profile `max_output_tokens` is a positive default no greater than the
  Model's hard maximum.
- Profiles never inherit: neither from the Model nor from another profile.

#### Optional reasoning order

`reasoning_profile_order` optionally declares all of one Model's Profile
identities from lower to higher reasoning strength. It is an authored relative
declaration, not a measured guarantee about quality, speed, price or provider
support. Names and native parameters have no inferred ranking semantics.

For the three Profiles above, `["fast", "balanced", "precise"]` is complete.
Omit the field entirely to leave the Model unconfigured; a singleton Model may
declare its singleton Profile. `[]`, missing identities, duplicates, identities
belonging only to another Model and orders on a Model without Profiles fail
native validation. Authorized diagnostics name missing, repeated or unknown
identities; automatic repair receipts retain only the safe field/category.
Invalid orders are never sorted, completed or cleared automatically.

Profiles, default and order belong to the same complete Model transaction.
Workspace replacement does not merge arrays with the User definition. A complete
Workspace Model omitting the field intentionally has no order; removing that
override restores inheritance. Invalid writes and stale revisions commit nothing.

In Web Settings, **Reasoning order (low to high)** starts **Not configured**.
Configure seeds an identity-sorted draft, with no inferred strength. Move controls
change that draft; Save accepts it. New Profiles are appended to a configured
draft for review, deletion removes the same identity from both collections, and
deleting the final Profile omits the order. Clear removes only the order. Reset
and Cancel restore the form's baseline, including membership and order.

Full catalog views expose optional camel-case `reasoningProfileOrder`; authored
TOML/Settings documents use `reasoning_profile_order`. Absent fields serialize as
omitted. Frozen invocations know only their selected Profile and omit the order;
bounded selection headers also omit this complete metadata. Ordinary Profile
lists, `profile_position`, pagination and workflow selection retain their lexical
enumeration, independent of semantic order. Existing revision fences still apply.

The default Profile remains independent. Primary and Summary/Title/Classification/
BTW policies, parameters, budgets and frozen Attempts are unchanged. No reasoning
parameter mapping or task-specific automatic selection is implemented; compaction
and title generation do not yet consume this metadata.

#### Resolution

The effective native object has exactly one base and one shallow overlay:

```text
Model without profiles:  model request_params    + selection overrides
Model with profiles:     selected profile params + selection overrides
```

The overlay is top-level only: nested values are replaced atomically and a JSON
`null` is a real value, not a deletion. An override may add unrelated keys but
may not repeat a top-level key the selected profile declares, whatever its
value. That failure names the Model, the Profile and the override layer, never
the key: a provider-native key is authored content as opaque as a value.
Protocol-owned
fields — model identity, messages/input/instructions, tools, streaming, provider
continuation state and every output-token field — are protected in every layer
and again at final wire construction. The output budget is the explicit
selection limit, else the selected profile default, else the Model hard maximum;
no limit may exceed the hard maximum. Compaction determines its summary output
allowance automatically from model capabilities. An omitted `profile` selects `default_profile`; an
unknown or inapplicable explicit profile fails without fallback.

The Root `agent.model` object contains `model` and optional `profile`,
`request_params`, `max_output_tokens`, and one shared `auxiliary` policy. An output limit is
`{ mode = "catalog_default" }` or `{ mode = "limit", tokens = 2048 }`. Auxiliary selection is
`{ mode = "session" }` or `{ mode = "explicit", model = "..." }` with an independent Profile
strategy `{ mode = "lowest" }` (default), `{ mode = "model_default" }`, or
`{ mode = "explicit", id = "..." }`. An omitted auxiliary policy means Follow Session + Lowest.
Lowest uses the first Profile in that model's validated `reasoning_profile_order`; with no order,
the model default Profile (or unprofiled parameters) is used. Follow Session selects the Session
primary model without copying its already-resolved Profile or Session request-parameter overrides.
TOML auxiliary `request_params` is a JSON object string, while native/client protocol values are
structured objects. Both apply the same shallow overlay, Profile key ownership, protected fields
and Model hard output limit. The whole selection is replaced together. Domain defaults are evaluated
inside that winning object. An admitted Attempt freezes the complete resolved invocation — Model,
Profile, output budget and parameters — so later configuration changes affect only later admissions.

Summary, Title, Classification, and BTW share this one policy and each freeze at their own admission
boundary. Technical retries reuse that captured invocation. Bounded source/effective/model views
retain the shared auxiliary policy in inline values, deferred reads and current-revision collection
pages. These observations grant no execution authority. Web Settings and TUI expose one Auxiliary
Model picker and Profile strategy; native, Web and TUI primary-model changes preserve an explicit
auxiliary choice.

### Root Agent

`agent` supports `description`, `model`, `tools`, `skills`,
`plugins`, `agents`, `workflows`, and `agents_md`.

Every primary Agent request includes rustX's built-in coding-assistant guidance
and execution working directory. The effective System Prompt starts with that
guidance, then includes any named Agent profile instructions, project instructions
selected by `agents_md`, certified-extension sections, and visible Skill guidance.
In WebUI User Settings, Agent → Global instructions edits
`~/rustx/.agents/AGENTS.md` directly. The Workspace root's `AGENTS.md` holds
project-specific rules.
Auxiliary summary requests retain their separate task-specific input.

```toml
[agent]
skills = ["review"]
agents = ["reviewer"]
workflows = []

[agent.tools]
mode = "hybrid"

[agent.tools.native]
todo = "direct"
read = "direct"
find = "direct"
grep = "direct"
ls = "direct"

[agent.tools.sources]
github = { exposure = "direct", selection = ["search"] }
reference = { exposure = "code_mode", selection = "all" }
"python:analysis" = { exposure = "direct", selection = "all" }
unused = { exposure = "disabled", selection = "all" }

[agent.agents_md]
inherit = true
```

Set `agent.tools.mode` to `direct`, `hybrid` (default), or `code_only`.
Each native tool or group accepts `direct`, `code_mode`, or `disabled`.
In Hybrid, a Direct tool also runs through scripts. Direct mode leaves
script-only choices unavailable. Code Only routes business tools through
`codemode`. The runtime supplies Jobs, Agent controls and resource helpers
when the corresponding grants need them.

The Python tools page edits standalone packages in the selected Execution
Client's User or Workspace `.agents/tools/<name>/` directory. Use lowercase
letters, digits and single internal hyphens in package names. The editor
handles up to 64 UTF-8 files totaling 128 KiB, with `server.py`,
`requirements.txt`, optional `permissions.toml` and additional Python modules
at the package root. Use an external editor for larger packages, nested
modules or additional assets. The runtime can still use these packages.

Opening a file checks Python locally in the editor. Loading tools for a
trial imports the saved server and can install dependencies and run its
initialization code. A trial runs under the Execution Client's OS account
with the Workspace as its working directory. Only load packages you trust.
Agent exposure controls govern Agent calls. A manual trial is a direct
user action and can change files or access the network.

MCP and Managed Python policies require both `exposure` and `selection`.
Select `"all"` or distinct exact raw names. An MCP `tool_exposure` map overrides
the source default per selected raw name. See [tool owners, exposure, and Code
Mode](tool-source-selection.md) and the [tool reference](tool-reference.md).

An enabled `"all"` policy with an admitted source binding grants MCP Resources,
including for Managed Python. One or more grants automatically compose one
set of three native Tools `list_mcp_resources`, `list_mcp_resource_templates`,
and `read_mcp_resource`. The helpers use the Agent's frozen grant set. Exact and
disabled policies grant no Resources, and an independently prepared Workflow or
hook source does not confer Agent access. The helper names are reserved.

The helper negotiates the source on demand if needed and checks Resources
support on that transport before dispatch. A peer without Resources reports
`unsupported` for its source while the frozen helpers remain available. Peers
with only Resources, empty listings, or only URI templates can serve helpers.
Admission fetches no resource listings or bodies.

Both list helpers require `server` and accept the peer's optional `cursor`.
Pass `nextCursor` unchanged to the same server. Reads require `server` and
`uri`, including expanded templates. Only that peer interprets a `file://` URI.
Direct access requires direct exposure for both helper group and server.
Individual tool overrides cannot grant Resources. Large outputs use Client
paths. Resource contents remain untrusted tool output.

Named and Workflow Agents freeze their own Resources grants and execution bindings.
An All policy can admit a resource-only source with zero ordinary Tools. Later
configuration changes affect future admissions. An existing Named Agent retains
its frozen grants across `send_message` activations.

A Workspace policy replaces the entire User policy for that source, including
selection, exposure, and exact overrides. Use `disabled` to shadow it. Remove the Workspace
entry to restore inheritance. An empty source map changes no entries. The Agent
allowlist is a complete array, default empty. `agent.workflows` is the one
accumulating unit. The User and Workspace arrays are merged, and each enables
only the Workflow files its own scope owns. A Global file enabled in User
`rustx.toml` is enabled in every Workspace that does not shadow it, and a
Workspace enables its own files. The Workflows page edits it one
file at a time (`workflow_enabled`). Dispatcher capabilities follow admission
of those selections. Definition existence never selects a resource.

`agents_md.inherit` defaults to true. Automatic instruction discovery reads
`AGENTS.md` from `~/rustx/.agents/`, then from the resolved Workspace root.
The global directory stays bound to the User home even with an explicit
`--config`. Coincident global and Workspace paths contribute only once.
Setting `inherit = false` excludes both scopes from the prompt.
All instruction files must be UTF-8; one optional leading BOM is removed.
Each nonempty file is rendered in the System Prompt as
`<project_instructions path="/absolute/source/path">` followed by its content
and `</project_instructions>`. Source paths are escaped for the attribute;
file contents are preserved after BOM removal.

Files are resolved by the native resource owner and captured with the
generation. Source edits affect later configuration captures; an admitted
request and its reconstructed history retain the original content and source
markers. Named children inherit the parent generation's frozen automatic chain
according to their own `agents_md` policy, without rediscovering the filesystem.
Root has no child timeout field; it belongs to named profiles.

### Native Extensions

Select `todo`, `goal`, or `scheduler` under `[agent.tools.native]`.
All three default to disabled. Named and Workflow Agents can select Todo.
Goal and Scheduler require Root. Disabling Todo preserves committed lists.
Disabling Goal disarms pursuit until authorized resume. Disabling Scheduler
management leaves existing [schedules](scheduler.md) running.

Agent Status supplies eligible Todo reminders, background updates and Code Mode
changes automatically. Time defaults off. To include local time, set

```toml
[agent.context.time]
enabled = true
timezone = "Asia/Tokyo"
```

Use `tools.mode`, `tools.native` and `context.time` in named Profiles and
Workflow Agent overrides. Obsolete `codemode`, `builtin`, `derived` and Agent
`plugins` settings require an explicit rewrite. Automatic repair leaves these
files unchanged.

### Agent Plugin packages

An Agent Plugins 1.0 directory contains a root `plugin.json` with the 1.0.0
schema URL and a manifest `name`. `version` is an optional opaque string.
Each optional `skills/<name>/SKILL.md` declares its directory name in YAML
frontmatter. Optional `mcp.json` declares `mcpServers` using the 1.0.0 MCP
schema. Bundled scripts and assets can live beside these files.

A package can declare additional rustX resources in `plugin.json`. The following
example uses the same file formats as standalone resources.

```json
{
  "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
  "name": "cad",
  "version": "2",
  "extensions": {
    "rustx": {
      "category": "Design",
      "icon": "lucide:pen-tool",
      "agents": ["reviewer"],
      "workflows": ["release"],
      "hooks": ["check"],
      "python": ["geometry"]
    }
  }
}
```

The loader reads `agents/reviewer.toml`, `workflows/release.yaml` and
`hooks/check.toml` relative to the package. Lists, category and bundled Lucide
icon are optional. Undeclared files stay private to the package. Each agent,
workflow or hook name
starts with a lowercase ASCII letter and uses lowercase letters, digits,
underscores or hyphens. Runtime identities use `plugin_<manifest-name>__<name>`
with dots replaced by underscores and a 64-byte limit on the full ID.
A workflow in this example can call `plugin_cad__reviewer`. Conflicting
standalone identities prevent activation. A child selecting a plugin receives
eligible skills, MCP servers and hooks only.

The Python entry loads a Managed Python package from `tools/geometry/`.
Supply a `server.py` exporting a FastMCP instance called `mcp` and a
`requirements.txt` file, which may be empty. Use lowercase letters, digits
and single internal hyphens for the package name. Choose a name distinct
from every server in `mcp.json`. The Execution Client prepares this package
from the retained plugin release when it starts the server. Configure
exposure and approval rules for `plugin:cad:geometry` in Plugins. Omit
`permissions.toml` from bundled Python packages. The exclusion
`mcp:geometry` disables this package independently.

Manage these resources in Plugins. The package switch preserves individual
choices. For example, `disabled_resources = ["agent:reviewer", "hook:check"]`
in `[plugin_packages.cad]` leaves the workflow enabled. Use `workflow:release`
to disable it too. A workflow still needs all of its dependencies to pass
admission. `skill:review` excludes a skill when the root selects all skills.
With an exact root selection the Web skill switch edits that list. In the TUI,
package exclusions and root selection are separate actions. `mcp:tools` stops
the bundled server without changing its exposure, tool selection or permissions.

A Workspace entry containing only `disabled_resources` excludes those components
from the inherited User package. It leaves the source, permissions and hook
authority unchanged. The special exclusion `package` pauses an inherited
package while keeping its other exclusions. Resuming removes only `package`.
Remove the last exclusion to restore full inheritance. A binding with a source
or permission policy must specify `enabled`. Explicit Session
pins do not mount hooks. Use the inherited User or Workspace binding for hooks.

Only enable trusted packages. A User binding can run enabled User hooks.
Workspace bindings require a separate User grant for each hook, including
when they refer to a User installation. Review the command or MCP call in
the plugin details before activation. Opening the preview does not run or
authorize it. A hook disabled by its file cannot run.

Install a directory under `~/rustx/.agents/plugins/<binding>` on the Server
for User scope, or `<workspace>/.agents/plugins/<binding>` on the Execution
Client for Workspace scope. Use a real directory for the installation slot.
Symlinks to installation directories are rejected. Installation makes a
package available to enable.
Sessions persist small choices under `SessionResources.plugins`. A Session
has no package directory and its TOML rejects `plugin_packages`.

```toml
[plugin_packages.cad]
enabled = true

[agent]
skills = ["cad:review"]

[agent.tools.sources]
"plugin:cad:tools" = { exposure = "direct", selection = ["search"] }

[plugin_packages.cad.mcp.tools.tools.search.permissions]
plan = "ask"
automatic = "default"
full_access = "allow"
```

Here the raw server is `tools` and the raw tool is `search`. For a server-wide
permission set, use `[plugin_packages.cad.mcp.tools.permissions]`. The complete
three-mode object follows ordinary MCP permission rules. An optional
`reference = { scope = "user", binding = "cad", version = "1.0.0" }` under
`[plugin_packages.cad]` selects a physical installation. Omit `reference` to
use the same binding in the authoring scope. To enable a User installation
from Workspace scope, use `reference = { scope = "user", binding = "cad" }`.
The App Server resolves the current User authority when it captures the binding.
Add `version` to select a declared release explicitly. User bindings can select
only User installations.

| Operation on binding `cad` | Effective behavior |
| --- | --- |
| Enable in User `rustx.toml` | Workspaces and Sessions inherit the whole package. An unbound installation contributes no capabilities. |
| Enable in Workspace `rustx.toml` | Replaces the User binding for this Workspace, including its component policy. The two packages' Skills and servers never merge. |
| Bind an exact reference in Session inputs | Overrides both lower scopes for this Session. The reference identifies the source, manifest name and release. |
| Disable | `enabled = false` shadows lower bindings. A Session uses the explicit `disabled` choice. Installed files and data survive. |
| Restore inheritance | Remove the local TOML binding or clear the Session choice. The next lower binding takes effect. |
| Remove an installation | Removes the owning User or Workspace directory. Saved bindings survive and can become unavailable. Removal preserves existing leases and plugin data. |

An invalid or unavailable winner hides lower bindings. For different enabled
bindings claiming one manifest name, Session precedes Workspace, then User.
The first binding in key order wins within a scope. Inventory identifies the
collision. A bad manifest excludes the package, a malformed `mcp.json` excludes
its MCP entries, and a bad Skill or server entry excludes only that component.
Legacy HTTP+SSE entries receive an unsupported-transport diagnostic. Broken
or escaping symlinks inside a package are skipped. Directory imports report
a bounded list of skipped relative paths in the receipt and plugin inventory.

The host enumerates immediate installation directories and watches their
manifests. The host reads Workspace plugin directories over Execution Protocol v25.
Update the Client and Server together. Each page has up to 128 names. The host
continues after the last name under the same directory revision. A changed
revision invalidates the scan. A package's parsing budget applies independently
of other packages and unrelated files in the collection.

A declared version can reuse the retained Client package across Sessions.
Publish changed assets under a new version, or force reload the installation.
Force reload advances the host-owned `.agents/.rustx-plugin-state.json`
revision for the release at the installation’s owning scope. All Sessions using
that release take the new generation at their application boundary. Their
saved pins and User and Workspace TOML stay untouched. The host retains the
latest refresh identity for each release of a live installation. When the
state spans multiple files, the host writes immutable, digest-verified pages
under `.agents/.rustx-plugin-pages/` before conditionally publishing the head.
Keep these pages with the head when moving or backing up the collection.
A missing or altered referenced page makes the observation incomplete.
A normal refresh checks the manifest and reuses a matching version.
Unversioned packages refresh to a new generation on explicit refresh. A fresh
Client pairing also changes their key.
A saved version pin can recover an older package while the selected Client
retains the exact release. There is no permanent release archive.
The Client cache holds up to 256 plugin authorities. Before admitting a new
one, it recovers interrupted initialization and retirement in batches under
the collection lock. Only inactive, ownership-marked authorities can be
evicted. A running process can retain its lease after the catalog releases
its own. If every authority is busy, retry after a lease or sync ends.

The stdio process sees the retained directory as `PLUGIN_ROOT` and writable
installation data as `PLUGIN_DATA`. Install external commands and interpreters
on the Execution Client. Plugin inventory shows launch failures for MCP servers
in an adopted Session. Updating, force reloading or pinning an
older release preserves that data. Different generations can run concurrently
against it. The plugin author owns format compatibility and migration. Stop
Sessions using the installation before a destructive migration. An operator
rolling back a release must separately restore compatible data if needed.

Packages contribute Skills and MCP servers. The supported installation input
is a directory. Marketplace discovery, Git and ZIP installation, automatic
updates, dependency installation, draft package Hooks and executable extension
SDKs are outside this contract. See the [working example](../examples/local-runtime/agent-plugins/README.md).

### Runtime policies

Context compaction adjusts automatically to the selected model. Remove the obsolete
`[context]` table, including `reserve_tokens`, `keep_recent_tokens` and
`summary_output_cap`, from existing configuration files.
Timeouts, waits and deadlines use seconds. Whole and fractional values are accepted
with millisecond precision. For example, `0.001`, `0.5` and `30` request
one millisecond, half a second and thirty seconds. Out-of-range values and
values requiring finer precision are rejected. Fractional values must also round-trip
through numeric storage without changing the decimal value.

`model_timeout_policy` has positive `response_start_timeout_seconds` and
`stream_idle_timeout_seconds`, each defaulting to 300 seconds.
`tool_deadline_policy` has positive `hard_deadline_seconds`
(default 120 seconds) and `idle_liveness_seconds`, either `{ mode = "disabled" }` or
`{ mode = "window", seconds = N }`. Meaningful progress can satisfy an
idle window but cannot extend a hard deadline.

Bash waits in the foreground for 120 seconds by default. Set
`timeout_seconds` to override the foreground wait. A process still running at the threshold
continues as a Job. `run_in_background: true` skips the wait. Background Bash
has no default deadline. Code Mode has no default script timeout. Its optional
first-line `timeout_seconds` bounds only work the script still owns. See
[Jobs and Agents](jobs-and-agents.md).

Initial MCP readiness uses a separate native policy in `rustx.toml`:

```toml
[mcp_startup_policy]
wait_timeout_seconds = 15
```

The product default is 15 seconds. The value must be positive and the
resulting deadline must fit the native monotonic clock. A Workspace
`[mcp_startup_policy]` replaces the entire User policy. An empty table restores
the product default. Omitting the table preserves the inherited policy. Provenance belongs to the winning object, including its defaulted member.
Native source round trips preserve this object even when an editor has no control
for it.

The startup wait covers required preparation, including MCP Direct sources that
need discovery and sources used by admitted Workflow Tool nodes or MCP hooks.
Direct can use a qualified catalog snapshot for declarations without opening a
Session connection. Script-only MCP discovery runs in the background after activation.
A named query or call can wait for the selected server. A direct override requires direct preparation even
in `code_only`. An All Resources helper can negotiate its selected source on demand.

Without already accepted executable intent, preparation before submission consumes
none of this budget. Native captures the first submission intent before any
MCP-dependent load, attach, claim or wait. The deadline is
`submission_received_at + wait_timeout_seconds`. The whole selected batch shares
it, including remaining queueing,
negotiation, all tool pages and validation. Waiters, handoff and reconnect never
extend it; ordinary later messages sharing that initialization do not incur a
new startup wait. A cold Conversation load after unload creates a new physical
initialization and uses its first accepted submission needing preparation; it
adds no artificial full-budget wait per message. The policy does not change
model-response timeouts, Tool execution deadlines or MCP protocol
negotiation/fallback behavior.

The first-submission receipt is accepted synchronously for an exact Session/node
before native asynchronous catalog resolution. Matching early preparation and
new loading owners consume the same receipt; loading or catalog latency cannot
postpone the clock. Client reconnect, repeated intent and source-phase transitions
do not restart it. A receipt belongs to its admitted request and initialization,
not to a separate draft or durable Session lease. Unload/drain fences its retired
initialization from late activation.

Already-durable Pending Inbox or safe adopted-turn continuation counts as accepted
executable intent. Native load/headless entry captures a prospective monotonic
receipt before metadata or allocation claim; read-only existing recovery evidence
recognizes it before source preparation, including selected managed Python.
Empty/completed history alone does not arm a budget. An earlier recovery receipt
recognized after a later Send tightens their shared absolute deadline; it never
extends it or creates a new wait. Recognition leaves native history reconciliation
and replay ownership unchanged.

`subagents.max_concurrent` is global child capacity, not a Root delegation
allowlist. `environment` maps variable names to literal strings in the authored
document. Those literals are secrets on the same terms as a Provider credential:
every projection that leaves native authority carries the identities alone, so a
client can discover, attribute and override an environment variable without ever
reading its value.

Native tools and MCP bindings default to foreground ownership. Bash model
calls can request background execution with `run_in_background`.
Tool-level `native_tools` / `mcp_tool_policies` execution overlays are removed
and rejected as unknown fields. Permission is owned by `approval_mode` plus
resource three-mode overrides. Python uses the same invocation engine with
native source policy; it has no separate authored policy engine. Runtime
control and extension tools keep their domain-owned policies.

`app_server` accepts optional positive bounded `max_resident_runtimes` (unset /
`None` by default so server residency is uncapped; when configured, `1..=256`),
plus `max_connections` (32), `max_external_attachments` (64), `idle_grace_seconds`
(300), and `shutdown_deadline_seconds` (30). It is User-authored process policy.
Workspace authoring is rejected and application cannot rebind the process.

### Lifecycle hooks

Declare a hook as a `[[hooks]]` entry in `rustx.toml` or as a standalone file
at `~/rustx/.agents/hooks/<rule-id>.toml` or
`<workspace>/.agents/hooks/<rule-id>.toml`. The filename stem supplies the
standalone rule's ID. Write the remaining rule fields at the top level of the
file. The editor schema is `schemas/hook.schema.json`.

In **Hooks**, select a rule to edit it. New rules and copies use separate
files. Edits keep each rule in its original file. Set `enabled = false` to
pause a rule. Paused rules stay in the list and make no requests for MCP tools.
Rules default to enabled.

The runtime matches User rules first, then Workspace rules. Within each
scope, it reads inline rules in declaration order, followed by standalone
files in lexical filename order. IDs must be unique within a scope across
both formats. A tool phase can select an exact native Tool ID. Rules without
a selector match every eligible call in that phase.

```toml
[phase_budget_seconds]
pre_tool_use = 4
post_tool_use = 2.5

[[hooks]]
id = "review-bash"
phase = "pre_tool_use"
tool_id = "builtin:bash"
deadline_seconds = 2
handler = { type = "command", argv = ["/opt/rustx-hooks/review-bash"], cwd = "." }
```

This example defines a separate observer in `.agents/hooks/observe-result.toml`.

```toml
phase = "post_tool_use"
deadline_seconds = 1
[handler]
type = "mcp_tool"
server = "audit"
tool = "record"
arguments = { call = "${event.tool_call_id}", status = "${event.result.status}" }
```

Each phase defaults to 30 seconds. A handler receives the smaller of its
deadline and the remaining phase budget. The PostToolUse clock starts when
the sibling result batch commits. A slow tool therefore leaves its observers
their configured wait budget. Recovery includes downtime in elapsed time.

Both User and Workspace command handlers execute on the admitted Session
Client. Relative executable names resolve in the configured Workspace working
directory. The command receives a single version-1 JSON event followed by EOF.
It writes one JSON reply to stdout and exits successfully. The phase determines
the valid decision.

| Phase | Valid replies inside `result` |
| --- | --- |
| `session_start`, `user_prompt_submit`, `pre_tool_use` | `{"decision":"allow"}` or `{"decision":"deny","reason":"..."}` |
| `post_tool_use` | `{"decision":"observe"}` |
| `stop` | `{"decision":"allow"}` or `{"decision":"continue_once","reason":"..."}` |

For example, a passing gate writes `{"version":1,"result":{"decision":"allow"}}`.
A tool-phase event includes `version`, `phase`, `conversation_id`,
`attempt_id`, `tool_id`, `tool_call_id` and `arguments`. An observer also
receives the canonical result status, duration, exit code and bounded result content.
A Stop event identifies the committed Assistant message with `assistant_message_id`.
The `assistant` field contains its text prefix and `assistant_truncated` records whether the prefix was shortened. MCP handlers return the same reply in
`structuredContent`. In argument values, an entire event reference preserves the
field's JSON type. Interpolated fields must be scalar. `$${` emits a literal
`${`. References to absent or disallowed fields fail the handler.

Workspace rule authorization belongs to `[[hook_grants]]` in User configuration.
A grant identifies the canonical `workspace`, the `rule_id` and its
`execution_digest`. MCP grants also require `tool_contract_digest`. The
runtime compares the Client executable and directory identity, argv, environment
bindings and credential references for commands. For MCP it checks the effective
transport definition before hook-only demand and the published tool contract
before invocation. Authorized MCP hooks prepare their exact targets independently
of Agent source policy and add no Agent Tools or Resources. Hook file changes
apply to later admissions. Existing obligations keep their frozen rule and target,
subject to current authorization. Disabling a rule prevents pending dispatch.

Review a Workspace hook before allowing it to run. The Server checks the
target again when you confirm. For an MCP hook, load the server’s tool list
first. The editor uses the saved tool definition and never starts the server
to inspect a hook. The Hooks menu shows the rule’s source path. Conversation Trace contains the execution evidence.

Grant digests are lowercase SHA-256 of the compact JSON bytes emitted by
the native typed serializer. For a command, hash the array containing the
Client’s `InspectHookCommand` target, the rule’s Workspace-scope boolean
and the complete authored rule. For MCP, hash the array containing the
canonical Workspace path, server ID, Client-owned and Workspace-source
booleans, effective server document, rule scope boolean and rule document,
in that order. For `tool_contract_digest`, hash the negotiated
`CanonicalMcpTool` with `app_uri` omitted. Hooks never open an App. The contract
retains the top-level tool title and ignores `annotations.title`. Adding, removing
or changing a behavior hint requires a new grant. Environment and header
references keep their authored names in the digest. Moving an unchanged rule
between inline and standalone TOML preserves its execution digest. A replaced
executable, changed rule or
changed tool contract requires reviewing the new identity before granting it.

## Exact overlay matrix

User is lower priority than Workspace. These are explicit typed replacement
units; there is no recursive TOML merge.

| Domain | Atomic replacement unit | Explicit empty behavior |
| --- | --- | --- |
| Independent scalars | `agent_id`, `approval_mode`, Root `description` individually | Empty strings undergo the field's validation |
| Providers | Complete `providers.<name>` | An incomplete Provider fails; `{}` map replaces no identities |
| Models | Complete `models.<name>` | An incomplete Model fails; `{}` map replaces no identities |
| Root model | Complete `agent.model` | Missing required model fails; optional members use domain defaults |
| Native selection | Each `agent.tools.native` entry | Omission inherits. `disabled` denies access |
| Tool mode | `agent.tools.mode` | Omission inherits |
| MCP source policy | Complete `agent.tools.sources.<server>` object | `exposure = "disabled"` shadows inherited access. Removing the entry restores inheritance. |
| Python source policy | Complete `agent.tools.sources."python:<package>"` object | Same as MCP source policy. |
| Skill visibility | Complete `agent.skills` value | `[]` exposes none; `"all"` exposes valid eligible packages |
| Time | Complete `agent.context.time` preference | Omission inherits, an empty table disables time |
| Agent Plugin packages | Complete `plugin_packages.<binding>` object | `enabled = false` shadows the lower binding |
| Agent delegation | Complete `agent.agents` array | `[]` permits no named Agents and composes no Agent controls |
| Workflow enablement | `agent.workflows` array, merged across User and Workspace | `[]` adds none; it never disables a Global Workflow |
| Project guidance | Complete `agent.agents_md` object | `{}` uses inherit=true |
| Model timeouts | Complete `model_timeout_policy` object | `{}` restores product defaults |
| Tool deadlines | Complete `tool_deadline_policy` object | `{}` restores product defaults |
| Initial MCP readiness wait | Complete `mcp_startup_policy` object | `{}` restores the 15-second product default |
| Runtime child capacity | Complete `subagents` object | `{}` restores product defaults |
| Environment | One `environment.<variable>` string | Empty string is an authored empty value; `{}` replaces no identities |
| Process policy | Complete User `app_server` object | Defaults inside that object; Workspace rejected; restart required |
| Resource definitions | Complete same-name resource | Malformed higher resource still shadows lower resource |

Absence contributes no replacement. An empty identity map names no replacements
and never erases unrelated identities. Source deletion removes that source's
definition; prospective resolution can then select the other ordinary scope.
This is explicit removal, not fallback from an invalid higher definition.
Provenance records the winning object for its defaulted members as well as its
explicitly supplied members.

## Resources and admission

For a bound Session the Server loads its standing User configuration from
`~/rustx/`. The admitted Client supplies the Workspace view, including its
`.agents/mcp.toml`. A Workspace Skill or MCP service which overrides the
same User identity emits a warning. MCP replacement selects one complete
service before resolving credentials.

A Workspace HTTP MCP service connects from the Server. Ordinary literal
headers are allowed. To use a Client environment reference, the Client
operator grants the service, HTTP origin and variable at startup. For example,
`--mcp-env search https://search.example.com SEARCH_TOKEN` permits the
`search` service to reference `$SEARCH_TOKEN` on that origin. Repeat the flag
for each required variable. Each lookup returns only the requested granted
values and lives with its service binding. An HTTP `sensitive_headers`
reference in the Workspace also requires a matching Client grant. The local
sibling starts with a minimal environment. Automatic installed `rustx web` and
`rustx tui` support Workspace HTTP services with literal headers. A service
requiring a scoped credential uses a separately operator-started Client with
its own environment and explicit `--mcp-env SERVICE ORIGIN NAME` grants. The
automatic sibling does not forward ambient Host credentials. See the
[bound Session credential boundary](execution-protocol.md#bound-session-resource-policy).
Host-authored HTTP services use the Host credential snapshot. Workspace
stdio runs on the Client with its declared literal environment. The installed
Web launcher binds its WebUI carrier and App Server to loopback ports 7217 and
7218 by default; the WebUI carrier relays the App Server WebSocket same-origin,
so only 7217 needs forwarding; see [Single-machine bundle](installation.md#single-machine-bundle)
for the CLI overrides and SSH forwarding.

For every Agent, Workflow, Python package and MCP identity, the Workspace
definition shadows the complete User definition. Shadow selection occurs before
validation. An invalid Workspace duplicate never restores a valid User duplicate.
Unused invalid resources yield bounded ordered diagnostics; selecting an invalid
resource fails the typed resolution or admission operation. A malformed collection
whose identities cannot be read cannot expose lower definitions through fallback.

Skills are discovered from `<workspace>/.agents/skills` and
`~/rustx/.agents/skills`, in that order. Collection and instruction symlinks
may resolve outside these directories. The first valid definition of a name wins. The root Agent advertises eligible Skills
by default, with exact selections and `[]` available in `agent.skills`.
The system prompt includes names, descriptions, and real instruction paths
when Read or Bash is available. Skill bodies and supporting files are read on
demand. `disable-model-invocation: true` keeps a Skill in the management catalog
and out of the automatic prompt. Child Agents receive frozen Skill metadata.
See [Skill discovery](skill-discovery.md).

Named Agents use complete TOML profiles at `agents/<name>.toml` with description,
instructions, optional model selection, tools, skills, hooks, plugins,
project guidance and optional `timeout_seconds`. See
[resource inheritance](agent-profiles.md#resource-inheritance) for group switches
and exceptions. There is no `worktree` table:
every Agent runs in the Session's shared workspace, and an authored `worktree`
table is refused (#462). See [`agent.schema.json`](../schemas/agent.schema.json).
There is no Root Tool or Plugin ceiling. Root's explicit `agent.agents` array
controls whether delegation is allowed. Omitted child model means the invoking
Attempt's already-frozen effective model, including deliberate Session selection.
It never rereads the current Root default. Child admission freezes the complete
profile and generation. Existing child-scope restrictions remain domain-owned.

Standalone MCP definitions live in `.agents/mcp.toml`. Agent Plugin packages declare their own servers in `mcp.json`.

```toml
[mcp_servers.github]
type = "stdio"
command = "github-mcp"
args = []
env = { GITHUB_MODE = "readonly" }

[mcp_servers.search]
type = "http"
url = "https://example.invalid/mcp"
headers = { "X-Client" = "rustx" }
sensitive_headers = { Authorization = "$SEARCH_AUTHORIZATION" }
```

The bounded schema accepts `type` (`stdio` or `http`), `command`, `args`, literal
`env`, `sensitive_env`, `cwd`, `url`, literal `headers`, `sensitive_headers`, and HTTP `auth`.
See [HTTP MCP sign-in](mcp-oauth.md) for OAuth and Bearer setup.
Transport-specific combinations are validated; a sole `command` or `url` can
identify its transport. There is no `enabled` activation field. Relative source
paths are resolved by their native definition owner. Secrets use explicit
environment references and never splice across resource shadowing:

- `stdio` MCP runs on the admitted Client with its declared literal `env`.
  Bound Sessions reject sending Host `sensitive_env` values to a Client
  `stdio` process, and Workspace `stdio` does not receive Host credentials or
  Client HTTP credential grants.
  Spell scripts and other path arguments with an absolute or dot-relative path
  (for example, `./server.py`) so the Host resolves them and the Client
  validates them. Generic option values such as `--config=production` stay
  unchanged; use `--config=./server-options.toml` to declare an input file. Supported
  launcher options, such as `env --chdir` and Bash `--rcfile`, also accept bare
  paths. URLs remain unchanged.
- HTTP MCP supports `sensitive_headers` (and `$VAR` references in Workspace
  definitions). User-scoped HTTP services under `~/rustx/` resolve
  `sensitive_headers` from the Host credential snapshot. Workspace-scoped HTTP
  services resolve referenced `$VAR` and `sensitive_headers` only from explicit
  Client `--mcp-env SERVICE ORIGIN NAME` grants when the service is prepared.
  A restored Agent requests fresh grants for its frozen service, origin and
  variable references. Credential values remain outside Session durable storage.
  Live tool discovery rejects declarations containing these granted values
  before publishing them to a model or the Workflow tool catalog.

Discovery captures definitions and inert Python package bytes. Root selection
produces finite Root demand. Merely listing a Named Agent creates no demand for
that Agent's MCP or Managed Python sources. Child demand begins at admission.
Workflow Tool nodes and authorized MCP hooks prepare their exact targets through
native admission. The source owner resolves credentials and prepares only the
bindings and declarations that admission requires. Unreferenced definitions
remain inert. See [Workflow authoring](workflow-authoring.md).

Required MCP discovery runs concurrently under the native four-source bound.
The first executable Attempt waits for the initial preparation batch to settle.
Direct MCP can admit Tool declarations from a qualified snapshot, with the
Session connection and live contract checked at use. A catalog miss and live
Workflow or hook demand require negotiation and complete discovery during
preparation. Code Mode alone never gates the first request on discovery. Direct All requires a
complete catalog, which may be empty. Direct Exact also requires every selected
name from its configured source. Missing credentials, failed discovery, timeout,
or a missing selected name rejects the candidate before the first model request.
Named Agents prepare their own Direct selections at invocation and reject an
incomplete child before it starts. Workflow Tool nodes and MCP hooks apply their
own admission rules. Unselected sources perform no initialization.

Deadline expiry cancels and retires pending source preparation. An expired source
cannot publish Ready from that preparation. Resource counts and occupied permits
remain until physical settlement.
Successful supported runtime retry/reconnect/catalog reconciliation under an
unchanged committed binding publishes automatically at the native idle/admission
boundary. No Reload or Retry action is needed for normal success. An active Attempt keeps its complete capability snapshot throughout
later model steps; the next eligible Attempt captures the published update.
Readiness alone starts no model request and changes no canonical history. A Busy
native lifecycle grant retains the result and defers existing admission; the
worker awaits the actual commit frontier outside the coordinator lock, keeping
native controls responsive. Per-source continuity rejects old X→Y→X completions
while unrelated Todo/context/model and sibling changes remain committed. Pure
rebase keeps an eligible recovered source together with those current resources
without another discovery.

Runtime publication cannot commit unrelated pending authored instructions,
source selection, environment or model intent. A staged authored candidate is
kept and revalidated against the new baseline before its own automatic commit.
A failed refresh retains the last successfully committed snapshot, including an
empty catalog, and reports the failure honestly. Explicit reconciliation can
retry an invalidated or Unavailable source; it does not create an automatic retry
loop. Managed Python source admission remains strict. A failed explicit refresh's
source-scoped diagnostic survives older queued success, unrelated sibling success
and a context commit. A newer successful explicit whole-batch refresh clears it;
superseded source authority cannot install its old result or diagnostic.
Public Reconcile treats a retained failure under current source authority as a
reason for that explicit retry, even when an older success has already restored
Ready and the catalog epoch. It does not schedule automatic retries.

## Save and automatic application

`configuration/sourceWrite` is a typed source CAS operation. The native writer
checks the exact byte revision, validates and canonicalizes TOML, stages and syncs
it, checks again, renames it, and syncs its parent. External edits invalidate stale
drafts. Secret retention is scoped to the same authored source.

Every source transaction has a physical authority as well as a byte revision.
When it begins, the writer opens the document's directory from `/` one
component at a time without following any symlink (source paths are canonical:
a Workspace is validated canonical, the User binding is normalized when bound)
and keeps that directory handle and its device/inode identity. The read, the
writer lock, the staged file, the atomic replacement (`renameat` inside the
handle — the linearization point) and the directory sync all go through that
one handle, so replacing or redirecting any component of the pathname cannot
move the write into another directory. Opening the directory — and creating its
missing components, for a new document — claims nothing about durability.
Immediately before the replacement the transaction confirms the directory's
path: it walks the pathname from `/` again without creating or following
anything, syncs the parent of every component — whether this transaction
created it, another writer created it a moment earlier without syncing yet, or
it was merely visible — and requires the walk to end at the admitted directory
(same device and inode); the handle is never replaced by what the walk opened.
The document must then still have exactly the expected bytes. A redirected
target is refused as `invalid_params`, as an invalid target is at entry; changed
bytes are a `source_conflict`; a confirmation sync that fails while the pathname
still names the directory is an I/O failure — all leave every source unchanged.
A committed write therefore means the published entry and every name needed to
reach it after a crash are durable, as this transaction itself confirmed them. The writer lock is
advisory: it orders rustX writers, not an external rename of the directory
itself. A directory renamed between that check and the replacement still
receives the bytes, but only the physical directory the transaction admitted;
the writer checks the pathname again after the replacement and reports
`committed_durability_uncertain` when it no longer names that directory, as it
does when the directory sync fails. An uncertain write is never replayed.

Writer artifacts have fixed-length names, so every nonreserved basename the
filesystem accepts for a source document stays writable, including names at
the filesystem's length limit. The persistent writer lock of a
document is `.rustx-locks/<sha256 of the exact basename bytes>.lock` in the
document's directory: every native writer of that document — source authoring,
automatic repair and create-only initialization — locks the same inode
exclusively, and distinct documents never share one. Writers create the private
lock directory and the lock; nothing unlinks either. Keeping every lock in that
one directory means a directory's own entries grow by at most one however many
documents were ever written there, so bounded resource scans never count lock
history. The lock directory is opened without following a symlink. Because the
lock directory and staged candidates share the namespace of the documents beside
them, those names are reserved: a User source selected with `--config` may not
use one under the case-mapping and filesystem-alias policy above (the Workspace
document is always `rustx.toml`, and Workflow IDs cannot
start with a dot). Any fixed metadata name inside a source's directory would
collide with some selectable file name, and metadata kept elsewhere would lose
exclusion between processes that share the directory, so the reservation is
explicit and enforced where the source is selected.

This source-selection policy is distinct from bounded resource discovery:
discovery excludes only the one exact `.rustx-locks` entry. Differently cased
siblings on a case-sensitive volume are ordinary counted entries. Reading at
most 1,026 raw entries and excluding at most one therefore still detects more
than 1,024 authored entries; the reservation does not widen that exemption.

Every reader of a `rustx.toml` has the same physical authority as a write.
Session resolution — Session creation and loading, configuration application
capture and preparation, the App Server process policy, `rustx config check`
and `rustx config show` — reads both documents through the same admission as
source capture and repair: admitted once, never followed, a missing directory
an absent document, and reread at the end of the capture through the admitted
directory, which the pathname must still name. A symlinked source, or a
directory replaced or redirected during the capture, is refused as an
unavailable source rather than answered from the replacement, even with
identical bytes. Session resolution holds no writer lock: rustX writers
publish only by atomic replacement after every check, so its revision fence —
every document and resource reread after the capture — makes a concurrent
write an explicit "changed during capture" failure, never a mixed capture, and
never blocks a writer. The User source pathname is bound once, when the
process binds `--config` (or the default) to its canonical path; a symlink
named there is resolved at binding, and a symlink appearing at the bound
pathname afterwards is refused like any other.

Source capture (`configuration/sourcesRead`, the read after a write and
coordinator capture) is read-only: it creates no directory, lock, staged file
or backup and changes no source. Each round admits every document's directory
once, from `/` without following any symlink and without creating anything (a
missing directory is an absent document); the shared writer lock, the bytes and
their reread are all relative to that one handle, each opened
`O_NOFOLLOW | O_NONBLOCK` and checked as a regular file on the opened
descriptor, which is then read within the 1 MiB bound. The pathname is never
resolved again to reach the document, so a symlink, FIFO or directory swapped in
at any moment is refused without its target being opened. Before a round
answers, the pathname must still name every admitted directory — including a
directory that was missing and is admitted again for the reread: a directory
replaced or redirected during the capture is refused as `invalid_params`, as at
entry, never answered from the replacement, whatever else the round reports.
Repair's own reads of a `rustx.toml`
use the same admitted read. It holds each
document's existing writer lock *shared* for the whole capture, opened without
creating or following it, so every rustX writer of that document is excluded and
other readers are not. A document without a lock has never had a rustX writer;
the capture is accepted only if it still has none afterwards. A lock that
appeared meanwhile means a rustX writer may have run unexcluded — even one whose
bytes changed back — so the capture is taken once more, now holding that lock: at
most one more round than documents. Within a round every document and resource
revision is reread after the facts are derived, so a writer outside rustX, which
no advisory lock excludes, makes the capture an explicit revision conflict rather
than a mixed snapshot. A staged candidate is `.rustx-stage-<uuid>.tmp`, created exclusively
and removed unless it is renamed into place. A document's basename is a native
filesystem name, not text: reading, locking, staging, replacement and removal use
its exact bytes, so a name that is not UTF-8 — where the operating system and
filesystem allow one — is written like any other. The App Server process
bindings still require a lossless UTF-8 representation for the JSON protocol.

Workflow and plugin membership switches show the latest choice while a save is
pending. The Web Console starts the first write immediately and keeps the last
choice for each item. Concurrent edits to the same document wait for the previous
receipt. A missing receipt requires a fresh observation before another write.
Built-in tool settings remain local until Save. Cancel discards those drafts.

A successful membership write publishes a User or Workspace revision. Each
Session checks those revisions when it next has work to admit. An application
failure belongs to the Session and leaves the saved source intact. Queued work
stays blocked until the capabilities apply. Correct the source or retry with
`configuration/reconcile`. A new submission can also retry a failed preparation.
Running Attempts keep their tools.

For other changes, native configuration coordination captures a finite immutable
input manifest after persistence and owns reconciliation independently of the RPC. Save requires no
second action. Saved source is desired state; it is not proof of effective state.
The application attempt identity distinguishes retries of the same input revision.
The source/application mutex orders commits against final candidate publication.

The finite units are execution policy, capability/resource closure, instructions,
provider/request construction, shared child capacity, and process bindings.
Independent approval and deadline policies apply to future independent Attempts.
Capability definitions, implementations, environments, MCP bindings and leases move
together. Candidate preparation happens off-side with one active preparation and
latest pending work per Session. Preparation has a bounded deadline. Failures do
not roll back independently applied units or mutate resources leased by old work.

Each Session retains its committed binding across runtime unload/load and
reconnect within an App Server process. A prepared candidate — instructions,
context policy, capability closure, Skills, model invocations and execution policy
together — is staged in the resident runtime and committed automatically at the
Session's next safe boundary, under the same coordinator lock as Attempt
admission. The boundary is narrower than idleness: a current or scheduled
Attempt, manual compaction, a manual tail, a durability failure, and background
or Subagent work that still holds the old configuration block the commit; a
pending inbox, a Goal continuation or a recovered continuation does not, so the
commit lands before that work's next Attempt captures. An admitted Attempt keeps
its frozen snapshot, fencing and resource settlement unchanged. Each scope's
desired application identity is an epoch fence: a superseded candidate can never
commit after a newer one, and a candidate whose baseline or owner moved is
superseded and prepared again. Nothing is ever asked of a client, and there is no
cache-impact consent: a commit can change the provider request prefix, which the
change fact makes explicit.

Whether a model or catalog edit reaches an existing Session at all is decided by
the effective invocations an Attempt of that Session would freeze — its primary
and explicit auxiliary selections and those of its admitted named Agents — resolved
exactly as admission resolves them: provider endpoint and credential source,
wire model, protocol, limits, compat, effective capabilities, the resolved
Profile, output budget and request parameters. An omitted
`profile` and an explicit `profile` naming the default resolve to the same
invocation, and an edited, added or removed Profile that no such selection
resolves through changes nothing for the Session's invocation: it prepares and
commits nothing, exactly as for an unselected Model.

Catalog publication is a separate contract from invocation commit. A valid
source generation's Model Catalog — the Provider unit: `models`, `providers` and
the new-Session default `agent.model` the catalog is validated with — is the
authority for future selection. It is published to an existing Session without
preparation when every invocation of that Session is unchanged, and also when the
Session's own configured Model or Profile is one the new catalog no longer
admits: the catalog is what the replacement is chosen from, and a stale Session
selection never makes a valid catalog unpublishable. The Provider unit settles on
its own: an Instructions, context or Capability change in the same generation
neither holds it back nor is committed by it. That includes the named Agents Root
admits and their definitions, which are the Capability unit's until it commits: a
newly admitted Agent is not an invocation of the committed closure, and an Agent
naming no model inherits the invoking Attempt's. What publication must preserve
is each committed Agent's own explicit selection, which resolves against the
published catalog. Those units are then prepared as
usual against the binding just published, and their candidate commits at the
next safe boundary like any other. An explicit selection committed meanwhile
recaptures the generation over the new selection; the older staged candidate's
baseline no longer matches, so it is superseded and never commits. Under the gate Attempt
admission takes, the Session's selection authority, the catalog its configuration
generation carries and its retained binding are committed together, all or
nothing, and the configuration generation advances, while the current resolved
invocations, their provider adapters and the capability snapshot are retained
verbatim. From that commit, `session/models` advertises the published catalog
and `session/setModel` (and Runtime Client `model_catalog`/`model_set`) resolve
against exactly that catalog, never unpublished sources. An admitted Attempt
keeps the snapshot and registry it froze. A failed or overtaken generation never
publishes, so the last good catalog remains the authority; a catalog the source
document cannot validate fails that generation's context units with it. When the
edit changes an invocation the Session can still resolve — its own, or what an
committed named Agent's explicit selection resolves to — the catalog arrives with
that change's commit,
together with any capability or context change of the same generation. A cold
Session receives the catalog when it next becomes resident. New Sessions start
from the Workspace's published creation catalog. A typed settings edit can
publish a validated catalog and default for new Sessions at the source commit,
including when no Session is resident. Other source units still go through their
ordinary preparation and adoption.

A configured selection the published catalog does not admit is **unavailable**.
The Session keeps it configured — nothing switches it to the catalog default or
drops an explicit Summary or Title policy — and `session/model` reports it in
`unavailable` with the native diagnostic. Its last resolved `effective` and
`summary` and `title` remain display facts only; a Session loaded with an already unavailable
selection, after residency loss or a restart, has none. While unavailable, the
Session admits no model work: `turn/start`, `turn/steer` and `context/compact`
are refused with `model_unavailable`, and inbound accepted before the publication
is held, never run on the removed selection and never dropped. Held work does not
make the Session busy for the correction. The correction is an ordinary
`session/setModel` with a complete selection the
catalog admits, primary and explicit auxiliary selections alike. The primary-model
picker can explicitly request that a carried auxiliary policy whose model was removed
follow the primary model. Both corrections commit through the usual fence and admit
held work with the resulting selection.

The committed generation's `source_revisions` stay the source manifest its context
was resolved from. Independently published units — execution policy, shared
capacity and the Model Catalog's Provider unit — carry their own component
revision with their values and provenance, so a source file that also holds
unrelated, not yet applied changes never makes those changes look committed.

Every commit that changes what future work observes records exactly one typed
`configuration_applied` fact in the Event Journal: its reason (source, model
selection or reallocation), the previous and new binding revisions, the changed
domains, and bounded added/removed/changed Tool and Skill names (at most 16 names
and 1 KiB of encoded names per list, with exact totals). A Tool changes when its
definition or the executable binding of the server it runs on changes, and a
Skill when its content version changes, even if the model-visible declaration is
byte-identical. The independently published execution-policy unit records its own
fact (an approval-mode change, for example) without rebinding the Session, so both
of its revisions are the same. The fact retains the exact effective instructions
the commit installed, readable in bounded ranges through `content_read` with the
row's `instructions` reference, so a configuration no request ever used stays
inspectable. The fact is a transcript row and a Trace anchor, counted in the
Trace total and released in Journal order; it never enters model context. A
commit never cancels work, edits history, compacts or invokes a model. A durable
append failure is an absorbing `record_configuration_change` durability failure
and reports the commit as uncertain: the configuration is published but not
recorded, and new work waits for recovery. A `ready` unit is prepared and waiting
for that boundary; it is not a committed binding. While a ready capability
candidate waits for a concurrent lifecycle commit to release the capability
boundary, Attempt admission waits with it and resumes on that release, so the
next Attempt captures the candidate. A runtime that drained itself in place
prepares nothing: its application defers to the next allocation like a cold
Session, and attaching a client to the runtime that already holds a ready
candidate keeps it.

An independent Attempt captures complete execution configuration once. Requests,
Steps, retries, recovery, Tool batches, Subagents and Workflow children inherit
that capture even after new policy publishes. Session creation resolves its model
once; changing global defaults does not replace it. `session/setModel` is the
single deliberate Session model mutation. A validated complete selection commits
immediately, including while an Attempt, child or background Tool owns execution.
It is durable Session authority for future independent Attempts; it never replaces
an admitted invocation or waits in a pending-model queue.

Selection preparation uses the exact catalog and retained binding published to
that Session, outside the commit fence. The final commit revalidates the captured
source/application, settings, binding, resource and runtime identities. The native
coordinator gate serializes that commit with independent Attempt admission: a
selection committed first is captured by the new Attempt; an Attempt admitted
first retains its complete previous snapshot. Concurrent or superseded candidates
fail instead of overwriting newer authority. Model selection never imports pending
instructions, capabilities or other source changes; a staged source candidate
whose baseline it replaces is superseded and prepared again.

The whole `SessionModelConfig` is replaced together. A same-Model Profile choice
preserves request overrides, output override and Summary and Title policies; native
validation rejects any newly incompatible combination. Choosing a different Model
resets primary request/output overrides and uses that Model's default Profile
unless a Profile is explicitly chosen, while retaining the independently selected
Summary and Title policies. There
is no fallback to another Model or Profile after validation failure.

The selected Session Model/Profile and an active Attempt's Model/Profile are
separate authoritative facts, including when only effective parameters differ.
Every later Turn, Tool continuation, retry and compaction summary of that Attempt
uses its captured invocations, limits and adapter bindings. A child created by the
Attempt after a Session selection change inherits the parent's captured model
authority and resources. Snapshot and capability leases retain physical resources
until their existing owners settle; selection does not retire resources early.

For a changed selection, the atomic catalog replacement that publishes the Session
settings is the commit point. Retained-binding and resident-runtime publication follow
while the admission fence remains held, before any later Attempt can capture.
A failure before that replacement leaves all model authority unchanged. If replacement
committed but its durability acknowledgement is uncertain, native authority stays
coherent with the published settings and the operation reports uncertainty rather
than success. Clients reread native authority after conflict, disconnect or an
uncertain response; they never automatically replay the mutation. Unload/reload
and reconnect preserve the selected Session state and do not rewrite frozen
execution facts.

An already-persisted identical selection is a no-op only after the same lifecycle,
revision and resource checks. It writes nothing and advances no binding or event.
It also preserves Application Identity, Version, Unit states, and any Ready
Candidate, and starts no configuration preparation. Selecting the inherited
current model explicitly is a durable intent change, even if its invocation is
identical. Clients submit the complete selection and let the native owner decide.

Durable local Session runtimes reject runtime-only `model_set` calls, including
Runtime Client host, attachment and request-dispatch controls. Only the native
Session owner may commit their settings, retained binding and runtime authority.
Standalone Conversation runtimes retain their in-memory control operation.
An invocation that happens to resolve alike still visits the durable owner: making
an inherited default explicit must persist that intent. Selection does not create
a source-application scope when the Session has no source application to reconsider.

`configuration/reconcile` rescans external files or retries failed preparation.
Stable changed inputs create a new desired revision; retrying unchanged inputs
creates a new application attempt. Healthy semantic no-ops do not advance runtime
generation or rebuild resources.

A bounded native watcher (the `notify` crate) feeds external edits into the same
path as a native write. Coverage is the User document's directory, for that one
file; the User resource root `~/rustx/.agents` for `mcp.toml`, with its
`agents`, `tools` and `workflows` directories recursively (its parent
until it exists), plus Skill collections and grouping directories non-recursively
for discovery changes and instruction replacement; each Workspace that holds source authority or a Session's
configuration, for `rustx.toml` and `AGENTS.md`; and that Workspace's
`.agents` in the same way. The User resource root also watches its
`AGENTS.md`. Anything else
under `.agents`, such as Session uploads, is neither watched nor routed. A
notification for a watched directory or its ancestor may mean it was replaced at
the same path, so those watches are registered again, and only a watch that
actually registered counts as active. A notification is only invalidation: it names the owning source
target, notifications coalesce into one capture per target, and the capture
rereads, fences and validates the files exactly as after `configuration/sourceWrite`.
An unchanged healthy source is a no-op. Unrelated directories are never watched,
and a platform without a watcher keeps working through `configuration/reconcile`.

Effective and source projections report simultaneous per-unit results: applied,
preparing, ready (waiting for the safe boundary), failed, uncertain, and process
restart required. Actual process
bindings are separate from desired state. Connection/residency admission limits
apply through their owners; the process drain deadline waits for restart. Fixed
startup storage/transport bindings remain process-owned. Notifications identify
scope and monotonically ordered native versions; clients discard stale versions.
Reconnect rereads authority and never replays uncertain mutations.

## Automatic source repair (#464)

The App Server repairs a small, exactly recognizable set of invalid authored
constructs in the two `rustx.toml` sources — the bound User document (including
a process `--config` override) and the selected Workspace document — with the
same rules for both. The strict parser is never weakened: repair rewrites the
file, and the rewritten file must then pass the same validation every consumer
applies. Repair is deletion-first and deterministic; it never guesses, renames,
coerces or invents a value.

| Authored problem | Automatic transformation |
| --- | --- |
| Field unknown to its closed schema object — including inside policy, approval, security, plugin or isolation objects | The field and its value are deleted; there is no semantic exemption |
| Unknown configuration table | The table is deleted; unrelated tables stay |
| Unknown or non-selectable key in `agent.tools.native` | Remove the invalid key and report its owner or validation reason |
| Obsolete `native_tools` / `mcp_tool_policies` overlay | That unknown top-level table is deleted |
| Invalid TOML syntax, wrong type or value of a known field, missing required facts, broken Provider/Model references, invalid `request_params` JSON, `app_server` in a Workspace, any other remaining failure | Nothing is edited; the source is unchanged and reported `unresolved` |

Eligibility comes from the generated source schema of `RuntimeLayer`
(`schemas/rustx.schema.json`): only keys of closed objects
(`additionalProperties: false`) are fields. Declared open maps — Provider,
Model and Profile identities, `agent.tools.sources`, `environment` — hold
authored identities, never unknown fields, and the JSON inside `request_params`
is an opaque string that is never entered. A union is entered only through the
one alternative that admits the authored shape, so an unknown `mode` tag
selects nothing and nothing beneath it is touched. Tool entries are classified
by the native Tool domain itself (the Agent control vocabulary, the extension
plane and the definitions a root profile can select), which is also the owner
of the strict `agent.tools.native` validation.

Candidate construction uses `toml_edit` in one finite pass over one exact byte
revision: comments, formatting, quoting, secrets and every unrelated value stay as
the editing model allows, and a second plan of the candidate must find nothing
left to do. The candidate is valid only if the production source parser accepts
it (types, required fields, `request_params`, Workspace `app_server`) and it
satisfies one native semantic contract that Session
resolution and source inspection share:

- **Source-intrinsic constraints always apply**, with or without a default
  model: App Server process policy, every Provider and Model entry on its own
  terms (identities, endpoint, credential source, limits, capabilities, Profiles,
  compatibility fields, Model `request_params`), and every root runtime
  constraint the document decides alone (deadline policies, the Tool
  environment, the root Agent profile and Tool selection, subagent concurrency,
  admission and Workflow identities).
- **Composition-dependent constraints apply once the composition is known**: a
  Model's Provider, a non-empty catalog, the selected models, their Profiles and
  overrides. A source may leave these facts
  to the other scope. A Workspace is composed over the current User source; the
  User is composed with the selected Workspace at Session creation, load and
  reconcile, and is checked on its own terms only at startup, where no Workspace
  is selected and none is scanned. An unreadable or itself invalid other source
  supplies no facts, so it never blocks this source's repair. A composition
  without a default model is incomplete, not invalid, once everything else holds.

Every candidate is also bounded in bytes: its complete serialization must fit the
1 MiB limit the authored document reader enforces (`bounded_file`), checked before
any lock or backup. A repair candidate past that limit is `unresolved` with no
backup, and the source is unchanged. The source publication primitive fences the
same bound for every write, so `configuration/sourceWrite` refuses an oversized
document as invalid; nothing is published that its own reader would refuse.

`.agents` resources (MCP servers, Agents, Skills) are not source facts. Nothing
here resolves credentials, connects MCP, prepares Python, creates a Session or
calls a model.

A changed source is committed through the same native writer primitive as
`configuration/sourceWrite`, under the same physical authority: the directory
observed when the observation read the source, the source writer lock, an exact
revision and identity check before the candidate is used, a staged and synced
file, the confirmation of the source directory's path and the exact revision
check immediately before publication, atomic replacement and a
parent-directory sync. Before that, an
exact copy of the original bytes is written to private storage under the bound
runtime root (`<runtime_root>/configuration-backups/`, directory `0700`, file
`0600`, never inside the Workspace), named by source identity and original
revision; a backup failure leaves the source unchanged. The backup is confirmed
only by the transaction that publishes the source, and only once every name
leading to it is durable: a missing component of the backup path — runtime-root
ancestor, runtime root or backup directory — is created, and the path is then
confirmed exactly as a source directory's is, before anything is copied.
Visibility is not durability, so nothing relies on another writer's sync or
cleanup: a failed sync fails the backup and removes nothing, and the next
transaction confirms a leftover entry before using it. The copy is then linked
and the backup directory synced; only then may the source be replaced, and only
then does a receipt report a backup.

`repaired` therefore guarantees that the exact original bytes are durably
backed up outside the Workspace, that the candidate replaced the source
atomically, and that the replacement and every name needed to reach the source
— each confirmed by this transaction, whoever created it — are durable. A
failure to confirm the source directory's path before the replacement is
`unresolved` with the backup reported and the source unchanged; nothing is
retried.

Observation is separate from durable writes and creates and syncs nothing:
reading a source, finding it healthy and admitting a Session's scope cost no
durability I/O, and a healthy source gets no lock file, staged file or backup. The bound runtime root is
the trust anchor (canonical when bound). Each backup opens it the way a source
directory is opened: walked from `/` one component at a time without following
any symlink, missing components created relative to their verified parent, and,
whenever the boundary has selected a Workspace — for the User source as much as
for the Workspace source — checked to be physically disjoint from that admitted
Workspace (following `..` from both handles). The backup directory is then created or opened relative to that handle and verified
as the current user's `0700` directory; the staged copy, its no-clobber
publication link, the comparison with an existing copy and the directory sync all
go through that one handle, so a symlink in any ancestor, or replacing any
component after admission, cannot redirect the bytes. Physical safety does not
depend on the pathname afterwards; confirmation does: the backup counts only if,
once durable, the bound path still names the directory holding it. Otherwise the
copy stays in the admitted (moved) directory, the receipt is `unresolved` without
a backup and the source is unchanged. A healthy source is read
once without a lock or any write, so it gets no lock file, no backup and no
receipt. An external edit that races the repair, or a Workspace pathname that no
longer names the admitted directory, supersedes it: nothing is published, nothing
is reported and the next boundary plans from whatever the target names then. A
failure before replacement leaves the source unchanged; a replacement that may
have happened, a parent sync that failed, or a pathname that stopped naming the
written directory after the replacement is reported `commit_uncertain` with the
revision observed by rereading the admitted document (unknown once the pathname
names another directory), and is never replayed. User and Workspace are independent
transactions, so one may be repaired while the other stays unresolved.

Repair runs only at native source boundaries:

- App Server startup repairs the bound User source after the runtime root is
  opened and before process `app_server` policy is parsed or any transport opens;
- Session creation, and a Session load that has to resolve configuration afresh,
  repair the User source and the exact selected Workspace document first;
- `configuration/reconcile` repairs the User source and, for a Workspace target,
  that Workspace before it captures them.

For a registered machine Workspace, the admitted Client context reads
`rustx.toml` and publishes the repair against the captured source revision. The
private backup lives under the Server's runtime root. A disconnected Client
leaves the Workspace source unavailable. Workspace registration and browsing
can include paths that overlap the Server's runtime root, but Session
configuration still requires disjoint canonical paths.

A Server-authored Workspace boundary admits its directory before either source
is touched. The Workspace must be a canonical directory disjoint from the bound
runtime root under the rule Session resolution applies (neither contains the
other, checked on the canonical paths), and then physically: both are observed
as no-follow directory handles and neither may lie within the other. Admission
creates nothing; runtime storage that does not exist yet is checked against the
admitted Workspace by the backup that creates it. A Session locates its Workspace exactly as its resolution
does, so a request whose Workspace does not resolve selects none. A scope that
fails admission, or a request that selects no Workspace, repairs neither source —
no backup, no rewrite, no receipt, nothing for the coordinator — and the Session
resolution that follows rejects it as before. The admitted Workspace handle is
the one every transaction of the boundary uses: the Workspace source is
published through it, and both sources' backups are checked against it, so a
Workspace pathname replaced after admission can neither receive the Workspace
repair nor host a backup. Startup has no selected Workspace and proves nothing
about Workspaces chosen later; it neither scans nor invents one, and later
boundaries admit their own. Once a scope is admitted, User and Workspace remain
independent transactions: a later failure of one never rolls back the other.

`rustx config check`, `rustx config show --sources`, `configuration/sourcesRead`
and every client navigation stay read-only. The bounded source watcher only
invalidates; there is no periodic check. A committed repair is handed to the configuration coordinator exactly like a
committed `configuration/sourceWrite`, under the same lock, so one commit is
captured once and application, preparation and automatic commit keep their
existing contracts: a repaired file is desired state, not proof that anything was
applied. A receipt never enters canonical history, the Event Journal or model
context.

Each source keeps its latest repair observation in a finite, process-local
ledger: `repaired`, `unresolved` or `commit_uncertain`, the exact before and
committed revisions, the change count and up to 64 changes (the schema object an
unknown field was removed from, a removed Tool selection's position and reason
with its name only when that is a native Tool), whether more were
omitted, whether a backup exists, and for a failure a diagnostic built only from
native constants: the parser's or the semantic owner's fixed category, line and
column, and a schema location in which every Provider, Model, Profile or other
open-map identity is `*` (a path the schema cannot explain is dropped). It never
holds a removed value, an invalid value or identity, a domain error message, a
source excerpt, a credential, a `request_params` payload, an authored key or
identity, an unsupported Tool name or backup content: repair edits by exact
authored keys, but a receipt reports only their projection onto the source schema
(property names, `*` for an open-map identity, `[n]` for a position).

A receipt's `id` names one repair occurrence, separate from its content and from
the ledger order. Every publication that happened or may have happened is a new
occurrence, so restoring the original bytes externally and repairing them again
reports a second receipt with a new id, even though its changes and revisions
equal the first. Rereading, redelivering or re-observing a receipt keeps its id.
An unresolved observation equal to the source's current unresolved receipt is
that episode again and changes nothing; once the episode was withdrawn, the same
invalid bytes start a new one. A superseded transaction publishes nothing and
reports nothing.

Every change the ledger publishes — a new receipt, a replaced one, a withdrawal
— advances one process-wide sequence, under the ledger lock that applies the
change; the least recently observed Workspace is forgotten beyond the bound.
That sequence is the only order of observations: a notification carries the
sequence of its change, and a source read takes the receipts and the current
sequence together under the same lock, so the read's sequence is never lower
than any change it reflects — including for a Workspace the ledger has
forgotten, which reads as having no receipt. Receipt ids name occurrences; they
never order them. A receipt is withdrawn only when its source is found intrinsically healthy;
a client deciding what to present reconciles against that order, never against
which receipts it already showed (see [TUI and App Server](tui-app-server.md)
and the [protocol](app-server-protocol.md#automatic-source-repair-receipts-v52)).
A connection's interest is the User and the 64 Workspaces it most recently
addressed. Each admission — including addressing a forgotten Workspace again —
delivers the source's current level once, at the sequence it was read at: its
receipt, or none when the source reports no repair, whether withdrawn, never
recorded, or forgotten by the ledger. A Workspace the connection keeps
observing whose delivered receipt the ledger then forgets is delivered that
absence once, without being addressed again. That empty level is a state, never
a repair, and presents nothing; it reports what the ledger retains, never that
the document is valid, which only the source read's diagnostics establish. The TUI and the Web console retain the same
finite number of observations — the User and 64 Workspaces, the least recently
observed Workspace forgotten first — replace an observation only with one of a
higher sequence (even of the same receipt, which is not presented again), never
adopt a conflicting one at an equal sequence, recover a forgotten source by a
read-only source read rather than assuming it, and word a combined notice by
its most severe receipt: `commit_uncertain`, then `unresolved`, then
`repaired`.

A source is healthy under one source-intrinsic contract: the production strict
parser and source restrictions accept it, every source-intrinsic constraint
above holds, and no repair is eligible. Nothing being eligible proves nothing on
its own: a parsable document violating a source-intrinsic constraint (for
example `subagents.max_concurrent = 0`) is left unchanged and reported
`unresolved` with that constraint's location. Facts another scope may supply —
Model definitions, the default selection — are never part of it. An unresolved
receipt is withdrawn only when the source satisfies this contract, at a later
boundary or after a committed `configuration/sourceWrite`. Managed writes reject
source-intrinsically invalid candidates before publication, preserving the source
and any unresolved receipt. A write never creates a receipt for a source that had
none.

A semantic failure of Session resolution names the document that authored the
failing field, decided from the overlay provenance of the composition: every
authored unit containing the field, or contained in it, must come from the same
User or Workspace document (process `app_server` policy is User-only). A failure
whose field spans both documents — such as a Model naming an undefined Provider
when both documents define Models — names no file: it belongs to the
composition.

Manual `repair_config` remains the editor for documents that fail their own source
contract — syntax, types, Workspace `app_server` or any source-intrinsic semantic
constraint — including TOML-parsable ones. Ordinary
semantic-unit writes require a document that satisfies it, and the source
projection marks a document violating it as not loaded, exposing whole-document
repair. A complete valid replacement must match the observed source revision;
invalid replacements and stale revisions leave the original unchanged. Missing
Providers or default selections supplied by another scope do not require repair.

## Durable identity and retention

Session, Session Node, Conversation and Tool Execution identities are typed
`ses_`, `node_`, `conv_`, and `exec_` prefixed UUIDv7 values. They are validated at
public and durable boundaries. Publication and graph order use explicit ordinals
and timestamps, never UUID lexical order. Attempt and interaction ordinals remain
where they have actual ordinal semantics.

Allocation checks native identity registries and filesystem absence and retains
no-overwrite creation. Deterministically injected collisions retry within bounded
allocation budgets or refuse; correctness does not assume a collision cannot
happen. Retired identities and burned reservations cannot be reused after restart.
Forking allocates a new Conversation without changing the source lineage identity.
Every Conversation has its own SQLite database, including multiple lineages within
one Session. There is no global or per-Session Conversation database.

Oversized foreground results preserve bounded canonical ToolResults and stream
auxiliary text to `<temp>/rx-<16 hex>/r-<16 hex>.txt`. Background acceptance,
live reads and terminal results share `<temp>/rx-<16 hex>/e-<16 hex>.output`.
These are real absolute files, allocated exclusively with bounded collision
retries. Semantic IDs remain full UUIDv7 values and never determine published output filenames.
There is no output-storage TOML option or persistent fallback.

A temporary root inside the workspace is rejected with a configuration error;
managed output namespaces must be disjoint from the workspace.

Conversation-local `output-namespaces.json` binds each namespace to its owner,
filesystem identity and ownership token. A fresh allocator lazily creates a new namespace on first output;
old bindings retain original locators for reads and Session deletion. A missing
namespace is never recreated. Published output survives normal exit and runtime
drop, but the OS may remove it at any time. History remains valid; complete
oversized output is neither durable nor guaranteed reconstructible. Session
deletion removes only confirmed owned namespaces under Conversation exclusion.
It first durably moves each namespace into a private retirement slot on the same
filesystem, then removes it relative to the validated arena descriptor. The
arena marker survives Session cleanup so process death after unlinking a slot's
marker is recoverable. `<ProductRoot>/output-retirement/` retains directly
addressed arena bindings and a publication lock, without an output index or
scanning. Empty arenas remain shared product infrastructure outside the cascade.
Forks inherit source references without deletion authority. Archives omit
auxiliary output. See [the archived storage contract](https://github.com/Caismis/rustX/blob/archive/pre-pstack-cleanup-2026-12-11/docs/issue-520/README.md).

## Clients and format replacement

Global Settings authors User definitions; explicit Workspace Settings authors the
registered Workspace without Session focus or runtime allocation. Session Settings
owns only durable Session selections/status. User and Workspace edit native structured drafts for Providers, Models, Root
selection, policies, Plugins, MCP definitions and complete named-Agent profiles.
The User config pathname and fixed User resource root are shown separately.
Save starts native application automatically. Settings presents independent
application, failure/retry and actual-versus-desired process state. Below the
focused Session title, a compact status line appears only while a change is
preparing, waiting for current work, failed (previous configuration kept), uncertain
or waiting for a restart; Chat shows committed Tool additions and removals as
DisclosureRow facts, and Trace shows every committed change.
CAS conflicts preserve drafts. Rescan is a diagnostics action.

TUI `/settings` authors explicit User/Workspace sources; `/session settings` inspects
Session selections and application; the footer shows the same transient status
and the transcript shows each committed change as a concise notice. `/model` changes Session selection. Neither client parses,
merges or classifies configuration. Rust generates the App Server protocol, and
both clients require the current version.

CFG3 intentionally replaces the previous development configuration and durable
formats. There are no compatibility readers, aliases, trust commands, migration
shims or persisted-effective-config fallbacks. Old split configuration files are
not read. The durable store requires [Session format 3](durable-sessions.md). The catalog remains versionless. Author the
current layout explicitly; retain old development data separately if needed.

## Child authority across activation boundaries

An Agent keeps its resolved Profile, resources, bindings, and workspace across
`send_message` resume. New Activations capture current permissions. A newly
applicable Deny can block a call even when the Agent retained the tool.
`subagents.max_concurrent` sets a positive limit on simultaneous child activations and defaults to four. Inactive durable identities consume no slots. Choose a value that fits the host’s process and memory capacity. Job controls and Agent controls are
separate fixed foreground control Tools. See [Jobs and Agents](jobs-and-agents.md).

### Automatic Agent controls (#462)

`subagent`, `list_agents`, `send_message`, `wait_agent` and `interrupt_agent` are
a Root Agent group. The runtime supplies it when `agent.agents` admits at least
one valid named Agent. Workflow dependencies and unselected definitions do
not authorize delegation. Named and Workflow children cannot delegate.

Bash and delegation share Job controls. Direct mode exposes supervision
directly. Hybrid and Code Only expose it through scripts. Removing the last
admission prevents new launches. Running work retains inspection and stop
controls, including `wait_agent` and `interrupt_agent` for active delegates.

## Image Tool and Bash presentation (#412)

See [the image and Bash contract](image-reading.md) for effective capability
intersection, Attempt-frozen publication, managed image ownership, provider
transport, text-only history projection, and presentation-only Bash descriptions.

An image-capable declaration uses `input_modalities = ["text", "image"]` in
the Model's capabilities table with any supported protocol: `anthropic_messages`,
`openai_responses`, or `openai_chat_completions`.
Select `read` to read files, including images. Direct image input requires an
image-capable model. Text-only models retain text reads. Chat Completions
requires an endpoint with multimodal tool support.

For example, replace the endpoint, credential variable, wire model ID and limits
with those of an image-capable deployment:

```toml
[providers.vision]
protocol = "anthropic_messages"
base_url = "https://api.example.invalid"
api_key = "$VISION_API_KEY"

[models.vision]
provider = "vision"
id = "image-capable-wire-model-id"
context_window = 128000
max_output_tokens = 4096

[models.vision.capabilities]
input_modalities = ["text", "image"]
output_modalities = ["text"]

[agent.model]
model = "vision"

[agent.tools.native]
todo = "direct"
read = "direct"
bash = "direct"
```

### MCP settings observation

The MCP settings list is passive: opening, switching scope, searching and Refresh
only inspect configuration. An explicit per-definition Test connection action
starts a finite native `mcp/probe` diagnostic rather than a Session connection.
Each check captures one exact source document revision, negotiates with the peer,
validates the available tool catalog and awaits transport/process cleanup. The
explicit Tools picker uses the shared `tools/catalog` route. No business tool is
called. The indicator describes the last configuration connectivity check.
Missing transport evidence stays unknown.

User and Workspace rows use the same diagnostic contract. Each check reads only
the selected source, including a shadowed User definition; it does not resolve a
same-name definition from another scope. Workspace checks pass through the
Product Host registration lane. Source reads remain inert. Runtime capability
ownership and running Session resources are unchanged.

Ordinary `configuration/sourceWrite` rejects new literal MCP environment/header
values. For HTTP MCP, use `sensitive_headers` environment references
(resolved from the Host credential snapshot for User scope, or from explicit
Client `--mcp-env SERVICE ORIGIN NAME` grants for Workspace scope;
see [operator provisioning](execution-protocol.md#bound-session-resource-policy)). For
`stdio` MCP, bound Sessions run the server on the Client and reject Host
`sensitive_env`; author non-secret literal `env` directly in `.agents/mcp.toml`
outside the Web configuration protocol. Existing literals may be retained by
key or removed, on the exact source revision; replacing them requires editing
through the native source owner, outside the Web configuration protocol. No
Host credential-writing API is introduced.

The earlier trust-gate planning in issues #303/#312 predates accepted CFG3:
there is no native Workspace trust gate. Product Host Workspace authorization
remains distinct from native whole-entry User/Workspace precedence.
