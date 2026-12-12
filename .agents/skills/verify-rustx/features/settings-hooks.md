# Settings and Hooks configuration

Settings and Hooks configuration lets users navigate User (global) and Workspace CFG3 settings, edit structured configuration units (Agent, Models, Tools & Permissions, Extensions, Advanced), inspect the read-only Hooks catalog, save through revision-fenced CAS writes, and verify state consistency after reopening.

**Status:** Recipe documented (grounded in `web-console/test/e2e/settings.spec.ts` and `web-console/test/e2e/accessibility.spec.ts`). Not yet executed in the initial `verify-rustx` smoke run.

## Sub-features

- `settings-nav`: enter Global Settings from the primary rail (`Settings`) and Workspace Settings from `Workspace actions for <label>` -> `Workspace settings`.
- `settings-read-edit-save`: toggle `Follow global settings`, modify an Agent/Tools/Extensions setting, wait for CAS commit settlement, and verify `rustx.toml` on disk.
- `settings-reopen-consistency`: navigate away (`Home`), reload/reconnect, reopen the same Settings page, and verify the persisted value renders unchanged.
- `hooks-catalog`: open `Hooks` from the primary navigation rail, switch `User` / `Workspace` scope, and verify configured hook rules or empty/diagnostic states render strictly read-only.

## How to get to it (user POV)

- **Global Settings:** click `Settings` in the primary rail, then select a tab in `Settings pages` or use the `Settings page:` menu on narrow screens (`General`, `Models`, `Agent`, `Tools & Permissions`, `Extensions`, `Advanced`).
- **Workspace Settings:** on `Home`, hover `Select Workspace Workspace A`, click `Workspace actions for Workspace A`, and choose `Workspace settings`.
- **Hooks:** click `Hooks` in the primary navigation rail and select `User` in the `Resource scope` group. Workspace scope requires an active session.

## Driving it with Playwright

Preconditions:

- Stack launched via `scripts/launch.ts --scenario web_console_dogfood`.
- `scripts/doctor.ts` exits `0`.

- **Open Workspace Settings.** Connect, return `Home`, hover `button[name="Select Workspace Workspace A"]`, click `button[name="Workspace actions for Workspace A"]`, click `menuitem[name="Workspace settings"]`. `region[name="Settings"]` becomes visible.
- **Edit and commit a setting.** Select tab `Agent`, enable customization via `switch[name="Follow global settings"]`, then uncheck `switch[name="Automatically load project guidance"]` inside `form[name="Project guidance"]`. Wait until the form no longer has a non-empty `data-draft` attribute (`settledSetting`).
- **Verify disk side effect and reopen consistency.** Read `<workspaceA>/rustx.toml` and assert `inherit = false` is persisted. Return `Home`, reload and reconnect, reopen `Workspace A` -> `Agent`, and confirm the switch remains unchecked.
- **Inspect Hooks catalog.** Click `button[name="Hooks"]` in `navigation[name="Primary navigation"]`. Inside `region[name="Hooks"]`, click `button[name="User"]` and confirm either configured hook rule rows or `No hooks configured in this scope.` appears with zero write RPCs.
- **Proof.** Capture screenshots of the saved Settings form, the reopened Settings form, and the Hooks page, plus the persisted `rustx.toml` snippet.

## Gotchas

- Scalar toggles in Settings auto-commit after a short debounce; wait for `[data-draft]` to clear on the enclosing `<form>` rather than sleeping. Structured editors (such as Model dialogs) commit through explicit `Save` buttons.
- Clicking `Rescan configuration files` under `Advanced` triggers an authoritative reread that re-derives `Follow global settings`; wait for `[data-lifecycle="ready"]` before toggling customization.
- Restoring workspace inheritance via `Follow global settings` prompts for explicit confirmation (`Clear workspace overrides`).
