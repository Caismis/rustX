# CAD and document preview

CAD and document preview lets users open the right-side Workbench panel for the active Workspace or Session, browse files, render text/document/STEP-CAD previews, toggle fullscreen or collapse, and inspect clear failure states when files are missing, unreadable, or exceed bounds.

## Sub-features

- `preview-file-select`: open `[data-workbench]`, browse `Workspace files`, and pick a text, document, or `.step` CAD file.
- `preview-render`: verify rendered text/document/3D canvas loads without console errors.
- `preview-interactions`: toggle `Fullscreen` / `Exit fullscreen`, open additional tabs (`New tab`), and collapse/reopen `[data-preview-toggle]`.
- `preview-failure-state`: request a malformed or removed file and confirm the viewer shows a bounded error state without crashing the workspace panel.

## How to get to it (user POV)

- Select a Workspace (`Workspace A`) or open a Session on `Home`.
- Click the right-panel toggle button (`[data-preview-toggle]`) to open the Workbench sidebar.
- Click `Workspace files`, navigate into folders, and click a target file to preview it in a Workbench tab.

## Driving it with Playwright

Preconditions:

- Stack launched via `scripts/launch.ts --scenario web_config_repair` with test files you copy into `<workspaceA>/` after launch (e.g. a UTF-8 text file, a Markdown/PDF document, and a STEP fixture from `web-console/test/fixtures/geometry/`).
- `scripts/doctor.ts` exits `0`.

- **Open Workbench and browse files.** Connect and select `Workspace A`. Click `page.locator('[data-preview-toggle]')`. Wait for `const panel = page.locator('[data-workbench]')` to be visible, then click `panel.getByRole('button', { name: /Workspace files/ })`.
- **Load and inspect file preview.** Click the seeded filename button (e.g. `panel.getByRole('button', { name: 'sample.txt', exact: true })` or a `.step` file). Wait for the preview container (`panel.locator('pre')` for text, or `[data-geometry-format="step"] canvas[data-geometry-lod="full"]` for a fully loaded STEP model) to render its expected content.
- Use a desktop viewport such as 1440 × 1000 for the layout checks. Narrow screens open fullscreen. Click `page.getByRole('button', { name: 'Fullscreen', exact: true })` and verify `[data-sidebar-right-panel="fullscreen"]`; click `Exit fullscreen`; click `panel.getByRole('button', { name: 'Collapse right sidebar', exact: true })` and verify `[data-sidebar-right-open]` disappears and focus returns to `[data-preview-toggle]`.
- **Verify failure state.** Remove or corrupt a previously listed file on disk (or open a malformed `.step` fixture) and reopen it in the Workbench. Confirm an inline preview error state renders while the Workbench chrome and other tabs remain interactive.
- **Proof.** Capture screenshots of the loaded preview, fullscreen state, and failure state, plus browser console error list (empty on valid previews).

## Gotchas

- STEP preview needs a filesystem observation on a mutable workspace. If Markdown works but STEP fails, check the Product Host response for `workspace_watch_capacity`. On Linux, test local watcher availability with `node -e 'require("node:fs").watch("/", () => {}).close()'`. Retry on a host with capacity.

- Set `RUSTX_NATIVE_STEP_EXECUTABLE` to the compiled native OCCT helper when testing native-STEP parity (`web-console/test/e2e/native-step.spec.ts`); browser-only OCCT WASM preview runs out of the box with `pnpm --dir web-console build`.
- Switching between `Workspace A` and `Workspace B` scopes Workbench tabs to the selected workspace; tabs from Workspace A do not leak into Workspace B.
- Never load files through `file://` URLs; all preview bytes must flow through Product Host routes including `/product-host/workbench-preview`.
