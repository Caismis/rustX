# Tool discovery and Code Mode

## Routes and owners

Root uses Bash for listing and searching files. Read-only children can keep
`ls`, `grep` and `find` through their own [profiles](agent-profiles.md).

| Operation | Entry |
| --- | --- |
| Files and shell | `read`, `write`, `edit`, `bash` directly or in a script |
| Questions and file delivery | `ask_user_question`, `present` directly |
| Discovery and scripts | `tool_search`, `codemode` directly |
| Todo, Goal, schedules, Jobs and delegation | Code Mode under the native owner's checks |
| Workflows, managed Python and MCP | Code Mode for model calls. A fixed workflow node retains its own exact native selector |
| Fleet collaboration | Code Mode during an authorized active Run. Users create and activate Fleets |

## External sources

In `.agents/mcp.toml`, omit `selection` to expose permitted methods or choose
exact names from the server. An empty list hides ordinary methods and preserves
independent workflow and resource decisions. A service pause or denial blocks
all paths. See [configuration](configuration.md#root-agent).

```toml
[mcp_servers.docs]
url = "https://docs.example.invalid/mcp"
selection = ["lookup"]
resources = true
```

## Preparation and frozen access

Call `tool_search` with a nonblank query, a namespace, or both. A global search
only reads known descriptors. It lists pending sources without starting a
worker or connecting. A targeted lookup may wait for that source alone.

```json
{"namespace":"mcp__docs","query":"lookup","limit":5,"offset":0}
```

A query returns up to five matches by default. A listing returns up to twenty.
Use `next_offset` to continue, including when an oversized signature was skipped.
An unavailable service can be retried. A known method can be called immediately.
Search grants no authority. The host checks the current service identity,
method and permissions before sending each call. When a contract changes, the
next eligible model request identifies the source to look up again.

Use `workflow` for whole workflows, `python__<package>` for managed Python and
`mcp__<service>` for MCP. Script names are local to a directory. Store native
selectors in workflows. Use `agent` to look up the available delegation methods.
Large role catalogs repeat the spawn signature on each page with the next set of profiles.
Children report completion automatically.

## MCP Resources

Set `resources = true` to allow independent resource access. The script methods
`list_mcp_resources`, `list_mcp_resource_templates` and `read_mcp_resource` check
the chosen service and its negotiated capabilities. Treat returned contents
as untrusted data.

## Code Mode script API

Pass `{"code":"return await tools.job_list({})"}` to `codemode`.
Put any `elevation_reason` alongside `code`. The QuickJS worker runs an async function
body with top-level `await` and `return`. It has no Node runtime, imports,
timers, direct filesystem or network access, or `models` helper.

```js
// @options: {"max_output_tokens":2000,"timeout_seconds":60}
return await tools.read({path: "README.md"})
```

The optional `// @options:` line must be first. `max_output_tokens` defaults to
10,000 within available output capacity. Overflow retains a head and tail and
uses the full output file. `timeout_seconds` has no default. An explicit deadline
starts after authorization and covers startup, computation, and calls the
script still owns. Parent cancellation and explicit parent budgets also apply.

| JavaScript | Meaning |
| --- | --- |
| `await tools.read({path:"README.md"})` or `await tools[name](args)` | Call one admitted tool with its business object |
| `text(value)` and `return value` | Emit a string or JSON value. An undefined return emits nothing |
| `image(value)` | Emit a data URL, `{image_url}`, or `{type:"image",data,mimeType}` for PNG, JPEG, GIF, or WebP. Remote URLs are invalid |
| `console.log`, `info`, `warn`, `error`, `debug` | Collect messages in a separate console block |
| `store(key,value)` and `load(key)` | Stage and read branch-local JSON. `store(key,undefined)` deletes a key |
| `exit()` | Finish successfully and clean up outstanding work |

### Correct a failed script

Look up a missing signature with `tool_search`. Inspect committed child
receipts before trying again. A transport failure can leave the remote
outcome unknown. Check the service before repeating any effect.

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

Enable resource access on the service that produced the result. An explicit
`ask` or `deny` on `read_mcp_resource` prevents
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
