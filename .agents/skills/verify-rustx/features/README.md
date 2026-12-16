# rustX verification map

This directory is the maintained feature map for verifying user-facing behavior in the rustX Web Console. Read this index before driving the app, then follow the matching feature file.

## Baseline preconditions

- Build prerequisites completed (`cargo build --workspace --bins --locked`, `uv sync --frozen` in `test-support/fake-provider`, `pnpm --dir web-console build`).
- Instance launched via `.agents/skills/verify-rustx/scripts/launch.ts` with a unique `--run-id`, ephemeral ports, and disposable temporary directories.
- `.agents/skills/verify-rustx/scripts/doctor.ts --state <state.json>` exits `0` with all six checks green.
- Never drive a user's personal `~/rustx` instance or a server started outside this verification run.

## Driving conventions

- Prefer ARIA roles, accessible names, stable visible copy, and `data-*` attributes over CSS layout classes or pixel coordinates.
- Connect through the real UI (`Settings -> Advanced -> Connection -> Remote App Server`) using the `endpoint` and `tokenFile` printed by `launch.ts`.
- Never use `page.waitForTimeout` to guess readiness; wait on visible accessible state or provider control gates (`providerControl/observations/await`).
- Always run `scripts/cleanup.ts` after driving (pass or fail) and confirm proof files survive under `artifacts/verify-rustx/<run-id>/`.

## Live coverage at `9b57644a5`

| Feature | Verified in an isolated stack | Separate coverage |
| --- | --- | --- |
| [Chat flow](./chat-flow.md) | `web_large_write` checked all 300 rows and expanded the write before and after reload | Uploads and forks |
| [Workflow visual editor](./workflow-editor.md) | Edited the node title and checked the saved YAML | Reopen and conflicting edits |
| [CAD and document preview](./cad-document-preview.md) | Rendered Markdown and a full STEP canvas | Native helper parity and malformed files |
| [Settings and Hooks](./settings-hooks.md) | Saved workspace guidance, checked disk and reload, opened User Hooks | Configured hook rules |
| [Background jobs](./background-jobs.md) | Reconnected while streaming, stopped six attempts including a running tool, sent a new turn | 120-second Bash promotion |

Use `web_config_repair` for the three zero-request checks. Replace its deliberately invalid Workspace A TOML with a comment before testing clean edits. Use a fresh fixture for each scripted conversation. Only record live coverage after doctor, driving, artifact inspection and cleanup succeed.
