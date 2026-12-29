# Track 2 promotion, public case 580

Run from the repository root with Rust 1.100.0. The first command audits the saved observations. The second rebuilds the test and reruns each case in a fresh directory.

```sh
d=test-support/benchmark-v2/promotion
python3 -B "$d/replay.py"
python3 -B "$d/replay.py" "$(mktemp -d)/results"
```

Each side has one setup and two exact library test runs with a 1,200 second limit per command. The launcher disables unrelated test bodies, uses four Cargo jobs and keeps the lockfile locked. Setup builds the library test and stages `rustx-execution-client` and `bash-supervisor` beside the executable Cargo reports. The Client starts with an empty environment, so both processes use `preview-state` in the fixture workspace. Git extraction and fixture preparation precede setup timing.

## Decision

A real Bash command writes a start marker and sleeps. The private job must be absent from the registry. The staged Execution Client marks receipt of `BashOutputTail`, holds that request for three seconds and marks release before handling it. The timer covers `adopt` through the active listing of the accepted execution ID. Require publication under two seconds while the request is pending. This allows scheduling slack above the 500 ms preview budget. Require the affected and fault runs to show the same job only after release at two seconds or later and fail the specific assertion. Missing markers, failed admission and other panics cannot qualify.

The witness cancels the job and waits for settlement after recording the elapsed time and marker state.

## Results

`runs.jsonl` contains four setups and eight focused runs. The recorded commands include setup and teardown. Each row records command wall time in seconds and peak RSS in KiB. The first actionable failure on both faulty sides was `preview stalled promotion` in repetition one.

| Side | Time to active listing in ms | Preview state in both runs | Test result twice |
| --- | --- | --- | --- |
| Affected | 3032, 3039 | Released | Failed |
| Reference | 532, 534 | Pending | Passed |
| Fault | 3037, 3038 | Released | Failed |
| Clean | 539, 538 | Pending | Passed |

## Earlier attempts

`attempts.jsonl` records the excluded attempts. Step zero is setup. Steps one and two are focused runs.

| Attempt | Reason for exclusion |
| --- | --- |
| `run/data` | Stopped a cold build to reuse the warmed target. Setup exited 130. |
| `attempt2` | Copying to `debug/deps` failed. Cargo reported a different test directory. |
| `trials` | Both runs on each history failed the Bash start guard. The supervisor was missing and the Client inherited no environment variables. Fault setup passed a vector where the owner binding required a closure. |
| `qualified` | Both histories showed the expected preview state, but Tokio workers panicked during teardown. Stopped fault setup with exit 143 and added the settlement wait on every side. |

## Port scope

The port binds the job owner required by its registry on both sides. `fault.patch` removes only the preview timer from the production select. The port retains its cancellation branch and async transport. This tests the pending preview contract. It does not measure executor starvation or exact deadline precision. No generated inputs, owner runs or scores are involved.
