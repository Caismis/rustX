# Workflow library and editor

## Sub-features

- Open the Workflows surface from primary navigation.
- Inspect workflow library entries.
- Open a workflow editor.
- Edit fields and save or discard drafts.
- Run or inspect workflow execution where the fixture provides a workflow-capable workspace.

## How to get to it (user POV)

Click `Workflows` in the primary navigation. The library lists workflow files available to the connected product. Opening an entry shows its editor or detail surface. Workflow-capable workspaces expose execution and inspection behavior through the same native authority as sessions.

## Driving it with Playwright

Start from button `Workflows` in navigation `Primary navigation`. The library surface uses heading text from the workflow dictionary and row or card buttons named by workflow titles. Existing browser authorities are the `web-console/test/e2e/workflow-*.spec.ts` suites. They use scenarios such as `web_workflow_conformance`, `web_workflow_observation`, and `web_workflow_review`, because those scenarios seed `.agents/workflows/review_pr.yaml` and related workspace configuration.

Do not use the basic `web_fork_feedback` fixture for workflow coverage: it does not seed a workflow library. A workflow proof must select a scenario that creates the workflow precondition, then capture the library entry, the user action, and the resulting editor or execution state.

## Gotchas

- Workflow coverage is precondition-heavy. Missing `.agents/workflows` fixture data is a seed failure, not a product failure; record it here rather than weakening the journey.
- Many workflow suites use native Tool execution. Approval mode and workspace `rustx.toml` fixture content matter.
- Do not reuse screenshots across viewport or locale variants unless the proof explicitly controls both.
