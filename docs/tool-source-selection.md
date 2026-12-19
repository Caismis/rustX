# Tool source policies and Code Mode

[Agent profiles](agent-profiles.md) select capabilities. The runtime derives
both direct declarations and the script directory from the same selection.
[Permissions](permission-modes.md) decide whether an admitted call may start.
See the [tool reference](tool-reference.md) for inputs and results.

## Routes and owners

Root uses `[agent.tools]` in `rustx.toml`. Named Profiles use `[tools]`.
Workflow Agents use the selected Profile with their own typed overrides.
Choose one `mode` for the Agent and one exposure per native tool or group.
The runtime applies both choices at admission. Saving a mode leaves exposure
and invocation permissions unchanged.

| Exposure | `direct` mode | `hybrid` mode (default) | `code_only` mode |
| --- | --- | --- | --- |
| `direct` | Direct | Direct and script | Script |
| `code_mode` | Unavailable | Script | Script |
| `disabled` | Unavailable | Unavailable | Unavailable |

```toml
[agent.tools]
mode = "hybrid"

[agent.tools.native]
read = "direct"
bash = "direct"
todo = "direct"
goal = "code_mode"
scheduler = "disabled"

[agent.tools.sources.github]
selection = "all"
exposure = "code_mode"
```

Workspace entries override User entries by native name. Set `disabled` to
remove a grant. Delete the Workspace key to inherit again. Each external
source policy replaces the whole policy for its source. Named Profiles have
independent grants. A Workflow Agent may replace its Profile's selection only with a
subset of its tools, invocation routes and resource grants.
Deterministic Workflow steps retain their own execution grants.

The runtime supplies `codemode` in Hybrid and Code Only. Scripts cannot call
it recursively. Workflow Agents still call `workflow_output` directly. Bash
and admitted delegation share Jobs. Root's allowlist and available Profiles
supply Agent controls. Automatic controls use Direct in Direct mode and scripts
in the other modes. Resource helpers also require an eligible All grant.

Todo includes its panel and eligible reminders. Disabling Todo preserves
committed lists. Only Root can manage Goal and Scheduler. Disabling Goal
disarms pursuit until authorized resume. Disabling Scheduler management leaves
existing schedules running. Background status and Code Mode directory edits
use the existing status opportunities. For time updates, set
`enabled = true` under `[agent.context.time]` and optionally set `timezone`.

## When a Direct tool appears

The first committed request fixes the ordered Direct declarations. Searches
and directory updates leave them in place. During the same context, a newly
admitted Direct tool can run through scripts in Hybrid. Direct calls start
after successful compaction or in a new Session. In Direct mode the tool waits
for that replacement. Changing mode can rebuild the declarations.

Withdrawal removes access at the applicable admission boundary. A running
Attempt keeps its admitted bindings. The stored declaration list records what
the model saw and grants no execution rights. Check the live Session for
committed declarations. A settings preview only describes prospective routes.

## External sources

Use a standalone server ID, `plugin:<binding>:<server>`, or `python:<package>`.
A policy requires `exposure` and `selection`. `selection` is `"all"` or a
nonempty list of distinct raw names. A disabled policy keeps its selection but
contributes no access or preparation demand for that Agent.

```toml
[agent.tools.sources.github]
exposure = "code_mode"
selection = "all"

[agent.tools.sources.github.tool_exposure]
get_issue = "direct"
delete_branch = "disabled"

[agent.tools.sources."plugin:cad:tools"]
exposure = "code_mode"
selection = ["search", "export"]

[agent.tools.sources."plugin:cad:tools".tool_exposure]
search = "direct"

[agent.tools.sources."python:analysis"]
exposure = "direct"
selection = ["run_python"]
```

An MCP `tool_exposure` key matches an exact raw name, including case and
punctuation. Missing keys inherit the source exposure. An override cannot
revive a disabled source or expand an Exact selection. Keys outside an Exact
selection are invalid. Under All, an unmatched override stays inactive after
resolution. A missing selected Exact name fails admission when the catalog
binds. Clearing a key restores inheritance.

