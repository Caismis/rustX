# Code Mode worker measurements

The new worker took a median 1.626 ms to start, return a value and exit. A fresh worker consuming 256 sequential 32-byte replies took 11.846 ms. All before and after ranges overlap. The measurements do not establish a speedup or a stable estimate of the cost of a checkpoint.

## Scope

The [IPC fixture](../crates/rustx-code-mode-worker/tests/ipc/measure.rs) times a fresh worker process, QuickJS evaluation, framed IPC, reply decoding, script output and process exit. It prepares the reply values before timing. Every timed run checks the requested tool, argument index, reply identity, string length, final character, total bytes consumed, empty Store delta and successful exit. The parallel case issues all calls before the harness answers in reverse order. Serial calls await each reply before issuing the next.

This isolates the worker portion of replay. The baseline can execute the same script against supplied values. It has no recovery controller. Neither side performs business dispatch, SQLite journal reads or writes, supervision, network I/O or artifact publication. The timings exclude those costs and cannot estimate full restart or user-visible latency.

## Results

Linux 7.0.0-43-generic x86_64, Intel Core i9-14900K, 32 logical CPUs, Rust 1.100.0, Cargo release builds. The machine was shared with other Rust builds. One-minute load was 23.62. Each cell gives the median in milliseconds and the minimum and maximum over 11 samples. The starting revision was `b0bb9d34d`. The worker implementation was `a6af62d73`. Each pair alternated which build ran first.

| Script | Reply body per call | Baseline ms | Replay worker ms |
| --- | ---: | ---: | ---: |
| Fresh, no calls | 0 | 1.624 (1.354 to 1.867) | 1.626 (1.375 to 1.844) |
| Single call | 32 B | 1.622 (1.228 to 1.818) | 1.739 (1.597 to 1.820) |
| 16 parallel | 32 B | 1.930 (1.615 to 2.134) | 2.258 (1.787 to 2.806) |
| 64 serial | 32 B | 3.804 (3.121 to 4.561) | 4.174 (3.803 to 5.568) |
| 256 serial | 32 B | 11.032 (10.015 to 12.376) | 11.846 (10.010 to 13.176) |
| 64 serial | 64 KiB | 15.011 (9.867 to 16.344) | 15.791 (12.364 to 17.295) |
| 4 serial | 1 MiB | 15.383 (13.580 to 17.216) | 15.995 (13.538 to 17.399) |

All 154 timed processes in the table succeeded. Each build consumed 4,455 fixture replies. A separate `strace -f -c` run of all seven workloads counted 1,003 baseline and 1,409 current writes. The current worker emits an additional idle checkpoint before each asynchronous delivery. Pipe reads and thread synchronization contribute to the time, especially for many small calls. Scheduling noise was substantial. An earlier exploratory run before a test-only Clippy cleanup measured 26.591 ms for the same 256-call workload on the new worker.

A second run of the reproduction commands completed another 154 processes with no errors. The one-minute load reached 42.79 shortly afterward. The median for 256 serial replies was 20.249 ms on the baseline and 38.335 ms on the current worker. Their ranges were 12.928 to 38.288 ms and 22.977 to 255.025 ms. The large change between runs makes these results unsuitable as timing thresholds.

## Reproduce

Run the following in Bash from the repository root. The baseline receives only the measurement module and its test declaration. Each build uses its own target directory so its test launches the matching worker.

