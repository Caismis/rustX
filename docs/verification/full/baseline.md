# FULL baseline reliability

## Gate 0 fixes

The [Gate 0 report](https://github.com/Caismis/rustX/pull/760#issuecomment-8172163687) lists seven failures. The [cold](https://github.com/Caismis/rustX/actions/runs/52444640925/attempts/1) and [warm](https://github.com/Caismis/rustX/actions/runs/52452657516/attempts/1) FULL runs passed on the first attempt at `4b4e3b446`, a dispatch-only child of the [shared baseline](https://github.com/Caismis/rustX/commit/6f193671deea43714baa1dfd18e7db1ef6e2543a).

| Failure | Regression check |
| --- | --- |
| [Directory replacement](https://github.com/Caismis/rustX/actions/runs/52371302124) | Create or replace the target just before the parent watch starts. Check recursive coverage and delivery to the subscriber. The native test also requires a change inside the replacement. |
| [Python package save](https://github.com/Caismis/rustX/actions/runs/52345516658) | A competing writer must acquire the lock after the guard drops, even with a duplicate descriptor open. |
| [Inherited agent names](https://github.com/Caismis/rustX/actions/runs/52318684026) | Start a wait after the driver exits and before publication. Check that the waiter receives the selected activation's result. |
| [Chat history](https://github.com/Caismis/rustX/actions/runs/52318864779) | Wait for a new settled attempt and its expected answer. |
| [MCP settings](https://github.com/Caismis/rustX/actions/runs/52327475749) | Wait for `aria-busy=false` before leaving the page. This check landed in #761. |
| [Workspace removal](https://github.com/Caismis/rustX/actions/runs/52416601695) | Require a successful removal response and a closed dialog before checking the list. |
| [Fleet composer](https://github.com/Caismis/rustX/actions/runs/52355482881) | Wait for an empty, enabled composer before the next post. |

The worker IPC test drains queued requests and replies at each `Idle` to avoid filling both pipes. The Python guard test hard-links each runner on the executable's filesystem to avoid `ETXTBSY` during relocation.

## Later fixture fixes

The source repair test drains the runtime before it scans for stray backups. [Search setup and MCP cancellation](https://github.com/Caismis/rustX/actions/runs/52543997399/attempts/1) failed on the first attempt after search integration. [Catalog drain](https://github.com/Caismis/rustX/actions/runs/52543997399/attempts/2) failed on the retry.

Search setup now has a five-second budget. The MCP fixture waits for the request's cancellation token even if the progress send was cancelled. The catalog fixture closes the gate socket so it can release a live probe without writing to a stopped one.

## Unrepaired transient failures

The [Path B decision](https://github.com/Caismis/rustX/pull/760#issuecomment-8247679816) flags two recurring failures from [Stage 1](https://github.com/Caismis/rustX/pull/760#issuecomment-8237592676). The job logs show what failed. The causes remain unconfirmed.

| Test | Failure | Follow-up |
| --- | --- | --- |
| `held_host_attachment_timeout_releases_client_lock_and_allows_same_instance_recovery` | `endpoint.control().is_none()` failed at `skill_root_identity.rs:926` in the [clean lock run](https://github.com/MiNisterPaX/rustX/actions/runs/52713934439/job/163153447732) and the [second compaction fault run](https://github.com/MiNisterPaX/rustX/actions/runs/52796863442/job/163450091074). | The [first compaction fault run](https://github.com/MiNisterPaX/rustX/actions/runs/52744691098) failed on a different test. The base arm passed the [first clean run](https://github.com/MiNisterPaX/rustX/actions/runs/52747882802) and the [second](https://github.com/MiNisterPaX/rustX/actions/runs/52806559846). |
| `settings-reasoning-order.spec.ts:59` | After `Configure reasoning order`, `expectOrder` at line 110 timed out after five seconds. It read `[]` instead of `["a-high", "z-off"]` at [390 px](https://github.com/MiNisterPaX/rustX/actions/runs/52764942510/job/163320523026) and [1440 px](https://github.com/MiNisterPaX/rustX/actions/runs/52777798938/job/163366566467). | The [second run of the 1440 px case](https://github.com/MiNisterPaX/rustX/actions/runs/52841968642) passed on the same tree. |
| `child-navigation.spec.ts:3` | At 390 px, `Load earlier` repeatedly detached during a long reply. The click timed out after 120 seconds on [attempt 1](https://github.com/Caismis/rustX/actions/runs/52899873187/job/163774764708). | [Attempt 2](https://github.com/Caismis/rustX/actions/runs/52899873187/attempts/2) passed at the same revision. |
| `chat-flow.spec.ts:143` | The last line's bottom edge measured `534.015625` instead of `534` after [settlement](https://github.com/Caismis/rustX/actions/runs/52666282272/job/162989784414). | The [next run](https://github.com/Caismis/rustX/actions/runs/52671588115) passed with identical Web Console sources. |
