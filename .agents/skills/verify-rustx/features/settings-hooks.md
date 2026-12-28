# Settings and Hooks

Open global Settings from the primary rail. For Workspace settings, return Home, hover `Select Workspace Workspace A`, open `Workspace actions for Workspace A` and choose `Workspace settings`.

## Verify Workspace instructions

1. Launch `web_config_repair`, run doctor and replace the invalid `<workspaceA>/rustx.toml` with `# Workspace A`. Leave it invalid only when testing source repair.
2. Connect to the App Server and open Workspace A settings. Select `Agent` in Settings pages or use the page menu on narrow screens.
3. Fill the textbox in `form[name="Workspace instructions"]` with `Check workspace changes.`. Click the page footer Save and wait for it to become disabled. Check that `<workspaceA>/AGENTS.md` contains the exact text.
4. Return Home, reload, reconnect and reopen the same form. Check the saved value. Capture the form before and after reload.

The Agent page writes instructions directly. On pages with `Follow global settings`, switching it off opens the editor. Save commits the overrides. Restoring inheritance asks for confirmation before clearing them.

## Inspect Hooks

Open `Hooks` in the primary rail. Click `Global` inside the Hooks region. Check the rules or `No hooks configured in this scope.` and capture the page. Browsing calls `hooks/list`. Watch for unexpected `hooks/write` requests. The page also supports editing rules, which requires a separate write test.
