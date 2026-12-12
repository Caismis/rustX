# Background jobs and active run observation

Background jobs covers observing a long-running execution or promoted background shell job, stopping an active turn via the user Stop button, disconnecting and reconnecting without replaying or auto-cancelling server-owned work, and resuming observation of still-running jobs/attempts.

**Important semantic distinction:** Reconnecting resumes *observation* of an active server-owned Job or Attempt. A cancelled Attempt is terminal and is never resumed mid-flight; only a new user turn starts a new Attempt.

**Status:** Recipe documented (grounded in `web-console/test/e2e/console.spec.ts`, `web-console/test/e2e/stop.spec.ts`, and `web-console/test/e2e/bash-promotion.spec.ts`). Not yet executed in the initial `verify-rustx` smoke run.

## Sub-features

- `jobs-running-observe`: observe an in-flight Attempt (`A is running.`) or promoted background Bash job (`[data-jobs-running]` while collapsed, `[data-session-panel-section="background-jobs"] [data-job-state="running"]` while open).
- `jobs-user-stop`: click `getByRole('button', { name: 'Stop', exact: true })` during an active Attempt and verify the Turn settles as terminal `Stopped` (`[data-turn-process]` disabled and open, `[data-chat-running]` gone, composer returns to `Send`).
- `jobs-disconnect-reconnect`: disconnect via `Settings -> Advanced -> Connection -> Disconnect` (or reload the page) while work runs on the server, reconnect, and verify observation reattaches to the same running Session/Job without duplicating prompts or cancelling it.
- `jobs-terminal-settlement`: release the provider gate (or let the background job finish) and confirm the settled output appears once.

## How to get to it (user POV)

- Open a Session in `Workspace A` and send a prompt that stays running (e.g. gated behind `finish-a` in `web_console_dogfood`, or a long-running Bash tool in `web_bash_promotion`).
- To stop an active Attempt, click the `Stop` button in the composer footer.
- To test disconnect/reconnect observation recovery, open `Settings -> Advanced -> Connection`, click `Disconnect`, then click `Reconnect` (or reload the browser and reconnect), and return to the Session.
- To inspect background jobs, click `[data-session-panel-toggle]` and inspect `[data-session-panel-section="background-jobs"]`.

## Driving it with Playwright

Preconditions:

- For disconnect/reconnect observation: launch via `scripts/launch.ts --scenario web_console_dogfood`.
- For explicit user Stop behavior: launch via `scripts/launch.ts --scenario web_stop`.
- `scripts/doctor.ts` exits `0`.

- **Start long-running work.** Send `Long action in A` (`web_console_dogfood`) and await the provider gate `GET <providerControl>/observations/await?kind=gate_reached&name=finish-a&timeoutMs=30000`. Verify `A is running.` is visible while the Attempt remains active.
- **Disconnect and reconnect to resume observation.** Open `Settings -> Advanced -> Connection`, click `Disconnect` (verify `[data-connection="disconnected"]`), connect again (verify `.connection-status` reads `Connected`), return `Home`, and confirm `A is running.` is still observed with zero duplicate user turns.
- **Release gate and verify single settlement.** `POST <providerControl>/gates/finish-a/release`. Verify `A is running. A finished.` settles exactly once and `providerControl/requests` shows no replayed request.
- **Verify explicit user Stop (`web_stop`).** Send `Stop during text`, await gate `stop-text`, click `getByRole('button', { name: 'Stop', exact: true })`, release `stop-text`, and assert `[data-turn-process]` displays disabled `Stopped`, `[data-assistant-stopped]` is visible, `[data-turn-tail]` is absent, and `[data-chat-running]` count is `0`. Confirm sending a follow-up starts a *new* Attempt rather than continuing the cancelled one.
- **Proof.** Capture screenshots during running state, after reconnect, after settlement, and after explicit Stop, plus `provider-report.json`.

## Gotchas

- Never confuse reconnecting to observe an active job/attempt with resuming a cancelled Attempt: once `Stop` settles an Attempt as `Stopped`, that Attempt is permanently terminal in the Event Journal.
- In `web_bash_promotion`, foreground Bash promotion to a background job occurs at the real 120-second runtime threshold (`promoted_after_seconds: 120`); do not shorten assertions or fake it with a shortcut.
- Always release held provider gates (`finish-a`, `stop-*`) before calling `scripts/cleanup.ts`, or `dogfood.ts` will wait on active streams during shutdown.
