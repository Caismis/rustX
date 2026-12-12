# Workflow visual editor

The Workflow visual editor lets users browse Global and Workspace YAML workflows, inspect and edit DAG nodes and edges on the React Flow canvas, configure node settings in the Inspector, save through the Product Host CAS boundary, and reload saved YAML from disk.

**Status:** Recipe documented (grounded in `web-console/test/e2e/workflow-editor.spec.ts`). Not yet executed in the initial `verify-rustx` smoke run.

## Sub-features

- `workflow-library`: open the `Workflows` primary navigation page and select a Global or Workspace workflow card.
- `workflow-nodes-edges`: add/select nodes (`start`, `model`, `tool`, `branch`, `return`) and connect edges on the `Workflow canvas`.
- `workflow-inspector`: open the `Inspector` complementary panel, configure structured output or variable references via `Choose a variable`.
- `workflow-save-reload`: save changes through the Product Host, verify the YAML file updates on disk, reload, and confirm the edited graph persists.

## How to get to it (user POV)

- Connect to the App Server and select a Workspace on `Home`.
- Click `Workflows` in `navigation[name="Primary navigation"]`.
- Click a workflow card button (`listitem` containing `button[name="<workflow_id>"]`) or create a new workflow in the target scope.

## Driving it with Playwright

Preconditions:

- Stack launched via `scripts/launch.ts --scenario web_console_dogfood` with at least one valid YAML workflow seeded under `<workspaceA>/.agents/workflows/` (for example `examples/local-runtime/.agents/workflows/parallel_review.yaml`).
- `scripts/doctor.ts` exits `0`.

- **Navigate to Workflows.** Connect via `Settings -> Advanced -> Connection`, return `Home`, then click `page.getByRole('navigation', { name: 'Primary navigation' }).getByRole('button', { name: 'Workflows', exact: true })`. The workflow library list becomes visible.
- **Open workflow canvas.** Click `page.getByRole('listitem').filter({ has: page.getByRole('button', { name: 'parallel_review', exact: true }) }).getByRole('button', { name: 'parallel_review', exact: true })`. `region[name="Workflow canvas"]` and `complementary[name="Inspector"]` mount.
- **Select node and edit Inspector.** Focus a node inside `region[name="Workflow canvas"]` (e.g. `getByLabel('Agent node reviews_quality_review', { exact: true })`), press `Enter`, and modify a field or pick a variable with `inspector.getByRole('button', { name: 'Choose a variable', exact: true })`. `Unsaved changes` appears.
- **Save and confirm persistence.** Click `getByRole('button', { name: 'Save File', exact: true })` and wait for `expect(save).toBeDisabled()`. Inspect `<workspaceA>/.agents/workflows/<id>.yaml` on disk to confirm the written change, then reload the page, reconnect, reopen the same workflow, and confirm the updated field renders identically.
- **Proof.** Capture screenshots of the edited canvas/inspector before save and after reload, plus the updated YAML file diff and `providerControl/requests` (0 model requests for pure authoring).

## Gotchas

- Workflow authoring requires an active App Server identity (`native` authority from `initialize`) paired with the Product Host scope; editing fails closed when disconnected.
- Leaving the Workflow page with dirty edits opens an unsaved-changes confirmation modal owned by `ShellNavigationMachine`.
- `web_console_dogfood` expects zero provider requests if you only test authoring; pass `check = false` (or stop without asserting script consumption) when using a chat scenario for authoring-only checks.
