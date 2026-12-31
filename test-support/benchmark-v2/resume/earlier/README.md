# Earlier #415 resume trial

This trial cancelled the activation after the ownership append. The [later trial](../README.md) cancels the caller before the append. Neither affected run here delivered the resumed message after cancellation. Both reference runs agreed. The client error changed from `InvalidState` with “delivery may be unknown” to `AgentNotDelivered`. That difference does not establish delivery. This trial has no port.

| History | Initial child PIDs | Resumed child PIDs | Resumed model requests |
| --- | --- | --- | --- |
| `063b4a27b9b2c43e13c8d38ff5c36cec641fbc86` | 196192, 196462 | 196211, 196494 | 0, 0 |
| `f4c044e9f9aa519254b3f7279de847a4df0ae992` | 197411, 197529 | 197441, 197557 | 0, 0 |

The continuation fixture starts a native parent, observes the first child at the provider and waits for its successful settlement. It sends `AgentSendMessage` to the same inactive Agent. On the second activation the witness calls the registry's `cancel` with `UserRequested` after durable ownership and before driver release. It checks the committed reason and Cancelling state. The child records the first control event. Each new child received Cancel. The provider saw no resumed message and `AgentWait` showed Cancelled. This tests cancellation winning the handoff. It makes no claim about later cancellation.

On #413, `src/runtime/subagent/process.rs` lines 1636 through 1662 already select Cancel or Delegate exclusively. `src/local_runtime/subagent_child.rs` lines 439 through 445 drain and exit on pre-delegation cancellation. `src/runtime/subagent/registry/agents.rs` lines 219 through 226 explain the ambiguous reply.

## Replay

Run `python3 -B test-support/benchmark-v2/resume/replay.py` to audit the records. The saved digest covers the original two-line patch context on the affected revision. The distributed patch uses one context line to avoid whitespace-only lines. Both forms produced identical source files on both revisions.

Apply [history.patch](history.patch) to each fresh history export separately. Both patched trees matched the executed sources byte for byte. Use Rust 1.98.1, the warmed target, `CARGO_PROFILE_TEST_DEBUG=0` and `CARGO_INCREMENTAL=0`. Run sequentially, moving `trace` out of the export after each execution. The patch instruments disposable exports only.

```sh
timeout 1200 cargo test -j4 --offline --locked --test subagent --no-run
timeout 1200 cargo test -j4 --offline --locked --test subagent -- --exact end_to_end::continuation::resume_cancel --nocapture
mv trace trial-1.trace
timeout 1200 cargo test -j4 --offline --locked --test subagent -- --exact end_to_end::continuation::resume_cancel --nocapture
mv trace trial-2.trace
```

[runs.jsonl](runs.jsonl) contains setup at step 0 and both observations per history. [warm.log](warm.log) retains an earlier interrupted setup. Shell lookup of `env` left the target and job limit unset. That build used a scratch target and exited 130 before testing. Its generated cache was removed. All recorded history runs used `/tmp/rustx760-drive/schema1/target` and four jobs.
