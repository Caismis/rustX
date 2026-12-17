# Root and named Agent profiles

Configuration ownership, complete syntax and overlay rules are specified in
[CFG3 configuration](configuration.md). Root selection lives in `rustx.toml`.
Named profiles live in the two canonical `.agents/agents/<name>.toml` roots.
Workspace replaces a same-name User profile completely, including when invalid.

```toml
# rustx.toml: the Root profile
[agent]
skills = []
agents = ["reviewer"]
workflows = []
[agent.model]
model = "review-model"
[agent.tools.native]
read = "direct"
```

```toml
# .agents/agents/reviewer.toml: a complete independent child profile
# Omitted model inherits the invoking Attempt's frozen effective model.
description = "Review changes"
icon = "lucide:shield-check"
instructions = "Inspect the diff and report actionable findings."
skills = ["review-guide"]
timeout_seconds = 120
[tools]
mode = "hybrid"

[tools.native]
todo = "direct"
read = "direct"
grep = "direct"
find = "direct"
ls = "direct"
bash = "disabled"
write = "disabled"
edit = "disabled"

[tools.sources.github]
exposure = "code_mode"
selection = ["get_issue", "get_diff", "list_commits"]

[tools.sources.github.tool_exposure]
get_diff = "direct"

[tools.sources."plugin:cad:tools"]
exposure = "code_mode"
selection = ["search"]

[context.time]
enabled = true

[agents_md]
inherit = true
```

| Dimension | Owner and meaning |
| --- | --- |
| `model` | Root default or independent named selection. Omitted named selection inherits the invoking Attempt's complete frozen model. |
| `tools.mode` | Omit to follow Root. Set `direct`, `hybrid` or `code_only` to override the calling mode independently of tool selection. |
| `tools.native` | Complete map of native names to `direct`, `code_mode`, or `disabled`. Omitted Named selections grant none. |
| `tools.sources` | Complete policies keyed by MCP identity or `python:<package>`. Exposure is `direct`, `code_mode` or `disabled`. Selection is `"all"` or a nonempty array of raw Tool names. An enabled All policy with an admitted binding also grants Resources. |
| `skills` | `"all"`, exact names, or `[]`, for both Root and named Agents; Root defaults to all, named Agents to none. Prompt visibility only. |
| `context.time` | Omit to follow Root’s Agent Status time setting and timezone. An explicit table replaces both. Set `enabled = false` to turn time off. When enabled, an omitted timezone means UTC. |
| `agents` | Root-only delegation allowlist. A nonempty list composes the five Agent controls automatically. |
| `workflows` | Root-only invocation allowlist. Child runtimes cannot invoke workflows or delegate another Agent. The child editor exposes neither capability. |
| `description`, `instructions` | Agent prose. Named profiles can include task instructions. Root guidance lives in `AGENTS.md`. |
| `icon` | Optional named-Agent presentation metadata. The Web Console offers its bundled Lucide icons via Iconify; this does not change routing or execution. |
| `agents_md` | Whether to include the global and Workspace `AGENTS.md` files. |
| `timeout_seconds` | Optional named child lifecycle deadline, from 0.001 to 86400 seconds. Omission leaves it disabled. Root rejects it. Every Agent runs in the shared Session workspace; an authored `worktree` table is refused. |

## Resource inheritance

Tool mode and current time follow Root by default, even when the profile
selects its own tools. Remove `tools.mode` or the entire `context.time` table
to restore that default. A running child keeps the settings it started with.

Each named profile can follow Root separately for native tools, standalone MCP
servers, skills, hooks and plugins. The Web Console starts new profiles with
all five switches on. In TOML, an omitted switch leaves that group independent.

```toml
description = "Review a pull request"
hooks = ["user:lint"]

[inherit]
native = true
mcp = true
skills = true
hooks = false
plugins = true

[exceptions.native]
edit = "disabled"
grep = "direct"

[exceptions.mcp_tools.github]
merge = "code_mode"

[exceptions.plugins]
cad = "disabled"
```

Native, MCP server, MCP tool and plugin exceptions use `direct`, `code_mode` or
`disabled`. Skills and hooks use `true` or `false`. A script-only grant stays
unavailable in direct mode. Turning Code Mode on makes it usable again.
Remove the entry to follow Root again. An exclusion in `exceptions.mcp` takes
priority over per-tool exceptions. Enabling one tool on an unselected server
grants only that tool. Execution policies and approvals still apply.

Independent groups use `tools.native`, `tools.sources`, `skills`, `hooks` and
`plugins`. Hook IDs include their owner, such as `workspace:lint`. The child can
select pre-tool, post-tool and stop hooks independently of Root. The parent
checks their grants. Workspace review still applies to child-only hooks.
A plugin switch selects a binding by name. The plugin contributes its MCP
servers, skills and eligible hooks. It cannot grant delegation or workflow invocation.
List selected bindings in `code_mode_plugins` to restrict their MCP calls to scripts.
The plugin page switch changes `plugin_packages.<binding>.root.enabled`.
The package binding must still be authorized and enabled. Its `root.code_mode`
restricts MCP and workflow calls while preserving skill and hook selections.

