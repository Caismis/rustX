# rustX verification map

Follow the [isolated launch and cleanup procedure](../SKILL.md) for every feature. Drive only the instance you launched. Wait for visible state or provider gates (`providerControl/observations/await`) instead of sleeping.

## Live coverage

| Feature | Verified in an isolated stack | Separate coverage |
| --- | --- | --- |
| [Chat flow](./chat-flow.md) | `web_large_write` verified three settled requests, SQLite storage and all 300 rows and expanded the write before and after reload | Uploads and forks |
| [Workflow visual editor](./workflow-editor.md) | Checked the edited title in YAML and reopened it after reload | Conflicting edits |
| [CAD and document preview](./cad-document-preview.md) | Rendered Markdown and a full STEP canvas, then toggled fullscreen | Native helper parity and malformed files |
| [Settings and Hooks](./settings-hooks.md) | Saved Workspace instructions, checked AGENTS.md and reload, opened Global Hooks | Configured hook rules |
| [Background jobs](./background-jobs.md) | Reconnected while streaming, stopped six attempts including a running tool, sent a new turn | 120-second Bash promotion |

Use `web_config_repair` for the three zero-request checks. Replace its deliberately invalid Workspace A TOML with a comment before testing clean edits. Use a fresh fixture for each scripted conversation. Only record live coverage after doctor, driving, artifact inspection and cleanup succeed.
