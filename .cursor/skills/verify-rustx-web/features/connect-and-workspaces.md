# Connect and browse workspaces

## Sub-features

- Open connection settings from the Web console.
- Switch to remote connection mode.
- Enter the App Server WebSocket endpoint and bearer token.
- Connect and observe status `Connected`.
- Return home and inspect the fixture workspaces `Workspace A` and `Workspace B` in the session browser.

## How to get to it (user POV)

Open the Web console, click `Settings`, choose remote connection mode, paste the endpoint and access token, click `Connect`, close settings, and return to Home. The sidebar contains the workspaces authorized by the Product Host.

## Driving it with Playwright

Use the repository helper `connectRemote(page, endpoint, token)` from `web-console/test/e2e/shell-actions.ts`. Its stable controls are:

- button `Settings`;
- label `Connection mode`, value `remote`;
- label `WebSocket endpoint`;
- label `Access token`;
- button `Connect`;
- `.connection-status` with text `Connected`.

After returning home, assert the tree `Session browser` contains buttons `Select Workspace Workspace A` and `Select Workspace Workspace B`.

The shared proof already performs this path before opening a session:

```sh
node .cursor/skills/verify-rustx-web/verify-web.mjs run send-message \
  --evidence .verification-evidence/<run-name>
```

Capture the connected home view before proceeding. The smoke proof stores it as `01-opened-session.png` after session selection; connection-only evidence should also capture the state immediately after `.connection-status` becomes `Connected`.

## Gotchas

- The fixture endpoint and token are generated for every run. Never hard-code them.
- Remote tokens are sensitive. Evidence should show UI state, not token values.
- The preview must own or proxy the real Product Host. A page that renders but cannot list `Workspace A` and `Workspace B` is not ready.
