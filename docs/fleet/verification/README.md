# Fleet delivery verification

## FLEET-02

Run the gate from the repository root with Bash, Java on `PATH`, and the TLA+ tools jar.

```bash
TLC_JAR=/path/to/tla2tools.jar docs/fleet/verification/check.sh
```

The runner prints a fresh temporary directory for configs, logs, and traces. It exits zero only when TLC completes each positive check and reports the expected violation for each negative check or witness.

[FleetLanes.tla](FleetLanes.tla) bounds the Board to five posts across three active Runs. In Run 1, User posts 1 and 2 target A and B. Root post 3 targets A. States 2 and 4 of `run` represent stopped intervals. Each Restart publishes one User post to A as part of the same transition. Run 3 publishes post 4 and Run 5 publishes post 5.

Two dispatchers can prepare the same key, lose a commit reply, and retry. A failed lookup yields `Unknown` and requires a fresh lookup. Cancellation removes a frozen membership for the rest of the trace. Stop and Restart preserve prepared keys and Inbox history. Commit checks the post's original Run and current membership.

| Case | Required result |
| --- | --- |
| `lanes` | Each Inbox accepts a key at most once, while valid. Native sequence order follows Board order within each Run, sender, and recipient membership. |
| `fifo` | With only the predecessor check disabled, `FIFO` fails. In `fifo.log`, a recipient accepts post 2 while post 1 is absent. |
| `later` | `NoLater` fails when A accepts posts 4 and 5 in their respective Runs while dispatcher 1 still holds unaccepted post 1 for A. |
| `stale` | Bypassing the Run check after A accepts post 5 lets an older prepared key commit. `Safety` fails. |
| `independent` | `Blocked` fails when A has accepted `<<3,1,2>>` while B has no receipts and a dispatcher holds an unknown lookup result. This shows that independent delivery is reachable. |

[FleetDelivery.tla](FleetDelivery.tla) checks one post through settlement, crash recovery, queued or immediate adoption, and membership replacement. `none` checks safety. `live` checks eventual settlement or deletion under fair service. `unfair` must lose progress. `post`, `key`, `fence`, `run`, `member`, and `partial` each weaken one safeguard and must violate `Safety`.

Both models assume stable identities and atomic owner commits. The lane witnesses establish reachability. They do not prove starvation freedom. Native integration tests must verify physical writer fencing, process death, receipt identity, and recovery against the implementation.
