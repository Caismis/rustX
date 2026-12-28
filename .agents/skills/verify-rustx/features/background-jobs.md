# Background jobs and active run observation

Background jobs covers observing a long-running execution or promoted background shell job, stopping an active turn via the user Stop button, disconnecting and reconnecting without replaying or auto-cancelling server-owned work, and resuming observation of still-running jobs/attempts.

Reconnect to observe work that the server still owns. A stopped attempt stays stopped.

## Sub-features

- `jobs-running-observe`: observe an in-flight Attempt (`A is running.`) or promoted background Bash job (`[data-jobs-running]` when the entire session panel is closed, `[data-session-panel-section="background-jobs"] [data-job-state="running"]` while open).
- `jobs-user-stop`: click `getByRole('button', { name: 'Stop', exact: true })` during an active Attempt and verify the Turn settles as terminal `Stopped` (`[data-turn-process]` disabled without `aria-expanded`, `[data-chat-running]` gone, composer returns to `Send`).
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
- Before sending a gated prompt, create and name the isolated session. Use `AppServerHost.connectRemote` with the launch endpoint and token, `remote.createSession({ cwd: state.workspaceA })`, then `remote.renameSession(id, "New session")`. Shut down that connection, connect through Settings and open the session via the sidebar. This mirrors `shell-actions.ts`. Automatic title work in an unnamed session can consume scripted requests.

- **Start long-running work.** Send `Long action in A` (`web_console_dogfood`) and await the provider gate `GET <providerControl>/observations/await?kind=gate_reached&name=finish-a&timeoutMs=30000`. Verify `A is running.` is visible while the Attempt remains active.
- **Disconnect and reconnect to resume observation.** Open `Settings -> Advanced -> Connection`, click `Disconnect` (verify `[data-connection="disconnected"]`), connect again (verify `.connection-status` reads `Connected`), return `Home`, and confirm `A is running.` is still observed with zero duplicate user turns.
- **Release gate and verify single settlement.** `POST <providerControl>/gates/finish-a/release`. Verify `A is running. A finished.` settles exactly once and `providerControl/requests` shows no replayed request.
- **Verify explicit Stop with `web_stop` in a fresh fixture.** Follow `stop.spec.ts` in order. Send `Stop before output`, `Stop during reasoning`, `Stop during text`, `Stop during long text`, then `Stop during proposal`. The gates are `stop-empty`, `stop-reasoning`, `stop-text`, `stop-long` and `stop-proposal`. At each gate click Stop, verify the next disabled `Stopped` control, then release the gate. Double-click Send for the first prompt. Open Reasoning before the second Stop and check it stays open. On the third Stop check that the partial heading survives and two `[data-assistant-stopped]` markers remain. To test reconnect during streaming, reload and reconnect at `stop-text` before stopping.
- **Finish the provider script.** Send `Stop running tool`, click `Allow once`, wait for `[data-tool-call-id="stopped-bash"] > [data-state="running"]`, toggle the Bash disclosure while the whole-turn control is hidden, then stop and verify `data-state="stopped"`. Send `Continue after all stops`. Expect one final reply, six stopped turns, four partial-output markers and seven provider requests. Reload, reconnect and use `Load earlier` if needed to check the stopped turns before forking.
- **Proof.** Capture screenshots during running state, after reconnect, after settlement, and after explicit Stop, plus `provider-report.json`.

## Gotchas

- Never confuse reconnecting to observe an active job/attempt with resuming a cancelled Attempt: once `Stop` settles an Attempt as `Stopped`, that Attempt is permanently terminal in the Event Journal.
- For `web_bash_promotion`, use the TCP listener and `promotion.listener` fixture from `bash-promotion.spec.ts`. Distinguish the visible `data-job-handle` from the execution identity in `data-job-id`. Click `Stop task …`, then `Click again to confirm` within four seconds.
- In `web_bash_promotion`, foreground Bash promotion to a background job occurs at the real 120-second runtime threshold (`promoted_after_seconds: 120`); do not shorten assertions or fake it with a shortcut.
- Always release held provider gates (`finish-a`, `stop-*`) before calling `scripts/cleanup.ts`, or `dogfood.ts` will wait on active streams during shutdown.
