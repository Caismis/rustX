# Execution permissions

The Server applies one of three execution modes, `plan`, `automatic`, or
`full_access`. Switching modes leaves the tool catalog, names, schemas, MCP
discovery and capability selection unchanged.

## Direct calls

The [tool reference](tool-reference.md) lists the business fields and results.
Mode defaults apply after capability selection. These operations default to
Allow in every mode.

- Native reads, including search and directory listing
- Writes and edits targeting the Workspace root's `PLAN.md` and Bash commands proven read-only
- Questions, file delivery, and Todo replacement
- Goal reads and authorized completion or blocker reports
- Schedule reads, Job observations, Agent lists, and Agent waits
- Ordinary Fleet collaboration within an active member’s current authority

`fleet_manage` requires a human decision on each exact proposal in all three
modes, including `full_access`. A resource denial still blocks the call.
Active members use Code Mode. Outer approval leaves concrete proposals
subject to their own review, including escalation and extra connections.
Users create and activate Fleets.

Other file mutations, unproven Bash commands, Goal creation and changes to
objective or pursuit, schedule changes, stops, delegation, messaging, and
external calls follow the defaults below. External calls include MCP Resources,
Managed Python, Hosted tools, and Workflow invocation.

## Modes

| Mode | Default behavior |
| --- | --- |
| `plan` | Native reads and approved bookkeeping allowed; Write/Edit may change only workspace-root `PLAN.md`; Bash requires a proven read-only classification; other defaults refuse without `elevation_reason`. |
| `automatic` | Allow ordinary workspace edits, routine development commands and configured MCP methods. Ask on destructive MCP hints. Send remaining reviewable operations to Auxiliary. |
| `full_access` | Defaults allowed without Auxiliary or ordinary human review. Effective explicit `deny` / `ask` resource settings still apply. |

Session stores the selected mode. Child Agents inherit the invoking
execution's frozen mode; they do not own a separate mode picker.

## Automatic workspace edits

Automatic allows Write and Edit after the Execution Client prepares an
ordinary target inside the bound workspace. This includes new files, reports
and writes above the reviewer's input limit. The Server uses the logical
path from that preparation. The Client still owns the physical target,
commit checks and abort. A failed preparation stops the operation.

External and unresolved targets need review when otherwise admissible.
The same rule covers these case-insensitive path components.

- Git metadata in `.git`, `.gitconfig`, `.git-credentials` and `.gitmodules`
- `.env`, its dot variants, `.ssh`, `.aws`, `.gnupg`, `.kube`, `.netrc`, `.npmrc` and `.pypirc`
- `credentials`, `credentials.json`, `credentials.toml`, `mcp-auth.json`, `id_rsa`, `id_ed25519` and files ending in `.pem` or `.key`
- rustX configuration and resources in `rustx.toml`, `AGENTS.md`, `.agents` and `.rustx`

An ordinary name can still contain sensitive data. Automatic trusts the
workspace and skips content review for eligible edits. Plan keeps its
exact, case-sensitive workspace-root `PLAN.md` exception.

## Resource overrides

A resource may omit permissions or declare all three mode entries with values
`default`, `allow`, `ask`, or `deny`. Exact-tool objects replace source
defaults. Workspace completely shadows Global for the same canonical resource.
Effective `deny` cannot be overridden by elevation, review, or Full Access.

## MCP tool annotations

The Web Console’s MCP tool cards and the TUI `/tools` command show the server’s
claims. A server can misstate its behavior. Choose `ask` or `deny` for tools
whose claims you do not trust. The winning tool or server rule takes precedence
in each mode. Only `default` uses this table, in order.

| Server hints | Plan | Automatic | Full Access |
| --- | --- | --- | --- |
| `destructiveHint: true`, even alongside `readOnlyHint: true` | Elevate | Ask a human | Allow |
| `readOnlyHint: true` and `openWorldHint: false` | Allow | Allow | Allow |
| `destructiveHint: false`, `idempotentHint: true` and `openWorldHint: false` | Elevate | Allow | Allow |
| All other combinations, including no hints | Elevate | Allow | Allow |