User profiles select user resources. Workspace profiles can also select project
resources. When a workspace definition shadows a user resource, the user
profile cannot use the workspace replacement.

## Admission

Root may delegate to reviewer while lacking reviewer's Grep or external Tools.
Root grants no implicit access to the child. The example assumes the selected
Skill, source bindings, and exact raw tool names exist. A disabled package or
applicable Deny still blocks access.

`subagent({agent:"reviewer",prompt:"Check the release diff",description:"Review"})`
selects the admitted Profile. Launch arguments cannot change the model, tools,
exposure, or permissions. Follow-up messages cannot change those settings either.
For a Workflow Agent, each absent override inherits that dimension from its
selected Profile. A supplied tool or skill selection can only narrow that dimension. An explicit
empty selection clears it where allowed. Child settings cannot enable Goal,
Scheduler, delegation, or Workflow invocation.

Skill discovery visits Workspace then User collections and selects the first
valid definition for each name. Invalid definitions do not reserve names;
aliases to the same instruction file are deduplicated. File and directory
symlinks may resolve outside collections, while broken links and cycles are
skipped. Unused invalid resources produce ordered bounded diagnostics. Selecting
an unavailable resource fails typed resolution/admission. Root and named Skills
share progressive disclosure: the prompt lists selected names, descriptions and
concrete absolute instruction locations, with bodies read lazily through Tools.
Skill visibility does not restrict a file-reading Tool's filesystem authority.
Versions freeze normalized frontmatter definitions, not package bytes. A local
child reuses the admitted live SKILL.md location without copying its resources.
Only Skills selected by Root or an admitted Named Agent/Workflow profile
contribute shared Python/Node dependency preparation.

Native groups default to disabled. Todo includes its reminders. Goal and
Scheduler require Root. Agent Status delivers eligible contributions without a
separate switch. Conversation state survives removal of a tool grant.

Global Tool execution, concurrency, approval, deadlines and child capacity belong
to the runtime generation. Agent profiles select availability; they cannot alter
those policies. Catalog discovery does not connect MCP or prepare Python. Root
composition prepares Root demand. Child preparation uses the child's admitted
source policies, including lazy MCP Code Mode bindings. See [Tool source
policies](tool-source-selection.md).

An Attempt pins one immutable generation. Child resolution consumes that Attempt's
resource/catalog/model snapshot, then freezes exact Tool definitions, source
bindings, Skill metadata, dependencies and versions, model decision and policies. It does not read
current files or current Root defaults. Subsequent configuration publication cannot mutate
that child. Cold composition rereads current sources and validates deliberate
Session model intent; materialized Agent profiles are not Session persistence.

A Named Agent instance freezes its resolved profile and source authority at
creation. Its Code Mode catalogs bind on first use and are retained across later
activations. Profile edits and reloads affect newly admitted Agents. An existing
Agent activated by `send_message` keeps its captured profile, grants, bindings
and retained catalogs. A new Activation captures current permissions, including
new restrictions. Removing a Profile prevents new launches from an updated
snapshot. It leaves existing instances and transferred Jobs under supervision.
Each child's Todo list and context belong to its Conversation. See
[Jobs and Agents](jobs-and-agents.md).

## Profile editors

Web and terminal editors show permission origins and restrictions read-only.
**Effective Tools** separates direct visibility from script access and flags
pending catalogs. Check the selected live instance separately from saved
settings for a future admission.

Copying tool settings from Root or another Profile changes the draft once.
Review omitted fields and derived dependencies before saving. The copy leaves
instructions, model, Skills, and time settings intact. It transfers no credentials,
bindings, approval, or live state. Clearing tools removes builtin and external
selections, including Todo. The read-only builtin preset selects
only `read`, `grep`, `find`, and `ls` and clears external selections.
The wrapper follows the global mode. The preset does
not sandbox the shared Workspace.

## Upgrading agent profiles

Before upgrading to App Server v99, back up the User and Workspace agent
files and their corresponding `rustx.toml` files. Record each agent's effective
routes in every workspace that uses it. The new Server rejects Boolean values
in `exceptions.native`, `exceptions.mcp`, `exceptions.mcp_tools.<server>` and
`exceptions.plugins`. Skill and hook exceptions remain booleans.

Replace `false` with `"disabled"`. For `true`, keep `"code_mode"` if the old
grant allowed only scripts. Use `"direct"` only where direct calls were already
available. If the route depends on the workspace, remove redundant exceptions
to keep following the parent. Leave uncertain grants disabled until reviewed.

For example, a Hybrid child inherited script-only access to Read and the
`docs` MCP server. Its old `true` exceptions kept those restrictions. Preserve
both routes with the following settings.

```toml
[exceptions.native]
read = "code_mode"

[exceptions.mcp]
docs = "code_mode"
```

To roll back, stop the Server and restore the matching configuration backup
and clients together. Older builds cannot express script-only exceptions or
independent resource reads. Keep affected agents disabled if their previous
configuration would grant broader access.
