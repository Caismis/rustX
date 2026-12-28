# Agent roles

A fresh workspace can delegate immediately. Root can call `agent__spawn` through
Code Mode. A workflow can run an Agent node. In either case omit `profile` to
choose `general-purpose` or supply an exact, case-sensitive role ID.

| Built-in ID | Use it for | Available tools |
| --- | --- | --- |
| `general-purpose` | Work that can use the caller’s ordinary tools | The delegable part of Root’s tool set |
| `explore` | Read-only investigation | Authorized `read`, `grep`, `find` and `ls` |

Both built-ins belong to the native catalog. Opening a session creates no role
files. If a custom file or package declares either reserved ID, rename the
custom role and update its callers. The built-in stays available.

## Write a custom role

Save this example as `.agents/agents/reviewer.md` in the workspace, or in
`~/rustx/.agents/agents/` for User scope.

```markdown
---
name: Release reviewer
description: Review a proposed release for regressions and missing tests.
capabilities: [read]
---

Read the change and its requirements. Cite files and lines.
Report anything that could not be verified.
```

The filename supplies the ID `reviewer`. Use that ID as the `profile` value.
The optional `name` is for display. The description helps Root choose a role.
The required Markdown body gives the child its instructions.

## Resource inheritance

Omit `capabilities` to follow the ordinary delegable set. Write
`capabilities: []` to work only with supplied input. An explicit list requests
the union of the following categories, subject to the caller’s authority.

| Token | Request |
| --- | --- |
| `read` | File reading and search, including the native search tools that Root usually replaces with Bash |
| `edit` | Reading, search, writing and editing files |
| `terminal` | Foreground Bash |
| `background` | Background commands with the complete Job control group. Requires `terminal` |
| `extensions` | Inherited extension access, including eligible Skills, hooks, MCP and managed Python sources |

Choose `[read]` for a read-only role. Terminal and extension access may modify
files or external state. A capability list requests access where available.
For a mandatory operation, use an explicit workflow Tool node. A child with no
available reader can still reason about supplied input and report the limitation.

## Admission

Workspace definitions replace same-ID User definitions as a whole. A malformed
workspace definition blocks that ID and produces a diagnostic. An explicit
missing, invalid or unavailable ID fails resolution. Blank strings, `null` and
the old `agent` field are invalid.

An Agent inherits its caller’s frozen effective model and shared workspace.
Tools, source versions, instructions and effective authority freeze at admission.
A follow-up keeps the original conversation, instructions and model. On resume,
current policy can remove tools or restrict Bash to foreground work. New grants
require a new task. Direct calls, search and scripts obey the same restrictions. Children
cannot delegate or ask interactive Root questions. Workflow output contracts
remain in effect even when a role has no business tools.

Each activation has up to 100 logical model calls, including a final report-only
call, and one hour from acceptance. An earlier ancestor deadline takes priority.
Roles cannot change those limits. See [Agent ownership](subagent-resources.md).

## Profile editors

Inspect built-ins in the subagent panel. To create a custom role, select the
destination scope, enter its ID, description and instructions, then optionally
choose capabilities. Leaving the capabilities editor untouched preserves
inheritance. Saving a custom role makes it available through discovery.

## Upgrading agent profiles

Remove the obsolete `agent.agents` setting after reviewing your installed roles.
Rewrite each TOML role as Markdown and remove the old file. Review the desired
capability categories explicitly. A role with no tools needs `capabilities: []`.
Model selectors, per-source permissions, individual tool names, invocation
overrides and lifecycle timeouts are unsupported in role files. Keep service
selection and resource policies in [configuration](configuration.md).
