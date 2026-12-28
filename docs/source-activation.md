# External source demand

MCP definitions in `.agents/mcp.toml` and Python packages in `.agents/tools` are
inert. Discovery captures identities, definitions, provenance, revisions and bounded
diagnostics. It neither connects MCP nor prepares a Python environment.

The native lifecycle is:

```text
definition -> selection -> finite admitted demand -> credential/source resolution
           -> connection or preparation -> capability validation -> exact exposure
```

Root method access follows each [MCP service](configuration.md#root-agent).
Global search inspects a snapshot. A targeted lookup can prepare the selected
connection. A fixed workflow node binds its exact leaf independently. A paused
service cannot be used by either path.

Managed Python packages retain their package identity and verified environment.
Plugin component pauses belong to the installed package. Named profiles keep
their own restrictions. See [tool discovery](tool-source-selection.md).