An unannotated configured method can change business data. Automatic trusts
that server and does not infer effects from the method name. Native wrappers
that list or read MCP resources still use their own resource policy.

To require approval for the raw method `send` on a configured server
`mail`, add this table in the server's `.agents/mcp.toml`.

```toml
[mcp_servers.mail.tools.send.permissions]
plan = "default"
automatic = "ask"
full_access = "default"
```

Use `[mcp_servers.mail.permissions]` with the same values for a server-wide
default. A complete per-method table replaces that default.

Elevate means Plan refuses the call unless the model supplies a reason and a
human approves it. An omitted `openWorldHint` leaves the tool open to external
interaction. The ordinary MCP default excludes Managed Python, including
packages that plugins expose through MCP. Hints never select a tool,
grant access to a disabled route or authorize automatic replay.

Code Mode keeps its whole-script checks. Plan applies the table to resolved
literal calls. An Automatic child requiring human approval needs that approval
on the outer script, even when the Auxiliary reviewer allowed the script.

## Elevation

An elevatable tool accepts a root `elevation_reason` alongside its business
fields. `update_goal` exposes it because some actions can require approval.
Absent, null, and blank reasons request no elevation. The runtime extracts the
reason once, checks the original schema, and passes only business data to the
executor. The root name is reserved. Nested fields of the same name remain data.

MCP policy uses the bound server and exact raw tool name. For plugin servers,
`plugin_packages.<binding>.mcp.<server>.permissions` supplies the default and
`plugin_packages.<binding>.mcp.<server>.tools.<tool>.permissions` the override.
Clearing the override restores inheritance. An Allow cannot expose a missing
route or provide Goal or Scheduler authority.

## Code Mode approval

Before executing any JavaScript or child call, rustX checks the full input,
including first-line options. A nonblank outer `elevation_reason` requests one
human decision in **every** mode, including Full Access. Without a reason, the
mode determines the check.

| Mode | Before the script starts |
| --- | --- |
| Plan | Classify literal references such as `tools.write`, `tools["write"]`, and literal namespace chains. Any identified operation requiring elevation blocks the entire script |
| Automatic | Review the complete program once against the user task and current capabilities. Denial, invalid output, timeout, or an unavailable reviewer prevents execution |
| Full Access | Allow subject to explicit restrictions |

Plan applies argument-sensitive exceptions only to direct JSON literals. A
variable path in a visible write cannot establish the `PLAN.md` exception.
References in unreachable branches still count. Comments and strings do not.
Plan does not follow aliases, evaluate expressions, or analyze `tools[name]`.
A dynamic target alone causes neither refusal nor a second mode review.

Automatic review accepts up to 64 KiB of serialized Code Mode arguments.
If the complete input exceeds that budget, the script does not start. Submit
a new call with an outer `elevation_reason` to request human approval.

For example, this request submits the whole program for human approval.

```json
{"code":"return await tools.write({path:'notes.txt',content:'Reviewed'})","elevation_reason":"Save the review notes you requested"}
```

The decision binds one principal, occurrence, and complete input. Technical
retries reuse that decision. Changing the input requires a new call. A child
reason has no effect. Every child still checks the selected route, resource
Deny, business arguments, Client binding, domain grants, and revisions. An
explicit resource Ask requires actual outer human approval. If missing, the
child fails without a nested prompt. Earlier effects may have committed. When a
parked or interrupted invocation resumes, rustX reconstructs JavaScript state
using recorded answers and the original approval for that occurrence only.
A changed binding or an uncertain external effect prevents further dispatch.
Submitting the script again creates a new occurrence and can repeat effects.

Later Turns, Agent Activations, independent Workflow Runs, and scheduled
occurrences obtain their own permissions. A transferred Bash command continues
under its original decision. Approval never changes the Session mode.

## Bash analysis

The Server parses each prepared Bash command once. It uses the same facts
for permission checks and reviewer evidence. Readonly requires a proof for
every member. Routine permits a mix of recognized development work and
read-only commands in Automatic. Plan still requires a read-only proof.
If one command needs review, Auxiliary receives the complete invocation
once. A resource denial or mandatory human decision takes precedence.

The [argument rules](../src/runtime/permission/bash/routine.rs) recognize
the following forms.

