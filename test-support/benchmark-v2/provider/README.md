# Public provider qualification

Each [witness](runs.jsonl) compared the registered parent and repair, then the fault and control on `4866c45d9`. The process exits successfully when it can report the observation. `check.py` requires the exact buggy value on faulty inputs and the repaired value on controls. All 24 observations matched. None counts as a detection by the verification suite.

| Case | Faulty behavior | Control in the same run |
| --- | --- | --- |
| #165 `empty-calls` | The stream reports a tool-call finish with zero complete calls. The assembler accepts it. | A normal stop may have zero calls. |
| #118 `overflow` | The Anthropic adapter reports a generic provider error for `BadRequestError`. The agent stops after one request without compaction. | The equivalent `invalid_request_error` triggers one compaction and succeeds on the second request. |
| #653 `heartbeat` | A comment produces no progress notification. | A ping still produces one notification. Both streams deliver the same text. |

The overflow witness passes the observed adapter error to the agent through a scripted model. It checks the recovery decision without an external provider. The fault port restores the older classification on the Anthropic stream only. The heartbeat witness checks delivery of progress events. It does not measure an idle timeout.

## Reproduce

From a full checkout on Linux with Rust 1.100.0, GNU time and timeout, use a populated Cargo cache for each recorded lockfile. `run.py` uses offline Cargo builds. Its optional arguments select a subset such as `overflow`.

```sh
p=test-support/benchmark-v2/provider
out=$(mktemp -d)
python3 -B "$p/check.py"
python3 -B "$p/discovery.py" "$out/exclusions"
python3 -B "$p/run.py" "$out/build" > "$out/replay.jsonl"
```

The original run used a warm target. Three preliminary commands (`old`, `pilot`, `first`) were stopped with exit 143 during environment preparation or lock contention before any witness ran. The isolated trees initially selected Rust 1.98.1. The replay pins 1.100.0. Its first record describes the files at launch. During the run the overflow witness was adapted for historical APIs before compilation. The published driver also accepts a fresh output path. The original driver and pre-adaptation hashes in the first record therefore differ from the published files. The offline audit reconstructs each compiled witness from Git and verifies its build-time digest, lockfile, patch, command, order and observations. Setup timings include host contention. `first_failure_seconds` records command completion for a matched faulty observation.

[Exclusions](exclusions.json) describe proposed discovery removals. The generator checks their application. Full owner runs and per-tool attribution remain outstanding.
