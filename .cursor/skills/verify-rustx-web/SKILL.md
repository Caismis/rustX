---
name: verify-rustx-web
description: Verify the rustX Web console by launching the real App Server, fake provider, Product Host, production Web build, and a browser; use for end-to-end proof of user-visible Web behavior.
---

# Verify rustX Web

Use this skill when a rustX Web console change needs user-path evidence, especially before calling a UI or session-lifecycle change done. The harness is Playwright driving Chromium against the production Web build, the real `rustx app-server`, the real local Product Host, isolated workspaces, and the repository's strict fake provider. It does not use a mocked runtime.

The self-contained smoke proof is:

```sh
node .cursor/skills/verify-rustx-web/verify-web.mjs run send-message \
  --evidence .verification-evidence/<run-name>
```

It launches, doctors, drives the mapped `send-message` feature, captures evidence, and cleans up in one invocation. `<run-name>` must be unique for each run.

## Launch

Prepare the checkout once when artifacts or dependencies are absent:

```sh
cargo build --bins
pnpm --dir web-console install --frozen-lockfile
pnpm --dir web-console build
```

Then launch through the helper:

```sh
node .cursor/skills/verify-rustx-web/verify-web.mjs run send-message \
  --evidence .verification-evidence/<run-name>
```

The helper starts each verification instance with isolated scratch state:

- `test-support/fake-provider` through `uv run --frozen`, scenario `web_fork_feedback`.
- `target/debug/rustx app-server` with a temporary config, runtime root, token files, and workspaces `Workspace A` and `Workspace B`.
- `vite preview` serving `web-console/dist` on a free loopback port, with `RUSTX_WORKSPACE_HOST_CONFIG` pointing at the isolated Product Host config.
- headless Chrome or Chromium. Set `RUSTX_CHROME_EXECUTABLE` when the browser is not in a standard location, or `RUSTX_BROWSER_WS_ENDPOINT` to connect to an already launched pinned browser server.

Ready means all of these are true, not merely that a port answers:

1. the fake provider printed its readiness endpoint;
2. the App Server printed its WebSocket readiness endpoint;
3. Vite preview returns a successful response for `/`;
4. Chromium can load the Web console; and
5. the helper has written `launch.json` and `doctor.json` under the evidence directory.

The command normally exits after cleanup. Do not treat a long-running helper as stuck until it has exceeded 90 seconds without writing new evidence.

## Doctor

Run the helper first whenever the instance looks suspicious. Its doctor stage is read-only and answers whether the instance is worth driving:

- `target/debug/rustx` exists;
- `web-console/dist/index.html` exists;
- `web-console/node_modules/vite/bin/vite.js` exists;
- the preview URL returned a successful index response;
- a usable browser executable or browser WebSocket endpoint was found.

The results are in `<evidence>/doctor.json` and `<evidence>/launch.json`. If prerequisites are missing, the helper exits before starting any process and names the missing artifact. Re-run the preparation commands in Launch rather than weakening the check.

Useful failure artifacts:

- `<evidence>/preview.log` for Vite preview output;
- `<evidence>/preview-error.log` when preview never became ready;
- `<evidence>/browser.json` for the browser mode and executable;
- `<evidence>/provider-report.json` for strict fake-provider request accounting when shutdown was reached.

## Drive

The harness is Playwright. Drive stable user-facing handles, not coordinates:

- connection: `Settings`, `Connection mode`, `WebSocket endpoint`, `Access token`, `Connect`, and `.connection-status`;
- session list: `View options`, `Refresh list`, and `button[data-session-id="<id>"]`;
- composer: textbox `Message` and button `Send` (Enter in the composer is also a user path);
- conversation: `Canonical conversation`, tab `Chat`, tab `Trajectory`, and table `Trace ledger`;
- session row actions: `Session actions for <title>`, then menu items such as `Rename`, `Fork`, or `Delete`.

The shipped `send-message` recipe performs this exact sequence:

1. Seed the precondition through the production App Server API: create a session in fixture `Workspace A` and manually name it `Verification smoke`. This is setup, not the behavior being proved. The manual name suppresses rustX's independent automatic title request so the strict one-request fake-provider script remains focused on the user-driven send.
2. Open the Web console and connect in remote mode with the fixture endpoint and bearer token.
3. Refresh the session list and open the seeded session by `data-session-id`.
4. Fill the `Message` composer with `Fork source` and press Enter.
5. Wait until `Canonical conversation` contains `Completed fork answer.`.
6. Verify the same answer through the production `session/history` App Server read, then reopen the session in the UI and verify the answer again.

Exercise real user paths for behavior under test. Do not replace a click, form submission, navigation, or rendering assertion with an internal store mutation. Production App Server reads are appropriate for side-effect verification after the visible user path has been driven.

## Evidence

Put every run in its own directory, normally `.verification-evidence/<run-name>`. The directory is intentionally ignored by Git. A proof must capture the action and the resulting state. At minimum keep:

- a screenshot and body ARIA snapshot before the action;
- a screenshot and body ARIA snapshot after the visible result;
- machine-readable side-effect evidence;
- provider or backend accounting when the scenario has strict external expectations.

The helper writes:

- `01-opened-session.png/.aria.txt` — selected precondition session;
- `02-before-send.png/.aria.txt` — filled composer before Enter;
- `03-answer-visible.png/.aria.txt` — user-visible settled answer;
- `04-reopened-history.png/.aria.txt` — same answer after leaving and reopening the session;
- `durable-history.json` — production `session/history` evidence containing the answer;
- `provider-report.json` — strict fake-provider script completion and request count;
- `proof.json` — machine-readable verdict and artifact list;
- `launch.json`, `doctor.json`, `browser.json`, and `preview.log`.

A proof is incomplete if it shows only the final screen. When a feature changes files, workspace state, session history, or provider traffic, capture that side effect as well. Mocks are acceptable only at the external model boundary, where this repository already uses the strict fake provider. The fake provider is not a runtime mock: rustX still owns session execution, persistence, tools, workspace authority, and the WebSocket protocol.

## Cleanup

The helper cleans up in `finally` after successful and failed ordinary runs:

1. closes the browser or browser context it created;
2. terminates only the exact Vite preview process group it started;
3. stops the exact App Server and fake-provider child processes owned by `startDogfood`;
4. removes only the fixture temporary directory; and
5. leaves the evidence directory intact.

Never kill by process name. Do not use `pkill chrome`, `pkill vite`, `pkill rustx`, or broad port cleanup; those can destroy the user's own session. If a helper invocation is interrupted by a signal or power loss, inspect `launch.json` for that run's exact preview PID and endpoint before terminating anything, and remove only `/tmp/rustx-web-console-*` directories whose ownership and age identify them as verification scratch. Evidence under `.verification-evidence/` is never cleanup input.

After any failed iteration, run the helper again only after confirming the previous command exited. The ordinary failure path already performs the cleanup above; evidence from the failed attempt should be retained for diagnosis.

## Helpers

- `.cursor/skills/verify-rustx-web/verify-web.mjs` — executable self-contained smoke proof. Invoke it as `node .cursor/skills/verify-rustx-web/verify-web.mjs run send-message --evidence .verification-evidence/<run-name>`. It intentionally supports the proven `send-message` journey first; add new journeys beside it rather than copying selectors into ad hoc scripts.
- `web-console/test/e2e/dogfood-server.ts` — repository-owned real App Server, fake provider, and workspace fixture used by the helper.
- `web-console/test/e2e/shell-actions.ts` — repository-owned user-path connection helpers used by the helper.

The feature map in `features/` is the maintained list of user-visible coverage. Extend the map and helper together when new verification journeys are added.