```bash
set -euo pipefail
scratch=$(mktemp -d)
git archive b0bb9d34d Cargo.toml Cargo.lock rust-toolchain.toml crates src/lib.rs |
    tar -x -C "$scratch"
tests=crates/rustx-code-mode-worker/tests
mkdir -p "$scratch/$tests/ipc"
cp "$tests/ipc/measure.rs" "$scratch/$tests/ipc/"
printf '\n#[path = "ipc/measure.rs"]\nmod measure;\n' >> "$scratch/$tests/ipc.rs"

build_worker_fixture() {
    cargo test -p rustx-code-mode-worker --release --locked --test ipc --no-run \
        --message-format=json "$@" | python3 -c '
import json, sys
for record in map(json.loads, sys.stdin):
    if record.get("target", {}).get("name") == "ipc" and record.get("executable"):
        print(record["executable"])'
}
base=$(build_worker_fixture --manifest-path "$scratch/Cargo.toml" --target-dir "$scratch/base")
current=$(build_worker_fixture --target-dir "$scratch/current")
args=(measure::measure_worker_replay --exact --ignored --nocapture)
for binary in "$base" "$current"; do
    strace -f -c "$binary" "${args[@]}" >/dev/null
done
for i in {1..11}; do
    sides=(base current)
    if (( i % 2 == 0 )); then sides=(current base); fi
    for side in "${sides[@]}"; do
        "${!side}" "${args[@]}" > "$scratch/$side-$i.log"
    done
done

python3 - "$scratch" <<'PY'
import json, statistics, sys
from pathlib import Path
for side in ("base", "current"):
    samples = {}
    for path in Path(sys.argv[1]).glob(f"{side}-*.log"):
        for line in path.read_text().splitlines():
            if line.startswith("WORKER_REPLAY "):
                row = json.loads(line.split(maxsplit=1)[1])
                key = (row["workload"], row["calls"], row["bytes"])
                samples.setdefault(key, []).append(row["elapsed_us"] / 1000)
    assert len(samples) == 7
    for key, values in samples.items():
        assert len(values) == 11
        print(side, key, statistics.median(values), min(values), max(values))
PY
```

## Installed-layout restart sample

On the same Linux host, five runs of
`parked_jobs_recover_twice_without_repeating_a_write` used Cargo's test
profile with all features, the fake provider, and the binaries staged in the
installed directory structure. Each run began a new conversation, emitted text,
wrote a file once and asked one question. The harness moved the file, killed
the server twice and answered the original question. All five observed a single
write, one prefix, two provider requests including continuation and zero live
worker descendants at each of the three park checks.

| Measurement | Median | Range |
| --- | ---: | ---: |
| First park, Code Mode JSON bytes before receipt deduplication (5) | 2,253 | 2,252–2,254 |
| First park, Code Mode JSON bytes after deduplication (5) | 2,185 | 2,184–2,185 |
| Kill through reconnected question and worker exit (10) | 472 ms | 423–9,049 ms |
| Answer submission through settled turn (5) | 411 ms | 404–521 ms |
| Final model-facing script result (5) | 133 bytes | 132–134 bytes |

The first park used 13 document revisions including admission. Each re-park
added one 12-byte record. The harness sums UTF-8 content in
`document_revisions` for `kind='code_mode'`. This excludes indexes, SQLite
pages, WAL, native receipts and observation events. The earlier build was
`3e047fccf`, the later build `6a50ff0fb`. Main has no park operation to time.
Local builds and browser tests ran concurrently. The long restart sample is
included. These timings include supervisor settlement, WebSocket startup and
client synchronization. They cannot isolate VM replay cost or establish a
latency threshold.

With installed products prepared and the emulator enabled, repeat five times
and retain the harness output.

```sh
RUSTX_REQUIRE_PROVIDER_EMULATOR=1 cargo test --locked --all-features --test process \
  parked_jobs_recover_twice_without_repeating_a_write -- --ignored --nocapture
```

### Historical measurements for eight simultaneous questionnaires on Linux

Questionnaires now run directly. The current installed-layout test uses
`eight_parked_jobs_release_workers_before_completion_or_cancellation`
to exercise parked scripts.
Three test-profile repetitions on the same machine each started eight
independent App Servers using the code from `0e0505db5`. Each submitted
one real questionnaire and waited for a committed park and worker exit
before starting the next. Once all eight were pending, the harness sampled
each server's Linux `/proc/<pid>/status` and enumerated its descendants.
It then alternated cancellation and submission, one session at a time.

| Measurement | Median | Range |
| --- | ---: | ---: |
| Code Mode worker descendants per parked server (24) | 0 | 0–0 |
| App Server VmRSS in KiB (24) | 219,652 | 217,020–221,572 |
| Cancel request through settled checkpoint (12) | 109 ms | 97–126 ms |
| Answer through settled checkpoint (12) | 310 ms | 295–374 ms |

Every cancelled session had one provider request, every answered session
had two and returned the submitted value. No interaction remained pending.
The RSS samples include the debug host and shared mappings, exclude other
processes and cannot estimate incremental memory per wait within one server.
The timers include client round trips and checkpoint reads. Main lacks a
durable park transition. These observations impose no latency threshold.