- Git status, diff, log and show with ordinary display options, revisions or local paths
- Cargo build, check, test, fmt and clippy with recognized project selectors and flags
- npm and pnpm tests and build scripts, pytest, Ruff check and format, tsc, ESLint, Prettier and Vitest
- `mkdir` with local directory names and optional `-p` or `--parents`

Routine commands can run project scripts, compiler plugins and Git helpers.
They use the trusted workspace. Redirects on a routine command, directory
changes mixed with routine work, unrecognized options, dynamic syntax,
publication, deployment and broad deletions require review. Examples include
`git push`, `cargo publish` and `cargo test && ./upload`.

### Upstream pin and provenance

| Item | Value |
| --- | --- |
| Upstream | [zai-org/ZCode](https://github.com/zai-org/ZCode) |
| Pinned commit | `b95ebaffeab641907b38652f45c1502bd762972d` (`chore: sync ZCode source v3.18.0`) |
| Upstream license | Apache-2.0 |
| Reference modules | `bash-command-parser.ts`, `bash-semantics.ts`, `bash-readonly-policy-argv.ts` (+ policy tables / callbacks) |
| Rust parser | [`brush-parser`](https://crates.io/crates/brush-parser) 0.4.x (MIT) — POSIX/bash AST; replaces ZCode's TypeScript `unbash` |

Adopted rules: bounded AST walk over simple commands / pipelines / `&&` `||` `;`
sequences; dynamic expansions (command/process/parameter/arithmetic/brace) and
unsupported compounds fail closed; data-driven per-command `safeFlags` /
allow-any / multiword policies; known write options (`sed -i`,
`find -delete/-exec`, `tree -o`); safe env-assignment and
input-redirect allowlists; `command` / `builtin` / `noglob` wrapper stripping;
conservative refusal for executable behavior that cannot be proven from argv.

Intentional differences from ZCode:

- `brush-parser` instead of `unbash` (Rust-native AST).
- Unquoted globs (`*`, `?`, `[`) are unproven (post-expansion argv is unresolved).
- Path-qualified executables (`/usr/bin/sed …`) are unproven.
- brush `[[ … ]]` ExtendedTest / brace-group / subshell / function / loop /
  conditional compounds are unsupported → unproven.
- Git always falls outside the read-only proof. Automatic accepts only the
  query forms in the argument rules. Repository settings can run filters
  and helpers even for those commands.
- Windows CMD dialect handling is omitted (rustX Bash is POSIX).
- Bare `env` is command-only read-only; `env …` wrappers stay unproven.


## Acceptance evidence

P01–P22 mapping and remaining gaps: `docs/permission-modes-p01-p22.md`.

## Auxiliary permission review

Automatic-mode `Review` uses the shared #543 Auxiliary model selection (default
lowest Profile). The reviewer returns a strict `{decision, explanation}` JSON
object (`allow`|`deny`). Invalid, timed-out, or unavailable review fails closed.
Native review facts include the canonical task's Human/Agent provenance or the
admitted scheduled Claim, business arguments, mutation target, matrix decision
and structured Bash analysis. The direct-call reviewer requires complete
evidence. Code Mode uses the whole program review described above. Model-authored
explanations never establish user authority.
For a direct call, a nonblank `elevation_reason` can escalate denial or review
failure to human approval for the exact frozen invocation. After a script
review fails, human approval requires a new outer call with that reason.

## Sparse reminders

A bounded permission-mode reminder is appended to native context only:

1. before the first model request in a context with no consumed reminder;
2. before the first request after a successfully committed compaction;
3. when a different mode becomes effective at a model-request boundary.

Eligibility is consumed only at successful model-request-start commit, so
pre-start cancellation cannot lose it and retries do not duplicate it.
Reconstruction uses the last committed primary request's mode and context
activation. Unchanged context and mode remain quiet across ordinary resumes.

## Settlement

Permission decides whether a prepared invocation may start. Independent
authorized calls may start as soon as their own decision is Allow, without
waiting for unrelated Ask/Review siblings. ToolResults still commit atomically
in original model call order. Tool-level Sequential/Parallel authoring is
removed. Bash can request background execution with `run_in_background`.
