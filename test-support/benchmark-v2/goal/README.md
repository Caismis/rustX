# Interrupting an adopted Goal after an edit

[Issue #350](https://github.com/Caismis/rustX/issues/350) requires an interrupt to affect only the Goal revision that admitted the attempt. The [registered #366 case](../public.tsv) qualifies on a live attempt. The [earlier recovery trial](../archived/README.md) remains excluded.

The [witness](witness.rs) waits until the model sees a canonical Goal continuation. At that point the runtime has adopted revision 2 and charged one round. In a fresh control it interrupts that attempt directly. In the second run it edits the same Goal to revision 3 before interrupting the old attempt. It holds the next admission and reads the durable Goal at cancellation and again after settlement.

| Revision | No edit | Edited before interrupt |
| --- | --- | --- |
| Affected `6487224c5` | Paused at 3 | Paused at 4 |
| Reference `a775e7094` | Paused at 3 | Active at 3 |
| Port `4866c45d9` with [fault](fault.patch) | Paused at 3 | Paused at 4 |
| Clean port `4866c45d9` | Paused at 3 | Active at 3 |

Both repetitions in each row gave the same result. Each attempt settled with one request and one round charged. The [affected runtime](https://github.com/Caismis/rustX/blob/6487224c5/src/runtime/conversation_runtime.rs#L4980-L4987) paused the active Goal without comparing its revision. The [repair](https://github.com/Caismis/rustX/blob/a775e7094/src/runtime/conversation_runtime.rs#L4998-L5011) passes the adopted reference to the pause operation. The port keeps the identity check and removes just the revision comparison.

Run `python3 -B test-support/benchmark-v2/goal/replay.py` in a full checkout to audit the [records](runs.jsonl). Append a fresh output directory to rebuild and repeat the observations. The historical exports used Rust 1.98.1 and the port used Rust 1.100.0. These focused runs establish eligibility only. Scoring requires the full root and durable suites with the external witness withheld.
