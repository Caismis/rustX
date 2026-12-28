# Chat flow

Chat flow covers creating a new conversation in an authorized Workspace, submitting a user message, observing streaming output and native tool execution/results, and verifying durable history after a full page reload and reconnect.

## Sub-features

- `chat-create`: open a draft conversation bound to an authorized Product Host Workspace (`Workspace A`).
- `chat-send-stream`: submit a prompt from the composer and observe streaming assistant output without page errors.
- `chat-tool-execution`: execute native tools (`write` and `present`) through the real Rust runtime and inspect the turn process disclosure.
- `chat-history-reload`: reload the browser, reconnect to the same App Server, reopen the Session from the sidebar, and confirm durable history matches.

## How to get to it (user POV)

- Click `Settings` in the primary rail, open `Advanced` -> `Connection`, select `Remote App Server`, fill `WebSocket endpoint` and `Access token`, and click `Connect`.
- Click `Home` in the primary rail, click `New Conversation` in `#home-sidebar`, click `Choose Workspace`, and pick `Workspace A`.
- Type a message into the `Message` textbox and click `Send` (or press `Enter`).
- To reopen an existing conversation later, click its `button[data-session-id]` row in the `Session browser` tree.

## Driving it with Playwright

Preconditions:

- Stack launched with `node .agents/skills/verify-rustx/scripts/launch.ts --scenario web_large_write --run-id <id> --state <state.json>`.
- `node .agents/skills/verify-rustx/scripts/doctor.ts --state <state.json>` exits `0`.

- **Connect client.** Run `scripts/drive-chat.ts --state <state.json> --evidence-dir artifacts/verify-rustx/<id>` (or drive the same Playwright steps: `page.getByRole('button', { name: 'Settings', exact: true }).click()`, select `Advanced` -> `Connection`, set `Connection mode` to `Remote`, fill `WebSocket endpoint` and `Access token`, click `Connect`). `.connection-status` shows `Connected`.
- **Create conversation and send.** Click `Home`, click `#home-sidebar button[aria-label="New Conversation"]`, click `Choose Workspace` -> menuitem `Workspace A`, then use `AppServerHost.connectRemote` to create the fixture session in `state.workspaceA`, rename it to `Native report` and shut down that connection. Open it via `openExistingSession`. Fill `textbox[name="Message"]`, capture `01-action-draft.png`, and click `button[name="Send"]`.
- **Observe tool calls and final reply.** Wait for `Large write finished.` to become visible, read `data-session-id` from `button[data-session-id][aria-current="page"]`, wait for the completed turn control (hidden while running), expand `[data-turn-process][aria-expanded="false"]` if collapsed, expand the first `[data-step-process] > button` only if collapsed, open `write` inside `[data-tool-call-id="large-write"]`, verify `Native write report`, and capture `02-final-chat-state.png` plus `#session-view` ARIA snapshot (`02-final-chat.aria.txt`).
- **Verify durable history after reload.** Call `page.reload()`, reconnect via `Settings -> Advanced -> Connection`, return `Home`, click `button[data-session-id="<id>"]`, confirm `Large write finished.` renders from SQLite history, expand the same write again, and capture `03-reloaded-history.png`.
- **Verify side effects.** Confirm `<workspaceA>/large-write.md` exists on disk with the exact heading, blank line and ordered rows 0 through 299, `<runtimeRoot>/sessions/catalog.json` contains `<sessionId>`, `<runtimeRoot>/sessions/<sessionId>/store.sqlite` has data, `GET <providerControl>/requests` lists three requests and `GET <providerControl>/state` reports success with three settled steps (`provider-report.json`, `side-effects.json`, `trace.zip`).

## Uploads and forks

Use `web-console/test/e2e/uploads.spec.ts` for `web_upload_conformance`. Attach text and image files through `Attach files`. Verify the two batches under `<workspaceA>/.agents/uploads/`, then check the fork after source deletion and reload. The fork shares workspace files. This is a separate scenario from the report driver.

## Gotchas

- Name the fixture before sending. An automatic title request can consume the scripted write response. All three requests can settle even though the file is missing.
- `web_large_write` configures `approval_mode = "full_access"` in `Workspace A` so native `write` executes without an interactive approval prompt. Under `web_console_dogfood` (`plan` mode), mutating `bash`/`write` calls pause for `button[name="Allow once"]`.
- Stop `vite preview` before sending `SIGTERM` to `dogfood.ts` (`scripts/cleanup.ts` enforces this order); stopping `dogfood.ts` first causes in-flight Product Host requests to fail teardown.
- Reloading the browser clears the in-memory Remote connection token; always reconnect through `Settings -> Advanced -> Connection` before checking persisted history.
