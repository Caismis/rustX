# External source demand

MCP definitions in `.agents/mcp.toml` and Python packages in `.agents/tools` are
inert. Discovery captures identities, definitions, provenance, revisions and bounded
diagnostics. It neither connects MCP nor prepares a Python environment.

The native lifecycle is:

```text
definition -> selection -> finite admitted demand -> credential/source resolution
           -> connection or preparation -> capability validation -> exact exposure
```

Root configures its own source access in `agent.tools.sources`. A server key
addresses MCP. `python:<package>` addresses Managed Python. Each value is a
complete policy with `exposure` (`direct`, `code_mode` or `disabled`) and
`selection` (`"all"` or a nonempty exact Tool array). A disabled policy grants
no access or preparation demand. Defining a source or allowlisting a Named Agent
does not admit that Agent's source demand. The Named Agent uses the complete
profile captured at its admission. Workflow Tool nodes and authorized MCP hooks
prepare their own exact targets. See [Tool source policies](tool-source-selection.md).

First Send owns the startup wait for required MCP preparation. Direct MCP can
reuse qualified declarations, and a catalog miss needs live discovery. Direct
MCP overrides require preparation even in `only`. Script-only MCP discovery starts in the background at activation.
Named lookups and calls wait for their source. All Resources helpers can negotiate the
selected source on demand. Managed Python retains package preparation.

The existing source lifecycle owner performs materialization and settlement. Failed
required preparation rejects admission or the entire reload candidate. No alternate
connection manager exists. Tool visibility remains profile-owned; execution,
concurrency, approval and deadlines remain global invocation-policy facts.

Offline config inspection performs no external effects. Explicit diagnostic probes
also respect demand, and Python preparation requires `--prepare`. See the
[full configuration reference](configuration.md#resources-and-admission).
