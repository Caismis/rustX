# rustX verification map

Follow the [isolated launch and cleanup procedure](../SKILL.md) for every feature. Drive only the instance you launched. Wait for visible state or provider gates (`providerControl/observations/await`) instead of sleeping.

## Live coverage at `9b57644a5`

| Feature | Verified in an isolated stack | Separate coverage |
| --- | --- | --- |
| [Chat flow](./chat-flow.md) | `web_large_write` checked all 300 rows and expanded the write before and after reload | Uploads and forks |
| [Workflow visual editor](./workflow-editor.md) | Edited the node title and checked the saved YAML | Reopen and conflicting edits |
| [CAD and document preview](./cad-document-preview.md) | Rendered Markdown and a full STEP canvas | Native helper parity and malformed files |
| [Settings and Hooks](./settings-hooks.md) | Saved workspace guidance, checked disk and reload, opened User Hooks | Configured hook rules |
| [Background jobs](./background-jobs.md) | Reconnected while streaming, stopped six attempts including a running tool, sent a new turn | 120-second Bash promotion |

Use `web_config_repair` for the three zero-request checks. Replace its deliberately invalid Workspace A TOML with a comment before testing clean edits. Use a fresh fixture for each scripted conversation. Only record live coverage after doctor, driving, artifact inspection and cleanup succeed.
