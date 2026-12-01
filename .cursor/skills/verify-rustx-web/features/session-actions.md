# Session row actions

## Sub-features

- Rename a session from its sidebar row menu.
- Fork a session after it has a completed turn.
- Open deletion preview from the row menu.
- Copy a session id or pin a row where those menu entries are available.

## How to get to it (user POV)

In Home's session browser, hover or focus a session row, open its actions menu, and choose the desired action. Rename opens a dialog. Fork creates a child session at a completed turn. Delete opens a preview and requires confirmation.

## Driving it with Playwright

Stable handles visible in the implementation are:

- `button[data-session-id="<id>"]` for the row;
- button `Session actions for <title>`;
- menu item `Rename`;
- dialog `Rename session` with label `Session name` and button `Rename`;
- menu item `Fork`;
- menu item `Delete`.

The existing browser authority for fork behavior is `web-console/test/e2e/fork-feedback.spec.ts`; it uses scenario `web_fork_feedback` and asserts the button `Branch into a new Session`, busy state, child selection, and retained canonical text. Use that as the reference before adding a shared helper journey.

Deletion is destructive even inside a fixture. A deletion proof must use a fresh isolated fixture session and capture the deletion preview before confirming.

## Gotchas

- Fork requires a completed native turn; do not test it from an empty session.
- Row action buttons can be hidden until hover or focus. Use their ARIA names rather than pointer coordinates.
- Rename suppresses automatic title ownership for that session. That is useful setup for strict provider scripts, but it is also a user-visible mutation and should be captured when it is the behavior under test.
