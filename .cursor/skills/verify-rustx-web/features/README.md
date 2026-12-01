# rustX Web verification feature map

This map is the maintained index of user-visible Web console coverage. A verification run is complete only when the feature's observable end state and side effects are captured through the real user path. Prefer the shared helper in `../verify-web.mjs` over one-off scripts.

| Feature | File | Current scripted proof |
| --- | --- | --- |
| Connect and browse workspaces | [connect-and-workspaces.md](connect-and-workspaces.md) | Covered as the entry portion of `send-message` |
| Send a chat message | [send-message.md](send-message.md) | Yes: `verify-web.mjs run send-message` |
| Read conversation history and trajectory | [history-and-trajectory.md](history-and-trajectory.md) | Reopen assertion in `send-message`; deep reading not yet scripted here |
| Session row actions | [session-actions.md](session-actions.md) | Not yet scripted here |
| Workflow library and editor | [workflows.md](workflows.md) | Not yet scripted here |

When a journey cannot be driven because fixture seed data lacks a precondition, record that in the feature's `Gotchas`; do not weaken the journey just to make it pass.
