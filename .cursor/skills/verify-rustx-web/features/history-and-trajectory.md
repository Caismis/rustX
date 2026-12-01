# Read conversation history and trajectory

## Sub-features

- Open a previous session from the sidebar.
- Read the canonical Chat history.
- Load earlier history when the conversation exceeds the initial window.
- Switch to the Trajectory tab.
- Inspect trace rows and event details without resuming runtime work unnecessarily.

## How to get to it (user POV)

From Home, click a session in the sidebar. Chat opens with the retained conversation. Long conversations can expose a `Load earlier` control. The `Trajectory` tab shows the native trace ledger; clicking a request row opens `Event details`.

## Driving it with Playwright

Useful stable handles are:

- `button[data-session-id="<id>"]` to open the session;
- `Canonical conversation` for Chat content;
- button `Load earlier` for paging older rows;
- tab `Trajectory`;
- table `Trace ledger`;
- row selector `[data-request-owner]`;
- complementary region `Event details` and button `Close details`.

The shared smoke proof already covers the short reopen path: after sending, it returns Home, clicks the same `data-session-id` row, and asserts the settled answer is visible again. That evidence is `04-reopened-history.png/.aria.txt` plus `durable-history.json`.

For deep history, use the existing repository authority in `web-console/test/e2e/chat.spec.ts` and `web-console/test/e2e/reading.spec.ts` before inventing a new recipe. Those suites use scenario `web_chat_history` or generated reading fixtures because a meaningful `Load earlier` test needs more entries than the initial window.

## Gotchas

- A short one-turn conversation does not prove paging. Do not claim `Load earlier` coverage without enough durable entries.
- Cold durable reads and runtime resume are separate concerns. Record which one a journey is proving.
- Trace content is not identical to Chat content; assert trace rows in `Trace ledger`, not in the canonical conversation.
