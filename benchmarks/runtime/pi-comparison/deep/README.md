# Deep session commands against #782

Compare release app servers from #782 and a candidate on the same host.
Use Python 3.12 with websockets and the Rust tools from the checkout.
Set BASE_BIN and NEW_BIN to absolute paths to the two matching executables.
From the clean candidate repository root, run

```sh
set -eu
base=3a113c37c0440be6462c20708b6bb1dde6f42c93
scratch=$(mktemp -d)
mkdir "$scratch/base" "$scratch/new"
git archive "$base" | tar -xC "$scratch/base"
git archive HEAD | tar -xC "$scratch/new"
git rev-parse "$base" HEAD > "$scratch/revisions"
cd "$scratch"
export CARGO_TARGET_DIR="$scratch/target" CARGO_BUILD_JOBS=3
driver=new/benchmarks/runtime/pi-comparison/deep
python3 "$driver/build.py"
python3 "$driver/pairs.py" "$BASE_BIN" "$NEW_BIN" results 100000 10
```

The builder enables `test-hooks` only for the seed example in each disposable archive. Both examples use their own
SQLite test helpers. For a smoke test use a fresh directory and `64 1`
instead of `100000 10`. Save revisions and build flags with the results.

Each server completes one real turn. The seeder fills its ledger to the
requested message count, including native context, and projects one fixed
message. Each action gets a fresh process and database copy. Edit and
regenerate branch before the original question and discard the long suffix.
Send uses the projected message. This tests a deep source ledger with
bounded provider input. It excludes long inherited prefixes, rendering
and background session list refresh.

Timing begins after resume and subscription, at command dispatch.
Admission ends at the accepted submission reply. For #782 this includes
branch, editor read, switch, submission intent, attach and send. The
candidate accepts the branch submission before reattachment. HTTP ends
when the fixture reads request headers. Visible and settled end at the
first observed answer and completed attempt respectively, including
observations in a reattachment checkpoint. History validation follows timing.

Pair order reverses each round. The runner saves executable hashes, sample
records, request bodies and logs. It rejects failed or missing samples,
unequal paired request bytes, duplicate requests, and wrong answers or saved
history. Inspect samples.jsonl and the matching sample folder on failure.
Rerun `python3 "$driver/summarize.py" results` for per-side medians in ms,
the range and median of candidate/base ratios and a 95% bootstrap interval
for that median (10,000 resamples). A single pair checks correctness only.
