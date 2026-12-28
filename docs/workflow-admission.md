# Workflow admission and Agent selection

YAML defines a complete bounded program at `.agents/workflows/<name>.yaml`.
User and Workspace discovery follows [CFG3 identity shadowing](configuration.md).
A Workspace file replaces the User file with the same id. Invalid definitions
stay visible for repair. A session-scoped definition also needs its session grant.
A valid program with cold dependencies exposes a request for the whole workflow.
That request cannot start any node until every branch and nested body passes
admission. A repair refreshes availability without starting a run.

Each fixed Tool node selects an exact method. Agent nodes resolve the same
roles as interactive delegation. Omitting the role selects `general-purpose`.
Optional inherited services do not become fixed dependencies. A reviewer can
receive a change as input without gaining permission to call the Git service.

Discovery and offline check/explain perform no external preparation.
For a cold source, check and explain report `unprepared` with the node path
and exit with code 3. The workflow remains requestable. A disabled workflow
cannot be requested.

Admission calculates the required sources, resolves credentials and
uses the existing lifecycle owner to prepare exact capabilities. The admitted
program freezes Tool definitions and global policies, child profiles, model
bindings, Skill versions and its runtime generation. It never rereads files while
running. Replacing a binding prevents further calls through the old connection.
Existing leases allow in-flight work to settle.

Workflow retains its existing language and progression/value/budget/settlement
owners. The outer Tool is foreground-only and sequential. Cancellation, native
candidate identity, human Review, bounded loops, terminal uniqueness and durable
recovery remain unchanged. See [offline authoring](workflow-authoring.md).

### Agent entry checks

Plan denies unelevated Agent entry when either side requires the native
default. In Automatic, the default requires Auxiliary review. If the other
side also requires human approval, the runtime rejects entry because a
single permission cannot enforce both checks.
