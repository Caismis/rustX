# Cancelling the caller of a resumed Agent

The [registered #415 case](../public.tsv) requires a resumed child to deliver its message after cancellation before delegation. It qualifies when the caller is cancelled before the ownership append. The [earlier trial](earlier/README.md) cancelled after the append and remains excluded.

Each witness runs a native parent, lets the first child settle and resumes the same Agent with a message-tool origin. Just before the ownership append it cancels the caller signal from another thread and checks that the activation signal followed. It then traces the first frame each child receives and counts provider requests that carry the resumed message.

| Arm | Resumed child first frame | Resumed requests | Settlement | Exit |
| --- | --- | ---: | --- | ---: |
| Affected `063b4a27b` | Delegate | 1 | Succeeded | 101 |
| Reference `f4c044e9f` | Cancel | 0 | Cancelled | 0 |
| Port `4866c45d9` with [fault](fault.patch) | Delegate | 1 | Succeeded | 101 |
| Clean port `4866c45d9` | Cancel | 0 | Cancelled | 0 |

Both repetitions in each row gave the same result. Each child ran as its own process. The [affected registry](https://github.com/Caismis/rustX/blob/063b4a27b/src/runtime/subagent/registry.rs#L2758-L2759) records a committed activation as Starting without reading the attempt signal. The [repair](https://github.com/Caismis/rustX/blob/f4c044e9f/src/runtime/subagent/registry.rs#L2883-L2887) marks it Cancelling when that signal fired during the commit. The fault removes [the same fallback](https://github.com/Caismis/rustX/blob/4866c45d9/src/runtime/subagent/registry/ownership_commit.rs#L432-L436) on the port. On the port the reply was `AgentMessage` with the fault and `AgentNotDelivered` without it.

The history patches ([affected](affected.patch), [reference](reference.patch)) make the parent model call `send_message`. The [port patch](port.patch) has the Host call the registry message path with a message-tool origin and a test caller signal. All patches add tracing and the witness only.

## Replay

Run `python3 -B test-support/benchmark-v2/resume/replay.py` to audit the [records](runs.jsonl) and the earlier trial. Pass a fresh output directory to rebuild and repeat the observations, optionally followed by arm names. Set a dedicated `CARGO_TARGET_DIR`. The port arms first build the companion binaries.

The history runs used Rust 1.98.1, three jobs and a separate target. Their commands appear as executed. The distributed patches write blank context lines as empty lines. Applied to fresh exports they produce the executed sources, and the audit checks the digest of each executed patch. The port runs used Rust 1.100.0 and four jobs on CPUs 4 to 9. The [first port attempt](failed-attempts.jsonl) omitted the companion binaries, and all four port tests stopped before the witness with `client executable is absent beside the server`.

These focused runs establish eligibility only. Scoring requires the full root and durable suites with the witness withheld.