Package installation alone grants no access. User, Workspace, and Session
bindings select the winning package before Agent selection. A disabled winning
binding suppresses its Skills and servers. Disabling only one source in a
Profile leaves sibling servers and Skills alone. Version changes require fresh
checks of the winning binding, selected names, and live contracts at the next
admission. Permission lookup uses source identity and raw name, independently
of the rendered provider name or JavaScript alias.

## Preparation and frozen access

Settings and **Effective Tools** inspect native metadata without starting a
worker or connecting to pending servers. Effective Tools shows the owner,
configured or inherited value, direct visibility, script access, and reasons
for restrictions. Saved changes can differ from a live instance.

First Send prepares direct MCP demand, including exact direct overrides, before
`code_only` hides declarations. A qualified snapshot can supply the catalog without
a Session connection. Direct All needs a catalog to resolve inherited names.
Mixed exposure shares one catalog and connection owner. Script-only MCP
discovery starts in the background at activation, including when every Exact tool
overrides a direct default. The first model request does not wait. Global search
uses ready catalogs. A named query or call can wait for its source. Managed
Python retains its package preparation. Workflow Tool nodes and MCP hooks own
their independent demand.

A Root Attempt pins its configuration. A Named Agent retains its Profile and
source bindings across Activations. First use binds a lazy catalog for that
scope. Later refreshes do not replace it. Calls still check live contracts.

## MCP Resources

Set `resources` to allow or deny resource reads independently of tool selection.
When omitted, All includes resources and Exact excludes them. The editor preserves
the previous choice when switching between All and Exact. A disabled source grants
nothing. The switch saves `resume_code_mode = true` on a paused script-only source. A direct helper needs both a direct group route and a direct
server. In `hybrid` and `code_only`, scripts can use either enabled server exposure.
A direct override for `get_issue` in the example leaves GitHub Resources
script-only. Each call checks the named server before connecting. Only that
server negotiates support. Pass its `nextCursor` back as `cursor` unchanged.

## Code Mode script API

A model call has a single JSON input, for example
`{"code":"return await api('jobs', 'scheduler')"}`. The following examples
show the contents of `code`. The on-demand QuickJS worker runs an async function
body with top-level `await` and `return`. It has no Node runtime, imports,
timers, direct filesystem or network access, or `models` helper.

```js
// @options: {"max_output_tokens":2000,"timeout_seconds":60}
const names = await tools.find({pattern: "*.rs", limit: 10})
text(names)
return await api("read", {query: "list jobs"})
```

The optional `// @options:` line must be first. `max_output_tokens` defaults to
10,000 within available output capacity. Overflow retains a head and tail and
uses the full output file. `timeout_seconds` has no default. An explicit deadline
starts after authorization and covers startup, computation, and calls the
script still owns. Parent cancellation and explicit parent budgets also apply.

| JavaScript | Meaning |
| --- | --- |
| `await api(...queries)` | Text with TypeScript signatures for tools, namespaces, or `{query,namespace?,limit?}` searches. Default search limit 6. Long namespaces start with a name overview |
| `ALL_TOOLS` | Currently resolved `{name,description}` entries. Pending namespaces can still add entries |
| `await searchTools(query, {limit,namespace})` | Array of ranked matches. Without a namespace, searches resolved tools only. Default limit 8 |
| `await describeTool(name)` | Description and declaration as text, or `undefined` for a missing tool |
| `await describeNamespace(name)` | Object with `name`, `tools`, optional `description` and optional server `instructions`, or `undefined` for a missing namespace |
| `await tools.read({path:"README.md"})` or `await tools[name](args)` | Call one admitted tool with its business object |
| `text(value)` and `return value` | Emit a string or JSON value. An undefined return emits nothing |
| `image(value)` | Emit a data URL, `{image_url}`, or `{type:"image",data,mimeType}` for PNG, JPEG, GIF, or WebP. Remote URLs are invalid |
| `console.log`, `info`, `warn`, `error`, `debug` | Collect messages in a separate console block |
| `store(key,value)` and `load(key)` | Stage and read branch-local JSON. `store(key,undefined)` deletes a key |
| `exit()` | Finish successfully and clean up outstanding work |

