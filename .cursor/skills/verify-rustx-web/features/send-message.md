# Send a chat message

## Sub-features

- Open an existing session from the sidebar.
- Focus the `Message` composer.
- Send `Fork source` with Enter.
- See the assistant answer `Completed fork answer.` in the canonical conversation.
- Reopen the session and see the same answer retained.
- Confirm the answer exists in production `session/history` storage.

## How to get to it (user POV)

Connect to the App Server, open a session in `Workspace A`, type a message in the composer at the bottom of Chat, press Enter, and wait for the assistant response. Leaving and reopening the session should show the completed exchange.

## Driving it with Playwright

Run the scripted proof:

```sh
node .cursor/skills/verify-rustx-web/verify-web.mjs run send-message \
  --evidence .verification-evidence/<run-name>
```

The user-path selectors are:

- `View options` then `Refresh list` in the session browser;
- `button[data-session-id="<id>"]` for the session row;
- textbox `Message`;
- `Canonical conversation` containing `Completed fork answer.`;
- tabs `Chat` and `Trajectory` for switching presentation surfaces.

The proof intentionally seeds one precondition through the production App Server API: it creates the session in `Workspace A` and manually names it `Verification smoke`. This is setup only. It suppresses rustX's independent automatic title request so fake-provider scenario `web_fork_feedback` remains a strict one-request script for the user-driven send.

Observable end state:

- article `Assistant response` contains paragraph `Completed fork answer.`;
- the same text is visible after leaving and reopening the session;
- `durable-history.json` contains the same answer;
- `provider-report.json` reports one matched and settled request with no failures.

## Gotchas

- Do not use `getByText('Completed fork answer.')` unscoped after automatic titles run: the sidebar and session title can contain the same text. Scope assertions to `Canonical conversation`.
- Automatic title generation is a real independent model request. Either account for it with a dedicated provider fixture or suppress it with a manual session name during setup, as the helper does.
- Do not assert a fixed number of history reads unless the journey controls cold hydration and attachment timing.
