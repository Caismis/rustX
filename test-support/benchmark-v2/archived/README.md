# Repeated public witnesses

Five of six registered failures reproduced twice on both the affected revision and the fault port. The [48 executions](runs.jsonl) reran the external witnesses after v2 registration. No v1 suite result contributes to either v2 score.

| Case | Affected and fault port | Reference and clean port |
| --- | --- | --- |
| #690 | Two handshakes, replacement admitted, empty drain | One handshake, replacement blocked, close failure retained |
| #158 | A shutdown appears as `UserRequested` | A shutdown appears as `RuntimeShutdown` |
| #366 | Same revision stays active after interruption | Same revision pauses after interruption |
| #671 | Immutable content request 46800 returns `ReadCutExpired` | The first 64 bytes match the retained text |
| #718 | A fresh read after expiry encounters a closed context | The new read completes after session recovery |
| #672 | Both sessions register the plugin | Only the first session registers the plugin |

**Exclude this recovery probe for #366.** The [registration](../public.tsv) requires the older attempt to pause a newer revision. The newer revision remained active in all eight reopen runs with one round charged. Only the same-revision control failed. The v1 Goal results concern that different failure. The [live attempt](../goal/README.md) tests the registered case separately.

**Keep #672 variability visible.** The original [historical probe](../../study/durable/README.md) observed the stale plugin in one of ten additional trials. Both affected v2 trials reproduced it. These results justify keeping the case for full owner comparisons. They give no assurance about the next pair of trials.

## Replay

Run `python3 -B test-support/benchmark-v2/archived/replay.py` at the repository root. The audit reconstructs the schedule from the public manifest and seed 757. It checks revision and binary identities, witness selectors, counts, exit codes, log hashes and diagnostics. It requires no executable artifacts.

To repeat the measured commands on the exact archived Linux builds, supply a fresh output directory and the build directories from the [runtime](../../study/runtime/README.md), [durable](../../study/durable/README.md) and [client](../../study/client/README.md) studies.

```sh
python3 -B test-support/benchmark-v2/archived/replay.py "$out" "$RUNTIME_STUDY" "$DURABLE_WORK" "$CLIENT_WORK"
```

The runner checks executable hashes against the [MCP](../../study/runtime/690.json), [subagent](../../study/runtime/158.json), [client](../../study/client/rust-setup.json) and [durable](../../study/durable/manifest.json) build receipts before execution. Runtime and client ports use `c23cfb615`. Durable ports use `da5a43e83`. The subagent reference is the landed `5ccc1bf24`. The #671 parent is also the #672 reference. The runtime and durable witnesses use their original fixture directories and the durable process companions. The client witness runs from its build directory. Its eight commands followed the first 40 in manifest order, continuing the same seeded schedule. The 1,200-second ceiling applies per command. Recorded times exclude the earlier builds and hash checks.

The repository distributes source and receipts only. Rebuilding using the two linked studies can change binary digests with paths or toolchains. Treat those as new build receipts and keep their results separate from this exact-build audit. The original discovery exclusions are documented in the [runtime plan](../../study/runtime/plan.md) and [durable plan](../../study/durable/plan.md). A new owner comparison must also account for later equivalent assertions.