`api("jobs")`, `api("agent")`, `api("todo")`, `api("goal")`, and
`api("scheduler")` describe reachable groups. Global `api` searches report
pending namespaces alongside known matches. A named tool or scoped query
can bind its server. Discovery never appends provider schemas. A known tool can be called
without a discovery step. Nonidentifier characters become `_`. A name that
matches several tools after normalization requires disambiguation.

### Correct a failed script

Call discovery helpers directly. For example, use `return await searchTools("web")`
or `return ALL_TOOLS`. The host checks common mistakes such as
`api().searchTools(...)`, `ALL_TOOLS()` and undeclared `emit(...)` calls before
dispatch. A preflight failure reports the source location and confirms that
no tool ran. Locally declared helpers can use the same names.

For work that would be costly to repeat, emit the needed result or receipt
with `text(value)` before further processing. If a later step throws, inspect
the script location, call statuses and prior output. Reuse the emitted values
and retry only missing work. Check external state before retrying a call with
an uncertain outcome. Local variables disappear when the script ends.

### Start a command and keep its receipt

```js
const result = await tools.bash({
	command: "cargo test",
	description: "Run the Rust tests",
	run_in_background: true
})
store("testJob", result.job_id)
return {id: result.job_id, status: result.status, log: result.full_output_path}
```

A later script can inspect the same Job. A timeout here ends only the wait.

```js
const id = load("testJob")
if (id === undefined) return await tools.job_list({})
const view = await tools.job_output({job_id: id, wait: true, timeout_seconds: 30})
return {status: view.job.status, timedOut: view.timed_out, output: view.output}
```

### Results and commit order

MCP calls resolve to `CallToolResult`, including `isError`, `content`, and any
`structuredContent`. A declared output schema describes the existing script
value. It never converts a result. Text tools return strings. See [tool results](tool-reference.md) for typed
business failures. The bridge rejects invalid arguments, denied calls, cycles,
nonfinite numbers, and values it cannot encode exactly.

Each script reads the committed state at admission plus its own staged changes.
Only a successful script and native commit publish those changes. Concurrent
scripts merge in canonical outer call order. The last successful write wins per
key. Resume and branch selection follow committed history. Disabling Code Mode
preserves that history. A failed merge, timeout, or exception discards this
script's staged writes. Earlier file changes, deliveries, Todo effects, and
handed-off Jobs can still exist. Inspect them before any further action.

Await the start receipt to confirm handoff. Return, `exit()`, exceptions, and
cancellation close admission and drain unfinished calls the script owns.
Handed-off Jobs, Activations, and independent Runs retain their owners. A
pending promise with no runnable JavaScript and no host call fails because it
cannot progress. Waiting on a real question or Job keeps a host call active.

## Open an MCP App

In the Web Console, expand a completed MCP tool call and choose **Open app**.
The tool result stays visible if the app fails to load. The TUI keeps the
ordinary result. No browser runs on the App Server.

Both the tool and the resource reader need a Direct route. In Hybrid mode,
exposing a tool directly can still leave resource reads behind Code Mode.
Resource access defaults to enabled for `selection = "all"` and disabled for
an exact selection. Set `resources = true` or `resources = false` to override
that default. An explicit `ask` or `deny` on `read_mcp_resource` prevents
automatic retrieval. The runtime reads only the declared
`_meta.ui.resourceUri` on the same connection. It accepts one matching
`ui://` HTML resource with type `text/html;profile=mcp-app` and stores the
view, arguments and tool result after credential redaction in a conversation artifact. Opening history
does not call the server again. Tools marked visible only to apps stay out
of the model catalog.

The Web Console supports inline, self-contained apps. The sandbox blocks
external scripts, network requests, nested frames and device permissions.
A view can request an HTTPS link or propose text for the current draft.
Review each request outside the frame. Adding text leaves it unsent.
The host does not grant direct tool calls, resource access or model sampling
to embedded pages.
