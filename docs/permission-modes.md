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
Active members use Code Mode. Each proposal that needs escalation or
extra connections gets its own review.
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

The Server checks script syntax, first-line options and tool selection before
running JavaScript. The worker has no ambient host access. Its tool calls go
through the same preparation and permission checks as direct calls. The Server
resolves aliases, dynamic tool names and paths at the time of the call. A
branch the script skips issues no request. Plan checks the actual arguments,
including the resolved target of a write to `PLAN.md`.

An explicit Ask on entry covers entry only. A child that needs approval waits
for a decision on its exact arguments. Allow runs that child once and returns
the result to the script. Rejection returns `authority_denied`. Cancellation
stops the invocation. Earlier effects can already have committed.

After a restart, rustX replays recorded results to reconstruct JavaScript state.
An interrupted approval remains in the audit history. Recovery stops before
starting a child whose approval lost its live waiter.
A changed Client binding or an uncertain external effect prevents further
dispatch. Submitting the script again creates a new occurrence and can repeat
effects.

## Workflow approval

The Server checks entry permissions and validates the entire graph and its
dependencies before a Run. Automatic skips model review of orchestration.
Only visited Tool nodes request action permissions. Each visit and retry
has its own identity. A denial stops the Run without starting the executor,
retrying, using a default value or taking a failure branch.

A Code node runs an interpreter on the host. The decision covers the runner,
source and input together. Business Review and Questionnaire nodes retain
their own interactions.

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
They run in the session workspace. Redirects on a routine command, directory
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

Automatic uses the shared Auxiliary model selection. The reviewer returns a
strict JSON object with `decision` and `explanation`. An `allow` continues,
`ask` requests a human decision and `deny` refuses execution.

The reviewer receives the canonical task's Human or Agent provenance or the
admitted scheduled Claim, invocation identity, business arguments, mutation
target, matrix decision and structured Bash analysis. Model-authored
explanations never establish user authority.

A direct call can request human approval after denial or review failure with
a nonblank `elevation_reason`. For a script child or Workflow node, missing,
incomplete, timed-out or invalid review requires a human decision on the
exact prepared operation. If that interaction is unavailable, the operation
cannot start. Cancellation ends the request.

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
