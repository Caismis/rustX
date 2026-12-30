#!/usr/bin/env bash
set -euo pipefail

bins=$(realpath "$1")
raw=$(realpath -m "$2")
base=benchmarks/runtime
export PYTHONPATH=test-support/fake-provider/src:benchmarks/mcp:benchmarks/runtime
mkdir -p "$raw"/{before,after}

for round in 1 2 3; do
    order=(before after)
    if ((round == 2)); then order=(after before); fi
    for side in "${order[@]}"; do
        for label in catalog input clone; do
            case $label in
                catalog) test_name=measure_catalog_preparation ;;
                input) test_name=measure_selected_input_preparation ;;
                clone) test_name=measure_catalog_clone ;;
            esac
            log="$raw/$side/$label-$round.log"
            taskset -c 4 "$bins/$side/tests" --ignored --nocapture --test-threads=1 \
                "$test_name" > "$log" 2>&1
            grep -q '1 passed; 0 failed' "$log"
        done
    done
done

for side in before after; do
    for label in catalog input clone; do
        sed -n 's/.*\(catalog\|preparation\) \({.*}\)$/\2/p' "$raw/$side/$label"-*.log \
            > "$raw/$side/$label.jsonl"
    done
    taskset -c 12,13 python3 "$base/input-wire.py" "$bins/$side/rustx" > "$raw/$side/wire.jsonl"
    taskset -c 12,13 python3 "$base/preparation/mapped.py" "$bins/$side/rustx"
done

declare -A tools=([10]=50 [100]=200 [500]=1000)
for round in 0 1 2 3 4 5; do
    order=(before after)
    if ((round % 2 == 0)); then order=(after before); fi
    for side in "${order[@]}"; do
        for size in 10 100 500; do
            taskset -c 12,13 python3 "$base/resource-preparation.py" "$bins/$side/rustx" \
                "$size" "${tools[$size]}" > "$raw/$side/resources-$size-$round.jsonl"
        done
    done
done

for side in before after; do
    command=(taskset -c 12,13 python3 "$base/resource-preparation.py" "$bins/$side/rustx" 100 200)
    "${command[@]}" --changes 45 --fixed > "$raw/$side/fixed.jsonl"
    "${command[@]}" --changes 40 > "$raw/$side/changing.jsonl"
    for size in 10 100 500; do
        prefix="$raw/$side/trace$size"
        taskset -c 12,13 strace -f -ttt -yy -s 450 \
            -e trace=openat,read,inotify_add_watch,inotify_rm_watch,sendto -o "$prefix.trace" \
            python3 "$base/resource-preparation.py" "$bins/$side/rustx" \
            "$size" "${tools[$size]}" --idle > "$prefix.events"
        python3 "$base/resource-trace.py" "$prefix.events" "$prefix.trace" > "$prefix.jsonl"
    done
done
