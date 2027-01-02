#!/usr/bin/env bash
set -euo pipefail
destination=$(realpath -m "$1")
mkdir "$destination"
git archive HEAD | tar -xC "$destination"
cd "$destination"
cp benchmarks/runtime/pi-comparison/watch/rustx.rs src/runtime/driver/driver_sql_work.rs
printf '\n#[cfg(test)]\nmod driver_sql_work;\n' >> src/runtime/driver.rs
cargo test --locked --all-features --no-run -p rustx --lib --message-format=json-render-diagnostics |
  python3 -c 'import json, sys
paths = [item["executable"] for item in map(json.loads, sys.stdin)
         if item.get("executable") and item["target"]["name"] == "rustx"]
(binary,) = paths
print(binary)'
