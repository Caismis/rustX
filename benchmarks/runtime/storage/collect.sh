#!/usr/bin/env bash
set -euo pipefail

bins=$(realpath "${1:?directory with before and after harnesses}")
raw=${2:?empty output directory}
mkdir -p "$raw/before" "$raw/after"
export RUSTX_REQUIRE_PROVIDER_EMULATOR=1

for round in 1 2 3; do
    sides=(before after)
    if (( round % 2 == 0 )); then sides=(after before); fi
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

for n in 1000 10000 100000; do
    for side in after before; do
        echo "sync $n $side"
        output="$raw/$side/$n-sync"
        RUSTX_MEASURE_MESSAGES=$n strace -f -qq --seccomp-bpf -ttt -e trace=fsync,fdatasync \
            -o "$output.trace" "$bins/$side/rustx/tests" --ignored --nocapture \
            --test-threads=1 measure_history_reads > "$output.log" 2>&1
        grep -q 'test result: ok. 1 passed' "$output.log"
    done
done
