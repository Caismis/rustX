#!/usr/bin/env bash
set -euo pipefail

bins=$(realpath "${1:?directory with before and after harnesses}")
raw=${2:?empty output directory}
mkdir -p "$raw/before" "$raw/after"
export RUSTX_REQUIRE_PROVIDER_EMULATOR=1

for round in 1 2 3; do
    sides=(before after)
    if (( round % 2 == 0 )); then sides=(after before); fi
    for side in "${sides[@]}"; do
        python3 "$(dirname "$0")/envelopes.py" "$bins/$side/rustx/tests" \
            > "$raw/$side/envelopes-$round.jsonl"
    done
    for n in 1000 10000 100000; do
        for side in "${sides[@]}"; do
            echo "history $n $side $round"
            log="$raw/$side/$n-$round.log"
            RUSTX_MEASURE_MESSAGES=$n "$bins/$side/rustx/tests" --ignored --nocapture \
                --test-threads=1 measure_history_reads > "$log" 2>&1
            grep -q 'test result: ok. 1 passed' "$log"
        done
    done
    for sample in {0..5}; do
        for side in "${sides[@]}"; do
            log="$raw/$side/wire-$round-$sample.log"
            "$bins/$side/conformance/tests" --nocapture --test-threads=1 \
                conversation_recall::recall_with > "$log" 2>&1
            grep -q 'test result: ok. 3 passed' "$log"
        done
    done
done

"$bins/after/rustx/tests" --ignored --nocapture --test-threads=1 \
    measure_ranked_query_plans > "$raw/after/plans.log" 2>&1
grep -q 'test result: ok. 1 passed' "$raw/after/plans.log"

cc -std=c11 -O2 -Wall -Wextra -Werror -fPIC -shared "$(dirname "$0")/sync.c" -ldl -o "$raw/sync.so"
for n in 1000 10000 100000; do
    for side in after before; do
        echo "sync $n $side"
        output="$raw/$side/$n-sync"
        command=("$bins/$side/rustx/tests" --ignored --nocapture --test-threads=1 measure_history_reads)
        if (( n == 1000 )); then
            RUSTX_MEASURE_MESSAGES=$n strace -f -qq --seccomp-bpf -ttt -e trace=fsync,fdatasync \
                -E "LD_PRELOAD=$(realpath "$raw/sync.so")" -o "$output.trace" "${command[@]}" \
                9>"$output.calls" > "$output.log" 2>&1
        else
            RUSTX_MEASURE_MESSAGES=$n LD_PRELOAD="$(realpath "$raw/sync.so")" "${command[@]}" \
                9>"$output.calls" > "$output.log" 2>&1
        fi
        grep -q 'test result: ok. 1 passed' "$output.log"
    done
done
