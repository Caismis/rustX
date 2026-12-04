# CAD review plugin

Open this directory as a Workspace with a configured User model. To use an
existing Workspace, copy `.agents/plugins/cad` to `<workspace>/.agents/plugins/cad`
and merge the three tables from [rustx.toml](rustx.toml) into its configuration.

The supervised `python3` on the Execution Client must have `fastmcp` available
(for example, version 4.0.3). In a Session, ask the Agent to use `cad:review`
and search for “datum”. The `mcp__cad__tools__search` tool reads the bundled
`checklist.txt` and returns “Each tolerance must identify its datum.” The script
and text file travel together when the Execution Client runs on another machine.

The second MCP entry illustrates Streamable HTTP. To use it, replace the
placeholder URL in `mcp.json` with your MCP endpoint, advance the manifest
version or force reload, and select tools from `plugin:cad:reference`. The
Server must be able to reach that endpoint under Workspace network policy.

## Try a scoped override

1. To enable CAD across Workspaces, install the `cad` directory in
   `~/rustx/.agents/plugins/` on the Server and merge the example tables into
   `~/rustx/rustx.toml`. A Workspace without a binding inherits the User copy.
2. In the example Workspace, edit the local checklist, set a new `version` in
   its `plugin.json`, and check the version. Its enabled Workspace binding
   selects the whole local package. Other Workspaces still use the User copy.
3. For just one Session in this Workspace, bind the exact User reference from
   `plugin/list`, or choose `disabled`. Clear the Session choice to return to
   the Workspace copy. Delete the Workspace binding to inherit the User copy.

When developing at a fixed manifest version, force reload after editing files.
A version pin can reuse an older retained release. Both releases share that
installation’s `PLUGIN_DATA`, so a data migration may require a separate data
restore when rolling back. See [package configuration](../../../docs/configuration.md#agent-plugin-packages).
