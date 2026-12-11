# rustX verification map

This directory is the maintained feature map for verifying user-facing behavior in the rustX Web Console. Read this index before driving the app, then follow the matching feature file.

## Baseline preconditions

- Build prerequisites completed (`cargo build --bins --locked`, `uv sync --frozen` in `test-support/fake-provider`, `pnpm --dir web-console build`).
- Instance launched via `.agents/skills/verify-rustx/scripts/launch.ts` with a unique `--run-id`, ephemeral ports, and disposable temporary directories.
- `.agents/skills/verify-rustx/scripts/doctor.ts --state <state.json>` exits `0` with all six checks green.
- Never drive a user's personal `~/rustx` instance or a server started outside this verification run.

## Driving conventions

- Prefer ARIA roles, accessible names, stable visible copy, and `data-*` attributes over CSS layout classes or pixel coordinates.
- Connect through the real UI (`Settings -> Advanced -> Connection -> Remote App Server`) using the `endpoint` and `tokenFile` printed by `launch.ts`.
- Never use `page.waitForTimeout` to guess readiness; wait on visible accessible state or provider control gates (`providerControl/observations/await`).
- Always run `scripts/cleanup.ts` after driving (pass or fail) and confirm proof files survive under `artifacts/verify-rustx/<run-id>/`.

## Proof and coverage status

Each feature recipe records whether it was executed live in the current verification wave or documented as a ready-to-drive recipe grounded in existing E2E selectors:

| Feature | File | Current status |
| --- | --- | --- |
| 1. Chat flow | [`chat-flow.md`](./chat-flow.md) | **Executed live** via `scripts/drive-chat.ts` (`web_large_write`) |
| 2. Workflow visual editor | [`workflow-editor.md`](./workflow-editor.md) | Recipe documented (grounded in `web-console/test/e2e/workflow-editor.spec.ts`) |
| 3. CAD / document preview | [`cad-document-preview.md`](./cad-document-preview.md) | Recipe documented (grounded in `web-console/test/e2e/workbench.spec.ts`, `native-step.spec.ts`) |
| 4. Settings / Hooks configuration | [`settings-hooks.md`](./settings-hooks.md) | Recipe documented (grounded in `web-console/test/e2e/settings.spec.ts`, `accessibility.spec.ts`) |
| 5. Background jobs | [`background-jobs.md`](./background-jobs.md) | Recipe documented (grounded in `web-console/test/e2e/bash-promotion.spec.ts`, `console.spec.ts`, `stop.spec.ts`) |

Do not mark a documented-only feature as verified until its full `Launch -> Doctor -> Drive -> Evidence -> Cleanup` loop has been executed and its proof artifacts inspected.

## Features

- [Chat flow](./chat-flow.md): create a conversation in a workspace, submit a prompt, observe streaming and native tool execution, and verify durable history after reload.
- [Workflow visual editor](./workflow-editor.md): navigate to Workflows, open or author nodes and edges, configure the Inspector, save, and reload from disk.
- [CAD and document preview](./cad-document-preview.md): open the right-side Workbench, pick workspace files (text, documents, STEP/CAD), verify rendering interactions, and observe failure states.
- [Settings and Hooks configuration](./settings-hooks.md): navigate Global/Workspace Settings and Hooks catalog, read/edit/save config units, and verify persistence after reopening.
- [Background jobs](./background-jobs.md): observe running background jobs, stop an active turn cleanly, disconnect/reconnect without replaying cancelled attempts, and re-observe active job state.
