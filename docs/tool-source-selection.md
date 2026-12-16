# Tool source policies and Code Mode

[Agent profiles](agent-profiles.md) select capabilities. The runtime derives
both direct declarations and the script directory from the same selection.
[Permissions](permission-modes.md) decide whether an admitted call may start.
See the [tool reference](tool-reference.md) for inputs and results.

## Routes and owners

Root uses `[agent.tools]` in `rustx.toml`. Named Profiles use `[tools]`.
Workflow Agents use the selected Profile with their own typed overrides.
`codemode` defaults to `"on"` even without MCP.

| `codemode` | Direct calls | Inside a script |
| --- | --- | --- |
| `"off"` | Only tools with direct exposure | No script entry. Explicit script-only selections stay unavailable |
| `"on"` | Direct tools and `codemode` | All admitted direct and script-only tools |
| `"only"` | `codemode` alone among business tools | Same capabilities and preparation as `"on"` |

Disabled tools are absent from both routes, including discovery and dynamic
calls. Scripts cannot call `codemode` recursively. A Workflow Agent still calls
its runtime-owned `workflow_output` directly in `only`.

| Owner | Tools | Default exposure when selected with Code Mode on |
| --- | --- | --- |
| Builtin map | `read`, `write`, `edit`, `grep`, `find`, `ls`, `bash`, `ask_user_question`, `present` | `direct` in the full preset. Missing keys grant nothing |
| Todo extension | `todo_write` | `direct` |
| Root Goal and Scheduler extensions | Three Goal and four Scheduler tools | `code_mode` |
| Root delegation allowlist | Five Agent controls when at least one Profile is admitted | `code_mode` |
| Bash or Agent supervision | Three required Job controls | `code_mode` |
| Enabled All binding | Three MCP Resource helpers | `code_mode` |
| Global mode | `codemode` | Direct in `on` and `only` |

With all 29 tools admitted at these defaults, `on` declares 11 fixed tools
(the nine builtins, `todo_write`, and `codemode`). External registrations and
runtime protocols are separate.

```toml
[agent.tools]
codemode = "on"

[agent.tools.builtin]
read = "direct"
find = "direct"
grep = "direct"
ls = "direct"
bash = "direct"
write = "code_mode"
edit = "code_mode"
ask_user_question = "direct"
present = "disabled"

[agent.tools.derived]
jobs = "direct"

[agent.plugins.todo]
enabled = true
exposure = "direct"

[agent.plugins.scheduler]
enabled = true
exposure = "code_mode"
```

`tools.derived.jobs`, `agents`, and `mcp_resources` are optional exposure
preferences. They accept `direct` or `code_mode`. Omission selects `direct` in
`off` and `code_mode` otherwise, subject to the underlying grant. Explicit
script-only Jobs in `off` leave Bash and Agent launch unavailable before startup.
Removing that preference restores automatic routing. Existing supervised work
retains native inspection and stop controls.

A Workspace builtin map replaces the entire User map. `{}` clears it. Each
source policy and each extension object also replaces its lower object as a
unit. Mode and derived preferences overlay individually. Removing an override
restores inheritance. Only `enabled = true` activates an extension. Disabling
Todo hides the panel and contributions while retaining committed branch state.
Disabling Goal disarms further rounds. Re-enabling requires authorized resume
to continue pursuit. Disabling Scheduler removes Agent management access while
existing schedules continue to run.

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
`only` hides declarations. A qualified snapshot can supply the catalog without
a Session connection. Direct All needs a catalog to resolve inherited names.
Mixed exposure shares one catalog and connection owner. Purely script-only MCP
stays lazy, including when every Exact tool overrides a direct default. Managed
Python retains its package preparation. Workflow Tool nodes and MCP hooks own
their independent demand.

A Root Attempt pins its configuration. A Named Agent retains its Profile and
source bindings across Activations. First use binds a lazy catalog for that
scope. Later refreshes do not replace it. Calls still check live contracts.

## MCP Resources

An enabled All binding can grant Resources even if the server has no tools.
Exact grants none. A direct helper needs both a direct group route and a direct
server. In `on` and `only`, scripts can use either enabled server exposure.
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
